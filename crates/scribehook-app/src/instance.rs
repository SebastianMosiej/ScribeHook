//! One running app per user session (§6.7): a second start brings the first one's main
//! window up and exits.
//!
//! A named mutex in the session's `Local\` namespace marks the first instance; its name
//! carries a hash of the user's SID, so two users of one session (`runas`) do not meet.
//! A named auto-reset event carries the activation.

use windows::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HLOCAL,
    LocalFree, WAIT_OBJECT_0,
};
use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows::Win32::Security::{GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser};
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, EVENT_MODIFY_STATE, GetCurrentProcess, INFINITE, OpenEventW,
    OpenProcessToken, SYNCHRONIZATION_SYNCHRONIZE, SetEvent, WaitForSingleObject,
};
use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};
use windows::core::{HSTRING, PWSTR};

/// The start of every object name.
const NAME_PREFIX: &str = "ScribeHook";
/// The thread that waits for activations.
const ACTIVATE_THREAD: &str = "activate";

/// The result of [`acquire`].
pub enum Instance {
    /// This is the only instance; keep the guard for the life of the process.
    First(InstanceGuard),
    /// Another instance runs: call [`signal_first`] and exit.
    Second,
}

/// Holds the instance mutex and the activation event; dropping it releases the name.
pub struct InstanceGuard {
    _mutex: Option<Handle>,
    _event: Option<Handle>,
    /// The event's name, for the waiting thread's own handle.
    event_name: String,
}

impl InstanceGuard {
    /// Calls `f` on a thread of its own each time a second instance starts.
    pub fn on_activate(&self, f: impl Fn() + Send + 'static) {
        // The thread's own handle: the guard may be dropped while it waits.
        // SAFETY: a valid name; the handle is closed when the thread ends.
        let opened = unsafe {
            OpenEventW(
                SYNCHRONIZATION_SYNCHRONIZE,
                false,
                &HSTRING::from(&self.event_name),
            )
        };
        let event = match opened {
            Ok(h) => Handle(h),
            Err(e) => {
                tracing::warn!(code = e.code().0, "activation not watched");
                return;
            }
        };
        let spawned = std::thread::Builder::new()
            .name(ACTIVATE_THREAD.into())
            .spawn(move || {
                let event = event;
                // SAFETY: `event` is open for the life of this thread.
                while unsafe { WaitForSingleObject(event.0, INFINITE) } == WAIT_OBJECT_0 {
                    f();
                }
            });
        if let Err(e) = spawned {
            tracing::warn!(kind = ?e.kind(), "activation not watched");
        }
    }
}

/// A handle that is closed when dropped, movable to another thread.
struct Handle(HANDLE);

// SAFETY: a kernel handle may be used from any thread.
unsafe impl Send for Handle {}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the handle is owned here and closed once.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// Claims the instance for this user session.
pub fn acquire() -> Instance {
    acquire_named(&base_name())
}

/// Asks the first instance to show its main window (and lets it take the foreground).
pub fn signal_first() {
    signal_named(&base_name());
}

/// `ScribeHook-<hash of the user's SID>`; without a SID only `ScribeHook`.
fn base_name() -> String {
    match user_sid() {
        Some(sid) => format!("{NAME_PREFIX}-{:016x}", fnv1a(sid.as_bytes())),
        None => NAME_PREFIX.to_owned(),
    }
}

/// The mutex's name in the session namespace.
fn mutex_name(base: &str) -> String {
    format!("Local\\{base}")
}

/// The activation event's name.
fn event_name(base: &str) -> String {
    format!("Local\\{base}-activate")
}

fn acquire_named(base: &str) -> Instance {
    let (mutex_name, event_name) = (HSTRING::from(mutex_name(base)), event_name(base));
    // Before the mutex, so a second instance that sees the mutex always finds the event
    // to signal (an auto-reset event stays set until the waiter comes). A second
    // instance's call only opens the first one's event.
    // SAFETY: a valid name; the handle is owned by the guard or dropped below.
    let event = unsafe { CreateEventW(None, false, false, &HSTRING::from(&event_name)) }
        .inspect_err(|e| tracing::warn!(code = e.code().0, "activation event not created"))
        .ok()
        .map(Handle);
    // SAFETY: a valid name; the result is read with the error code it set.
    let created = unsafe { CreateMutexW(None, false, &mutex_name) };
    // SAFETY: read right after the call that set it.
    let last = unsafe { GetLastError() };
    match created {
        Ok(h) => {
            let mutex = Handle(h);
            if last == ERROR_ALREADY_EXISTS {
                return Instance::Second;
            }
            Instance::First(InstanceGuard {
                _mutex: Some(mutex),
                _event: event,
                event_name,
            })
        }
        // A mutex made by an elevated first instance may refuse this one: it runs.
        Err(e) if e.code() == ERROR_ACCESS_DENIED.to_hresult() => Instance::Second,
        Err(e) => {
            // Without the mutex nothing can be told apart: run as the only instance.
            tracing::warn!(code = e.code().0, "instance mutex not created");
            Instance::First(InstanceGuard {
                _mutex: None,
                _event: event,
                event_name,
            })
        }
    }
}

fn signal_named(base: &str) {
    // SAFETY: plain call. ASFW_ANY lets the first instance take the foreground when it shows its window.
    let _ = unsafe { AllowSetForegroundWindow(ASFW_ANY) };
    // SAFETY: a valid name; the handle is closed when `event` drops.
    match unsafe { OpenEventW(EVENT_MODIFY_STATE, false, &HSTRING::from(event_name(base))) } {
        Ok(h) => {
            let event = Handle(h);
            // SAFETY: `event` is open.
            if let Err(e) = unsafe { SetEvent(event.0) } {
                tracing::warn!(code = e.code().0, "first instance not signalled");
            }
        }
        Err(e) => tracing::warn!(code = e.code().0, "first instance not signalled"),
    }
}

/// The current user's SID as text (`S-1-5-21-…`).
fn user_sid() -> Option<String> {
    let mut token = HANDLE::default();
    // SAFETY: the pseudo handle needs no closing; the token is wrapped in `Handle` right after.
    unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) }.ok()?;
    let token = Handle(token);
    let mut len = 0u32;
    // SAFETY: a size query (fails with the size in `len`).
    let _ = unsafe { GetTokenInformation(token.0, TokenUser, None, 0, &mut len) };
    // u64 words keep TOKEN_USER aligned.
    let mut buf = vec![0u64; (len as usize).div_ceil(size_of::<u64>())];
    // SAFETY: `buf` holds at least `len` bytes.
    unsafe {
        GetTokenInformation(
            token.0,
            TokenUser,
            Some(buf.as_mut_ptr().cast()),
            len,
            &mut len,
        )
    }
    .ok()?;
    // SAFETY: the call filled `buf` with a TOKEN_USER (aligned, see above).
    let user = unsafe { &*buf.as_ptr().cast::<TOKEN_USER>() };
    let mut text = PWSTR::null();
    // SAFETY: the SID points into `buf`, alive here; `text` is freed below.
    unsafe { ConvertSidToStringSidW(user.User.Sid, &mut text) }.ok()?;
    // SAFETY: a NUL-terminated string from the call above.
    let sid = unsafe { text.to_string() }.ok();
    // SAFETY: allocated by ConvertSidToStringSidW with LocalAlloc.
    unsafe {
        let _ = LocalFree(Some(HLOCAL(text.0.cast())));
    }
    sid
}

/// FNV-1a: a hash that stays the same across builds (unlike `DefaultHasher`).
fn fnv1a(bytes: &[u8]) -> u64 {
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    bytes
        .iter()
        .fold(OFFSET, |h, &b| (h ^ u64::from(b)).wrapping_mul(PRIME))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn second_instance_signals_first() {
        let name = format!("ScribeHook-test-{}", std::process::id());
        let Instance::First(first) = acquire_named(&name) else {
            panic!("the first claim must win");
        };
        assert!(matches!(acquire_named(&name), Instance::Second));

        let (tx, rx) = crossbeam_channel::unbounded();
        first.on_activate(move || {
            let _ = tx.send(());
        });
        signal_named(&name);
        rx.recv_timeout(Duration::from_secs(5))
            .expect("the first instance is told");

        drop(first);
        assert!(
            matches!(acquire_named(&name), Instance::First(_)),
            "a released name can be claimed again"
        );
    }

    #[test]
    fn the_name_is_per_user_and_stable() {
        let name = base_name();
        assert!(name.starts_with("ScribeHook-"), "{name}");
        assert_eq!(name, base_name());
        // The published FNV-1a test vector.
        assert_eq!(fnv1a(b"a"), 0xaf63_dc4c_8601_ec8c);
    }
}
