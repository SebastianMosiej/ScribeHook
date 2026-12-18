//! Crash-safe directory move: rename, or across volumes copy + fsync + verify + discard source.

use std::io;
use std::path::{Path, PathBuf};

/// Moves `src` to `dst`, which must not exist. Same volume: rename. Across volumes: the
/// copy is staged in `.<dst name>.partial` (fsync every file, verify sizes), renamed to `dst`
/// atomically, then `src` is retired (renamed aside, deleted best-effort). An error never
/// follows a partial deletion of `src`. If the error comes after `dst` was published (the
/// aside rename failed), `dst` is complete and `src` intact: the data exists twice and
/// nothing is lost; `archive_job` detects and resumes this state.
pub(crate) fn move_dir(src: &Path, dst: &Path) -> io::Result<()> {
    // Checked up front: a same-volume rename onto an empty dir would succeed silently.
    ensure_absent(dst)?;
    match std::fs::rename(src, dst) {
        Err(e) if e.kind() == io::ErrorKind::CrossesDevices => copy_then_remove(src, dst),
        other => other,
    }
}

fn ensure_absent(dst: &Path) -> io::Result<()> {
    if dst.try_exists()? {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "move destination already exists",
        ));
    }
    Ok(())
}

/// Leftover names are `.<name>` + one of these suffixes.
const LEFTOVER_PREFIX: &str = ".";
const ASIDE_SUFFIX: &str = ".moved";
const PARTIAL_SUFFIX: &str = ".partial";

fn sibling_with_suffix(p: &Path, suffix: &str) -> PathBuf {
    let mut name = std::ffi::OsString::from(LEFTOVER_PREFIX);
    name.push(p.file_name().unwrap_or_default());
    name.push(suffix);
    p.with_file_name(name)
}

fn aside_path(src: &Path) -> PathBuf {
    sibling_with_suffix(src, ASIDE_SUFFIX)
}

fn partial_path(dst: &Path) -> PathBuf {
    sibling_with_suffix(dst, PARTIAL_SUFFIX)
}

/// True for the names [`aside_path`] and [`partial_path`] produce.
pub(crate) fn is_leftover_name(name: &str) -> bool {
    name.starts_with(LEFTOVER_PREFIX)
        && (name.ends_with(ASIDE_SUFFIX) || name.ends_with(PARTIAL_SUFFIX))
}

/// Best-effort removal of interrupted-move leftovers (files and directories) directly
/// under `dir`. Both kinds are copies whose original is safe. Warnings carry names only.
pub(crate) fn sweep_leftovers(dir: &Path) {
    let rd = match std::fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) => {
            if e.kind() != io::ErrorKind::NotFound {
                tracing::warn!(kind = ?e.kind(), "could not scan for move leftovers");
            }
            return;
        }
    };
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !is_leftover_name(&name) {
            continue;
        }
        let path = entry.path();
        let removed = if path.is_dir() {
            std::fs::remove_dir_all(&path)
        } else {
            std::fs::remove_file(&path)
        };
        match removed {
            Ok(()) => tracing::warn!(entry = %name, "removed leftover of an interrupted move"),
            Err(e) => {
                tracing::warn!(entry = %name, kind = ?e.kind(), "could not remove leftover");
            }
        }
    }
}

/// The copy is built in the sibling `.<dst name>.partial` and renamed to `dst` only when
/// complete and verified, so a crash never leaves a partial `dst` that would block retries.
/// Cleanup deletes only `.partial`, never `dst`. If the final aside rename fails after `dst`
/// was published, the job exists twice (complete `dst`, intact `src`): nothing is lost, the
/// error is returned and the caller's retry then sees `dst` already present.
fn copy_then_remove(src: &Path, dst: &Path) -> io::Result<()> {
    ensure_absent(dst)?;
    let partial = partial_path(dst);
    // By its name a leftover `.partial` is our own earlier, unfinished copy.
    clear_stale(&partial)?;
    std::fs::create_dir(&partial)?;
    let aside = aside_path(src);
    let built = copy_children(src, &partial)
        .and_then(|()| verify_tree(src, &partial))
        .and_then(|()| clear_stale(&aside));
    if let Err(e) = built {
        let _ = std::fs::remove_dir_all(&partial);
        return Err(e);
    }
    // Same volume: atomic. `dst` was checked absent above; a rename onto an empty dir
    // created since would succeed, which is the accepted residual race.
    if let Err(e) = std::fs::rename(&partial, dst) {
        let _ = std::fs::remove_dir_all(&partial);
        return Err(e);
    }
    retire_source(src)
}

/// Retires a source dir whose content is safely at its destination: renames it aside to
/// `.<name>.moved` (atomic, so `src` never half-exists), then deletes the aside best-effort.
/// An error means `src` is still intact. Also used by `archive_job`'s resume path.
pub(crate) fn retire_source(src: &Path) -> io::Result<()> {
    let aside = aside_path(src);
    clear_stale(&aside)?;
    std::fs::rename(src, &aside)?;
    if let Err(e) = std::fs::remove_dir_all(&aside) {
        tracing::warn!(dir = ?aside.file_name(), kind = ?e.kind(), "could not remove moved-aside job dir");
    }
    Ok(())
}

/// A leftover aside or partial dir is by construction our own earlier remains.
fn clear_stale(aside: &Path) -> io::Result<()> {
    match aside.try_exists()? {
        true => std::fs::remove_dir_all(aside),
        false => Ok(()),
    }
}

fn copy_children(src: &Path, dst: &Path) -> io::Result<()> {
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let to = dst.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            std::fs::create_dir(&to)?;
            copy_children(&entry.path(), &to)?;
        } else {
            std::fs::copy(entry.path(), &to)?;
            std::fs::OpenOptions::new()
                .write(true)
                .open(&to)?
                .sync_all()?;
        }
    }
    Ok(())
}

fn verify_tree(src: &Path, dst: &Path) -> io::Result<()> {
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let to = dst.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            verify_tree(&entry.path(), &to)?;
        } else if std::fs::metadata(&to)?.len() != entry.metadata()?.len() {
            return Err(io::Error::other("copied file size mismatch"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leftover_names_match_what_the_move_creates() {
        let p = Path::new("jobs").join("abc");
        assert!(is_leftover_name(
            &aside_path(&p).file_name().unwrap().to_string_lossy()
        ));
        assert!(is_leftover_name(
            &partial_path(&p).file_name().unwrap().to_string_lossy()
        ));
        assert!(!is_leftover_name("abc"));
        assert!(!is_leftover_name(".keep"));
        assert!(!is_leftover_name("notes.partial"));
    }

    #[test]
    fn sweep_removes_only_leftovers_and_tolerates_missing_dir() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path();
        std::fs::create_dir_all(d.join(".a.moved")).unwrap();
        std::fs::write(d.join(".a.moved").join("x"), b"x").unwrap();
        std::fs::write(d.join(".b.partial"), b"x").unwrap();
        std::fs::write(d.join("keep.partial"), b"x").unwrap();
        sweep_leftovers(d);
        assert!(!d.join(".a.moved").exists());
        assert!(!d.join(".b.partial").exists());
        assert!(d.join("keep.partial").exists());
        sweep_leftovers(&d.join("missing"));
    }

    #[test]
    fn copy_fallback_moves_tree_and_removes_source() {
        let t = tempfile::tempdir().unwrap();
        let src = t.path().join("src");
        std::fs::create_dir_all(src.join("sub")).unwrap();
        std::fs::write(src.join("a.bin"), [1u8; 100]).unwrap();
        std::fs::write(src.join("sub").join("b.bin"), [2u8; 7]).unwrap();
        let dst = t.path().join("dst");
        copy_then_remove(&src, &dst).unwrap();
        assert!(!src.exists());
        assert_eq!(std::fs::read(dst.join("a.bin")).unwrap(), vec![1u8; 100]);
        assert_eq!(
            std::fs::read(dst.join("sub").join("b.bin")).unwrap(),
            vec![2u8; 7]
        );
    }

    #[test]
    fn verify_detects_size_mismatch() {
        let t = tempfile::tempdir().unwrap();
        let (a, b) = (t.path().join("a"), t.path().join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        std::fs::write(a.join("f"), "12345").unwrap();
        std::fs::write(b.join("f"), "123").unwrap();
        assert!(verify_tree(&a, &b).is_err());
    }

    #[test]
    fn existing_file_at_dst_is_refused_and_untouched() {
        let t = tempfile::tempdir().unwrap();
        let src = t.path().join("src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("a"), "x").unwrap();
        let dst = t.path().join("dst");
        std::fs::write(&dst, "keep").unwrap();
        assert!(copy_then_remove(&src, &dst).is_err());
        assert!(src.join("a").is_file());
        assert_eq!(std::fs::read(&dst).unwrap(), b"keep");
    }

    #[test]
    fn stale_partial_is_replaced() {
        let t = tempfile::tempdir().unwrap();
        let src = t.path().join("src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("a"), "x").unwrap();
        let dst = t.path().join("dst");
        std::fs::create_dir_all(partial_path(&dst)).unwrap();
        std::fs::write(partial_path(&dst).join("junk"), "j").unwrap();
        copy_then_remove(&src, &dst).unwrap();
        assert!(!partial_path(&dst).exists());
        assert!(dst.join("a").is_file());
        assert!(!dst.join("junk").exists());
    }

    #[test]
    fn failed_copy_leaves_no_partial_and_keeps_src() {
        let t = tempfile::tempdir().unwrap();
        let src = t.path().join("src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("a"), "x").unwrap();
        // A file at the aside path cannot be cleared with remove_dir_all, so the failure
        // happens after the partial copy was fully built and verified.
        std::fs::write(aside_path(&src), "y").unwrap();
        let dst = t.path().join("dst");
        assert!(copy_then_remove(&src, &dst).is_err());
        assert!(src.join("a").is_file());
        assert!(!dst.exists());
        assert!(!partial_path(&dst).exists());
    }

    #[test]
    fn retire_source_removes_src_and_leaves_no_aside() {
        let t = tempfile::tempdir().unwrap();
        let src = t.path().join("src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("a"), "x").unwrap();
        retire_source(&src).unwrap();
        assert!(!src.exists());
        assert!(!aside_path(&src).exists());
    }

    #[test]
    fn success_leaves_no_aside_dir() {
        let t = tempfile::tempdir().unwrap();
        let src = t.path().join("src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("a"), "x").unwrap();
        copy_then_remove(&src, &t.path().join("dst")).unwrap();
        assert!(!aside_path(&src).exists());
    }

    #[test]
    fn stale_aside_dir_is_replaced() {
        let t = tempfile::tempdir().unwrap();
        let src = t.path().join("src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("a"), "x").unwrap();
        std::fs::create_dir_all(aside_path(&src)).unwrap();
        std::fs::write(aside_path(&src).join("old"), "y").unwrap();
        let dst = t.path().join("dst");
        copy_then_remove(&src, &dst).unwrap();
        assert!(!src.exists());
        assert!(!aside_path(&src).exists());
        assert!(dst.join("a").is_file());
    }

    #[test]
    fn copy_path_does_not_remove_dst_it_did_not_create() {
        let t = tempfile::tempdir().unwrap();
        let src = t.path().join("src");
        let dst = t.path().join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("a"), "x").unwrap();
        // Simulates another party creating dst after the up-front existence check.
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::write(dst.join("keep"), "k").unwrap();
        let e = copy_then_remove(&src, &dst).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(dst.join("keep")).unwrap(), b"k");
        assert!(src.join("a").is_file());
    }

    #[test]
    fn move_dir_refuses_existing_empty_dst() {
        let t = tempfile::tempdir().unwrap();
        let src = t.path().join("src");
        let dst = t.path().join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("a"), "x").unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        let e = move_dir(&src, &dst).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::AlreadyExists);
        assert!(src.join("a").is_file());
        assert!(dst.is_dir());
    }

    #[test]
    fn move_dir_refuses_existing_nonempty_dst_and_keeps_it() {
        let t = tempfile::tempdir().unwrap();
        let src = t.path().join("src");
        let dst = t.path().join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("a"), "x").unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::write(dst.join("keep"), "k").unwrap();
        assert!(move_dir(&src, &dst).is_err());
        assert!(copy_then_remove(&src, &dst).is_err());
        assert!(src.join("a").is_file());
        assert_eq!(std::fs::read(dst.join("keep")).unwrap(), b"k");
    }
}
