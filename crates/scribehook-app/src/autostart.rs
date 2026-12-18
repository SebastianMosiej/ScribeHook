//! Start with Windows (§6.6): the value `ScribeHook` under
//! `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` holds the quoted exe path.

use std::io;
use std::path::Path;

use windows::Win32::Foundation::{
    ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, ERROR_UNSUPPORTED_TYPE, WIN32_ERROR,
};
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW,
};
use windows::core::{PCWSTR, w};

/// The Run key, under `HKEY_CURRENT_USER`.
const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
/// The app's value in it.
const VALUE_NAME: PCWSTR = w!("ScribeHook");

/// The Run key's value for this app.
pub trait RunKey {
    /// The current value, `None` when absent.
    fn get(&self) -> io::Result<Option<String>>;
    /// Writes the value.
    fn set(&self, v: &str) -> io::Result<()>;
    /// Removes the value.
    fn delete(&self) -> io::Result<()>;
}

/// Makes the Run key match `enabled` for `exe`.
///
/// # Errors
/// The key could not be read or changed.
pub fn sync(enabled: bool, exe: &Path, key: &dyn RunKey) -> io::Result<()> {
    let current = key.get()?;
    if enabled {
        // Quoted: the path may hold spaces. Rewritten when the exe has moved.
        let wanted = format!("\"{}\"", exe.display());
        if current.as_deref() != Some(wanted.as_str()) {
            key.set(&wanted)?;
        }
    } else if current.is_some() {
        key.delete()?;
    }
    Ok(())
}

/// The real Run key of the current user.
pub struct RegistryRunKey;

impl RunKey for RegistryRunKey {
    fn get(&self) -> io::Result<Option<String>> {
        let mut size = 0u32;
        // SAFETY: a size query; the names are static NUL-terminated strings.
        let e = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                RUN_KEY,
                VALUE_NAME,
                RRF_RT_REG_SZ,
                None,
                None,
                Some(&mut size),
            )
        };
        if e == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        // A value of another type is not ours: reported as a value that differs, so it
        // is replaced or removed.
        if e == ERROR_UNSUPPORTED_TYPE {
            return Ok(Some(String::new()));
        }
        check(e)?;
        let mut buf = vec![0u16; (size as usize).div_ceil(2)];
        // SAFETY: `buf` is at least `size` bytes long.
        check(unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                RUN_KEY,
                VALUE_NAME,
                RRF_RT_REG_SZ,
                None,
                Some(buf.as_mut_ptr().cast()),
                Some(&mut size),
            )
        })?;
        let len = buf.iter().position(|&u| u == 0).unwrap_or(buf.len());
        Ok(Some(String::from_utf16_lossy(&buf[..len])))
    }

    fn set(&self, v: &str) -> io::Result<()> {
        let data: Vec<u16> = v.encode_utf16().chain(Some(0)).collect();
        let bytes = u32::try_from(data.len() * 2).map_err(|_| io::ErrorKind::InvalidInput)?;
        // SAFETY: `data` is a NUL-terminated UTF-16 string of `bytes` bytes.
        check(unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                RUN_KEY,
                VALUE_NAME,
                REG_SZ.0,
                Some(data.as_ptr().cast()),
                bytes,
            )
        })
    }

    fn delete(&self) -> io::Result<()> {
        // SAFETY: valid names.
        let e = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, VALUE_NAME) };
        if e == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
        check(e)
    }
}

/// A registry result as an `io::Result`.
fn check(e: WIN32_ERROR) -> io::Result<()> {
    if e == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(
            i32::try_from(e.0).unwrap_or(i32::MAX),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::path::PathBuf;

    /// A Run key in memory that counts its writes.
    #[derive(Default)]
    struct FakeKey {
        value: RefCell<Option<String>>,
        writes: RefCell<usize>,
    }

    impl FakeKey {
        fn with(v: &str) -> Self {
            let k = FakeKey::default();
            *k.value.borrow_mut() = Some(v.to_owned());
            k
        }
    }

    impl RunKey for FakeKey {
        fn get(&self) -> io::Result<Option<String>> {
            Ok(self.value.borrow().clone())
        }
        fn set(&self, v: &str) -> io::Result<()> {
            *self.writes.borrow_mut() += 1;
            *self.value.borrow_mut() = Some(v.to_owned());
            Ok(())
        }
        fn delete(&self) -> io::Result<()> {
            *self.writes.borrow_mut() += 1;
            *self.value.borrow_mut() = None;
            Ok(())
        }
    }

    fn exe() -> PathBuf {
        PathBuf::from(r"C:\Apps\Scribe Hook\scribehook.exe")
    }

    #[test]
    fn sync_writes_quoted_path_when_enabled() {
        let key = FakeKey::default();
        sync(true, &exe(), &key).unwrap();
        assert_eq!(
            key.value.borrow().as_deref(),
            Some(r#""C:\Apps\Scribe Hook\scribehook.exe""#)
        );
    }

    #[test]
    fn sync_fixes_moved_exe() {
        let key = FakeKey::with(r#""D:\Old\scribehook.exe""#);
        sync(true, &exe(), &key).unwrap();
        assert_eq!(
            key.value.borrow().as_deref(),
            Some(r#""C:\Apps\Scribe Hook\scribehook.exe""#)
        );
    }

    #[test]
    fn sync_removes_when_disabled() {
        let key = FakeKey::with(r#""C:\Apps\Scribe Hook\scribehook.exe""#);
        sync(false, &exe(), &key).unwrap();
        assert_eq!(*key.value.borrow(), None);
        // Nothing to remove: nothing written.
        let empty = FakeKey::default();
        sync(false, &exe(), &empty).unwrap();
        assert_eq!(*empty.writes.borrow(), 0);
    }

    #[test]
    fn sync_noop_when_already_correct() {
        let key = FakeKey::with(r#""C:\Apps\Scribe Hook\scribehook.exe""#);
        sync(true, &exe(), &key).unwrap();
        assert_eq!(*key.writes.borrow(), 0);
    }
}
