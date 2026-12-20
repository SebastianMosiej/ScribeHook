//! Default storage locations and filesystem probes (network / cloud / writable).

use crate::settings::data_root;
use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use windows::Win32::Storage::CloudFilters::{CF_SYNC_ROOT_INFO_BASIC, CfGetSyncRootInfoByPath};
use windows::Win32::Storage::FileSystem::GetDriveTypeW;
use windows::Win32::System::WindowsProgramming::DRIVE_REMOTE;
use windows::core::PCWSTR;

const WORK_DIR_NAME: &str = "jobs";
const ARCHIVE_DIR_NAME: &str = "archive";
const LOG_DIR_NAME: &str = "logs";
const CLOUD_ENV_VARS: [&str; 3] = ["OneDrive", "OneDriveConsumer", "OneDriveCommercial"];
/// Folder names of sync clients, for those that are not Windows cloud-files providers
/// (Box Drive is one, found by its sync root: "Box" alone names too many other folders).
const CLOUD_FOLDER_NAMES: [&str; 7] = [
    "dropbox",
    "google drive",
    "my drive",
    "iclouddrive",
    "icloud drive",
    "nextcloud",
    "pcloud drive",
];
/// How a OneDrive folder begins (`OneDrive`, `OneDrive - Contoso`).
const ONEDRIVE_PREFIX: &str = "onedrive";

pub fn default_work_dir() -> PathBuf {
    work_dir_in(&data_root())
}

pub fn default_archive_dir() -> PathBuf {
    archive_dir_in(&data_root())
}

/// The log directory of the real data root.
pub fn default_log_dir() -> PathBuf {
    log_dir_in(&data_root())
}

/// Job directory of the data root `root`.
pub fn work_dir_in(root: &Path) -> PathBuf {
    root.join(WORK_DIR_NAME)
}

/// Archive directory of the data root `root`.
pub fn archive_dir_in(root: &Path) -> PathBuf {
    root.join(ARCHIVE_DIR_NAME)
}

/// Log directory of the data root `root`.
pub fn log_dir_in(root: &Path) -> PathBuf {
    root.join(LOG_DIR_NAME)
}

pub trait FsProbe: Send + Sync {
    /// On a share or a network drive as written. No file access: safe on the UI thread.
    fn is_network(&self, p: &Path) -> bool;
    /// Local as written, but a `subst` drive, a junction or a link leads it to a share.
    /// Touches the disk (and may wait for the share): never on the UI thread.
    fn leads_to_network(&self, p: &Path) -> bool;
    fn is_cloud_synced(&self, p: &Path) -> bool;
    fn is_writable(&self, p: &Path) -> bool;
}

pub struct RealFsProbe;

impl FsProbe for RealFsProbe {
    fn is_network(&self, p: &Path) -> bool {
        is_network_as_spelled(p)
    }

    fn leads_to_network(&self, p: &Path) -> bool {
        !is_network_as_spelled(p) && resolved(p).is_some_and(|r| is_network_as_spelled(&r))
    }

    /// Under a OneDrive folder from the environment or in a folder named after a sync
    /// client, as written; for a local path also once resolved, and in a Windows
    /// cloud-files sync root (OneDrive, iCloud, Dropbox, Box and other providers register
    /// one). A path on a share is not resolved: that could wait for the network.
    fn is_cloud_synced(&self, p: &Path) -> bool {
        if is_cloud_path(p, &|k| std::env::var(k).ok()) {
            return true;
        }
        !is_network_as_spelled(p)
            && resolved(p).is_some_and(|r| in_sync_root(&r) || is_cloud_path(&r, &|_| None))
    }

    /// An existing folder is writable when a file can be created in it. A missing one is
    /// writable when it can be created: a folder can be created in its nearest existing
    /// parent (a folder, not a file: a drive root such as `C:\` allows only folders).
    /// Nothing is left behind, but a crash between create and delete may leave a
    /// `.scribehook-probe-*` file or folder.
    fn is_writable(&self, p: &Path) -> bool {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let name = format!(
            ".scribehook-probe-{}-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed),
            nanos
        );
        match std::fs::metadata(p) {
            Ok(m) if m.is_dir() => {
                let file = p.join(name);
                match std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&file)
                {
                    Ok(f) => {
                        drop(f);
                        let _ = std::fs::remove_file(&file);
                        true
                    }
                    Err(_) => false,
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                // Made absolute, so a relative path finds the current folder as a parent.
                let full = std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf());
                let Some(parent) = full.ancestors().skip(1).find(|a| a.exists()) else {
                    return false;
                };
                let dir = parent.join(name);
                match std::fs::create_dir(&dir) {
                    Ok(()) => {
                        let _ = std::fs::remove_dir(&dir);
                        true
                    }
                    Err(_) => false,
                }
            }
            _ => false,
        }
    }
}

/// [`RealFsProbe`] that does not wait for a share: a folder spelled as one counts as
/// writable without being asked, and no path is resolved (a `subst` drive, a junction or
/// a link to a share is not followed, so it is not seen as one; the writable probe of
/// such a path may still wait). For the check at the app's start, before the tray icon;
/// the full check on its own thread right after reports what this one took on trust.
pub struct LocalOnlyProbe;

impl FsProbe for LocalOnlyProbe {
    fn is_network(&self, p: &Path) -> bool {
        RealFsProbe.is_network(p)
    }

    fn leads_to_network(&self, _: &Path) -> bool {
        false
    }

    fn is_cloud_synced(&self, p: &Path) -> bool {
        is_cloud_path(p, &|k| std::env::var(k).ok())
    }

    fn is_writable(&self, p: &Path) -> bool {
        is_network_as_spelled(p) || RealFsProbe.is_writable(p)
    }
}

/// A share or a network drive, from the path as written (a drive letter is asked of
/// Windows, which does not touch the network).
fn is_network_as_spelled(p: &Path) -> bool {
    let Some(Component::Prefix(prefix)) = p.components().next() else {
        return false;
    };
    use std::path::Prefix::*;
    match prefix.kind() {
        UNC(..) | VerbatimUNC(..) => true,
        Disk(letter) | VerbatimDisk(letter) => {
            let root: Vec<u16> = format!("{}:\\", char::from(letter))
                .encode_utf16()
                .chain(Some(0))
                .collect();
            // SAFETY: `root` is NUL-terminated and outlives the call.
            unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) == DRIVE_REMOTE }
        }
        _ => false,
    }
}

/// `p` with its nearest existing folder resolved to its final path (a `subst` drive, a
/// junction or a link followed to its target) and the rest appended; `None` when nothing
/// of it exists.
pub fn resolved(p: &Path) -> Option<PathBuf> {
    let full = std::path::absolute(p).ok()?;
    let existing = full.ancestors().find(|a| a.exists())?;
    let rest = full.strip_prefix(existing).ok()?;
    Some(std::fs::canonicalize(existing).ok()?.join(rest))
}

/// Whether `p` (resolved, so its nearest existing folder can be asked) is in a
/// cloud-files sync root.
fn in_sync_root(p: &Path) -> bool {
    let Some(existing) = p.ancestors().find(|a| a.exists()) else {
        return false;
    };
    // In its plain form: the cloud-files API is not known to take a `\\?\` path.
    let plain = plain_form(existing);
    let wide: Vec<u16> = plain
        .as_os_str()
        .to_string_lossy()
        .encode_utf16()
        .chain(Some(0))
        .collect();
    // The basic info: a few fixed fields and the sync root's id (small enough here).
    let mut info = [0u8; 1024];
    let mut len = 0u32;
    // SAFETY: `wide` is NUL-terminated; `info` is writable for its whole length and both
    // outlive the call.
    unsafe {
        CfGetSyncRootInfoByPath(
            PCWSTR(wide.as_ptr()),
            CF_SYNC_ROOT_INFO_BASIC,
            info.as_mut_ptr().cast(),
            info.len() as u32,
            Some(&mut len),
        )
        .is_ok()
    }
}

/// Whether `a` and `b` name the same folder: resolved when they exist (8.3 names, `..`,
/// links), then compared case-insensitively without a `\\?\` prefix or a trailing
/// separator.
pub fn same_dir(a: &Path, b: &Path) -> bool {
    let key = |p: &Path| match std::fs::canonicalize(p) {
        Ok(resolved) => lower_components(&resolved),
        Err(_) => spelled_key(p),
    };
    key(a) == key(b)
}

/// [`same_dir`] without touching the disk: `..` steps, case, a `\\?\` prefix and a
/// trailing separator are evened out, links and 8.3 names are not. For a folder on a
/// network drive, where resolving the path can block for a network timeout.
pub fn same_dir_as_spelled(a: &Path, b: &Path) -> bool {
    spelled_key(a) == spelled_key(b)
}

/// The comparison key of `p` as written, made absolute.
fn spelled_key(p: &Path) -> Vec<String> {
    lower_components(&std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf()))
}

/// Lowercased components with verbatim prefixes mapped to their plain form, so
/// `\\?\C:\x` and `C:\x` (or `\\?\UNC\s\h` and `\\s\h`) compare equal.
fn lower_components(p: &Path) -> Vec<String> {
    use std::path::Prefix;
    p.components()
        .map(|c| match c {
            Component::Prefix(pre) => match pre.kind() {
                Prefix::VerbatimDisk(l) | Prefix::Disk(l) => format!("{}:", char::from(l)),
                Prefix::VerbatimUNC(s, h) | Prefix::UNC(s, h) => {
                    format!("\\\\{}\\{}", s.to_string_lossy(), h.to_string_lossy())
                }
                _ => c.as_os_str().to_string_lossy().into_owned(),
            },
            _ => c.as_os_str().to_string_lossy().into_owned(),
        })
        .map(|s| s.to_lowercase())
        .collect()
}

/// `p` without a verbatim prefix: `\\?\C:\x` as `C:\x`, `\\?\UNC\s\h` as `\\s\h`.
fn plain_form(p: &Path) -> PathBuf {
    let s = p.as_os_str().to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        p.to_path_buf()
    }
}

/// Pure cloud-folder detection: the path is under a OneDrive root from the
/// environment (component-wise, case-insensitive) or contains a component named after a
/// sync client ([`CLOUD_FOLDER_NAMES`], `OneDrive` or `OneDrive - …`).
pub fn is_cloud_path(p: &Path, env: &dyn Fn(&str) -> Option<String>) -> bool {
    let comps = lower_components(p);
    let named = p.components().any(|c| match c {
        Component::Normal(n) => is_cloud_folder_name(n),
        _ => false,
    });
    if named {
        return true;
    }
    CLOUD_ENV_VARS
        .iter()
        .filter_map(|v| env(v))
        .filter(|v| !v.trim().is_empty())
        .any(|root| comps.starts_with(&lower_components(Path::new(&root))))
}

fn is_cloud_folder_name(n: &OsStr) -> bool {
    let n = n.to_string_lossy().to_lowercase();
    let onedrive = n == ONEDRIVE_PREFIX || n.starts_with(&format!("{ONEDRIVE_PREFIX} - "));
    onedrive || CLOUD_FOLDER_NAMES.contains(&n.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_local_folder_is_not_in_a_sync_root() {
        // A positive case needs a running cloud-files provider (OneDrive with Files
        // On-Demand, iCloud, ...), which a test machine may not have.
        assert!(!in_sync_root(&std::env::temp_dir()));
    }

    #[test]
    fn a_verbatim_path_is_given_in_its_plain_form() {
        assert_eq!(plain_form(Path::new(r"\\?\C:\x")), PathBuf::from(r"C:\x"));
        assert_eq!(
            plain_form(Path::new(r"\\?\UNC\s\h\x")),
            PathBuf::from(r"\\s\h\x")
        );
        assert_eq!(plain_form(Path::new(r"C:\x")), PathBuf::from(r"C:\x"));
    }
}
