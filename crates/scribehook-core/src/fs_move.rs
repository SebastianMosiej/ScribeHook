//! Crash-safe directory move: rename, or across volumes copy + fsync + verify + discard source.

use std::io;
use std::path::{Path, PathBuf};

/// Moves `src` to `dst`. Same volume: rename. Across volumes: copy, fsync every copied
/// file, verify sizes, rename `src` aside to `.<name>.moved` in its parent, then remove the
/// aside dir best-effort. An error never follows a partial deletion of `src`.
pub(crate) fn move_dir(src: &Path, dst: &Path) -> io::Result<()> {
    match std::fs::rename(src, dst) {
        Err(e) if e.kind() == io::ErrorKind::CrossesDevices => copy_then_remove(src, dst),
        other => other,
    }
}

fn aside_path(src: &Path) -> PathBuf {
    let mut name = std::ffi::OsString::from(".");
    name.push(src.file_name().unwrap_or_default());
    name.push(".moved");
    src.with_file_name(name)
}

fn copy_then_remove(src: &Path, dst: &Path) -> io::Result<()> {
    let aside = aside_path(src);
    let result = copy_tree(src, dst)
        .and_then(|()| verify_tree(src, dst))
        .and_then(|()| std::fs::rename(src, &aside));
    if let Err(e) = result {
        let _ = std::fs::remove_dir_all(dst);
        return Err(e);
    }
    if let Err(e) = std::fs::remove_dir_all(&aside) {
        tracing::warn!(dir = %aside.display(), kind = ?e.kind(), "could not remove moved-aside job dir");
    }
    Ok(())
}

fn copy_tree(src: &Path, dst: &Path) -> io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let to = dst.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_tree(&entry.path(), &to)?;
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
    fn failed_copy_keeps_source_and_cleans_destination() {
        let t = tempfile::tempdir().unwrap();
        let src = t.path().join("src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("a"), "x").unwrap();
        // dst is an existing file, so create_dir_all fails.
        let dst = t.path().join("dst");
        std::fs::write(&dst, "x").unwrap();
        assert!(copy_then_remove(&src, &dst).is_err());
        assert!(src.join("a").is_file());
    }

    #[test]
    fn failing_aside_rename_keeps_source_and_removes_destination() {
        let t = tempfile::tempdir().unwrap();
        let src = t.path().join("src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("a"), "x").unwrap();
        // A pre-existing aside dir makes the aside rename fail.
        std::fs::create_dir_all(aside_path(&src)).unwrap();
        std::fs::write(aside_path(&src).join("f"), "y").unwrap();
        let dst = t.path().join("dst");
        assert!(copy_then_remove(&src, &dst).is_err());
        assert!(src.join("a").is_file());
        assert!(!dst.exists());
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
}
