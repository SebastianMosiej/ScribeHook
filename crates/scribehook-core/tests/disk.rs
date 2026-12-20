use scribehook_core::disk::*;
use scribehook_core::settings::{BlockMode, Quality};

#[test]
fn block_fixed_is_verbatim() {
    let m = BlockMode::Fixed { bytes: 500_000_000 };
    assert_eq!(block_threshold(&m, Quality::Khz16, 30), 500_000_000);
}

#[test]
fn block_from_limit_16k_30min_hits_floor() {
    assert_eq!(
        block_threshold(&BlockMode::FromLimit, Quality::Khz16, 30),
        200_000_000
    );
}

#[test]
fn block_from_limit_24k_30min() {
    // 24k * 2 * 60 * 30 * 2 = 172_800_000 -> floor
    assert_eq!(
        block_threshold(&BlockMode::FromLimit, Quality::Khz24, 30),
        200_000_000
    );
}

#[test]
fn block_from_limit_48k_30min() {
    assert_eq!(
        block_threshold(&BlockMode::FromLimit, Quality::Khz48, 30),
        345_600_000
    );
}

#[test]
fn block_from_limit_handles_max_minutes() {
    assert_eq!(
        block_threshold(&BlockMode::FromLimit, Quality::Khz48, u32::MAX),
        48_000 * 2 * 60 * u64::from(u32::MAX) * 2
    );
}

#[test]
fn evaluate_levels() {
    let (w, b) = (2_000_000_000, 500_000_000);
    assert_eq!(evaluate(2_500_000_000, w, b), DiskStatus::Ok);
    assert_eq!(evaluate(1_000_000_000, w, b), DiskStatus::Warn);
    assert_eq!(evaluate(400_000_000, w, b), DiskStatus::Block);
}

#[test]
fn evaluate_boundaries_are_strict() {
    let (w, b) = (2_000_000_000, 500_000_000);
    assert_eq!(evaluate(w, w, b), DiskStatus::Ok);
    assert_eq!(evaluate(b, w, b), DiskStatus::Warn);
    assert_eq!(evaluate(b - 1, w, b), DiskStatus::Block);
    // misconfigured block > warn: Block wins
    assert_eq!(evaluate(100, 50, 200), DiskStatus::Block);
}

#[test]
fn free_bytes_of_temp_is_positive() {
    assert!(free_bytes(&std::env::temp_dir()).unwrap() > 0);
}

#[test]
fn free_bytes_of_a_folder_past_the_old_path_limit_is_positive() {
    let dir = tempfile::tempdir().unwrap();
    let mut deep = dir.path().to_path_buf();
    while deep.as_os_str().len() < 300 {
        deep.push("a-rather-long-folder-name");
    }
    std::fs::create_dir_all(&deep).unwrap();
    assert!(free_bytes(&deep).unwrap() > 0);
    // And a job folder not made yet under it.
    assert!(free_bytes(&deep.join("job")).unwrap() > 0);
}

#[test]
fn free_bytes_of_missing_child_uses_existing_ancestor() {
    let p = std::env::temp_dir()
        .join("scribehook-nonexistent-xyz")
        .join("a")
        .join("b");
    assert!(free_bytes(&p).unwrap() > 0);
}

#[test]
fn free_bytes_of_missing_relative_path_is_positive() {
    assert!(free_bytes(std::path::Path::new("does-not-exist-xyz/sub")).unwrap() > 0);
    assert!(free_bytes(std::path::Path::new("")).unwrap() > 0);
}

#[test]
fn free_bytes_of_file_path_uses_its_directory() {
    let f = tempfile::NamedTempFile::new().unwrap();
    assert!(free_bytes(f.path()).unwrap() > 0);
}
