use scribehook_core::paths::*;
use scribehook_core::settings::data_root;
use std::path::Path;

fn env_with(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
    move |k| {
        pairs
            .iter()
            .find(|(n, _)| *n == k)
            .map(|(_, v)| (*v).to_string())
    }
}

#[test]
fn default_dirs_under_data_root() {
    assert_eq!(default_work_dir(), data_root().join("jobs"));
    assert_eq!(default_archive_dir(), data_root().join("archive"));
}

#[test]
fn cloud_detection() {
    let env = env_with(&[("OneDrive", r"C:\Users\x\OneDrive")]);
    assert!(is_cloud_path(Path::new(r"C:\Users\x\OneDrive\notes"), &env));
    assert!(is_cloud_path(Path::new(r"D:\Dropbox\a"), &env));
    assert!(!is_cloud_path(
        Path::new(r"C:\Users\x\AppData\Local\ScribeHook"),
        &env
    ));
}

#[test]
fn cloud_component_names() {
    let env = env_with(&[]);
    assert!(is_cloud_path(Path::new(r"E:\Google Drive\x"), &env));
    assert!(is_cloud_path(Path::new(r"G:\My Drive\x"), &env));
    assert!(!is_cloud_path(Path::new(r"D:\DropboxBackup\a"), &env));
}

#[test]
fn more_sync_clients_are_recognised_by_their_folder_names() {
    let env = env_with(&[]);
    for p in [
        r"C:\Users\u\OneDrive - Contoso\notes",
        r"C:\Users\u\OneDrive\notes",
        r"C:\Users\u\iCloudDrive\notes",
        r"C:\Users\u\Nextcloud\notes",
    ] {
        assert!(is_cloud_path(Path::new(p), &env), "{p}");
    }
    // "Box" names too many folders: Box Drive is found by its sync root instead.
    for p in [r"C:\Users\u\OneDriveBackup\x", r"D:\Projects\Box\x"] {
        assert!(!is_cloud_path(Path::new(p), &env), "{p}");
    }
}

#[test]
fn cloud_root_prefix_trap() {
    let env = env_with(&[("OneDrive", r"C:\Users\x\OneDrive")]);
    assert!(!is_cloud_path(
        Path::new(r"C:\Users\x\OneDriveBackup\a"),
        &env
    ));
    assert!(is_cloud_path(Path::new(r"C:\Users\x\OneDrive"), &env));
}

#[test]
fn cloud_case_insensitive() {
    let env = env_with(&[("OneDriveCommercial", r"C:\Users\x\OneDrive - Corp")]);
    assert!(is_cloud_path(
        Path::new(r"c:\users\X\onedrive - corp\a"),
        &env
    ));
    assert!(is_cloud_path(Path::new(r"d:\DROPBOX\a"), &env));
}

#[test]
fn cloud_ignores_empty_env() {
    let env = env_with(&[("OneDrive", ""), ("OneDriveConsumer", "")]);
    assert!(!is_cloud_path(Path::new(r"C:\a"), &env));
}

#[test]
fn probe_is_object_safe_and_sync() {
    fn assert_sync<T: Send + Sync + ?Sized>() {}
    assert_sync::<dyn FsProbe>();
    assert_sync::<RealFsProbe>();
}

#[test]
fn the_same_folder_spelled_differently_is_the_same() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("Jobs");
    std::fs::create_dir(&p).unwrap();
    let text = p.to_string_lossy().into_owned();
    assert!(same_dir(&p, Path::new(&text.to_uppercase())), "case");
    assert!(
        same_dir(&p, Path::new(&format!("{text}\\"))),
        "trailing separator"
    );
    assert!(
        same_dir(&p, Path::new(&format!(r"\\?\{text}"))),
        "verbatim prefix"
    );
    assert!(same_dir(&p, &p.join("..").join("Jobs")), "a .. step");
    assert!(!same_dir(&p, dir.path()), "its parent");
    // A folder that does not exist yet compares by its spelling.
    let new = dir.path().join("New");
    assert!(same_dir(
        &new,
        Path::new(&new.to_string_lossy().to_uppercase())
    ));
    assert!(!same_dir(&new, &p));
}

#[test]
fn a_missing_relative_folder_that_can_be_created_is_writable() {
    // Its nearest existing parent is the current folder, which the tests can write.
    let p = Path::new("no-such-folder-for-the-probe").join("inside");
    assert!(!p.exists());
    assert!(RealFsProbe.is_writable(&p));
    assert!(!Path::new("no-such-folder-for-the-probe").exists());
}

#[test]
fn folders_on_a_share_compare_by_their_spelling() {
    let a = Path::new(r"\\server\share\Notes");
    assert!(same_dir_as_spelled(a, Path::new(r"\\SERVER\share\notes\")));
    assert!(same_dir_as_spelled(
        a,
        Path::new(r"\\?\UNC\server\share\Notes")
    ));
    assert!(same_dir_as_spelled(
        a,
        Path::new(r"\\server\share\Other\..\Notes")
    ));
    assert!(!same_dir_as_spelled(a, Path::new(r"\\server\share")));
    assert!(!same_dir_as_spelled(a, Path::new(r"\\other\share\Notes")));
}

#[test]
fn real_probe_writable() {
    let p = RealFsProbe;
    let dir = tempfile::tempdir().unwrap();
    assert!(p.is_writable(dir.path()));
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn a_missing_folder_that_can_be_created_is_writable() {
    let p = RealFsProbe;
    let dir = tempfile::tempdir().unwrap();
    // A fresh install: the folder and its parent do not exist yet.
    assert!(p.is_writable(&dir.path().join("missing").join("archive")));
    assert!(
        !dir.path().join("missing").exists(),
        "the probe creates nothing"
    );
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    // A file where a folder should be cannot become one.
    let file = dir.path().join("file");
    std::fs::write(&file, b"x").unwrap();
    assert!(!p.is_writable(&file));
    assert!(!p.is_writable(&file.join("archive")));
}

#[test]
fn real_probe_network() {
    let p = RealFsProbe;
    assert!(p.is_network(Path::new(r"\\server\share\x")));
    assert!(p.is_network(Path::new(r"\\?\UNC\server\share")));
    assert!(!p.is_network(&std::env::temp_dir()));
}

#[test]
fn cloud_verbatim_prefix_matches_plain() {
    let plain = env_with(&[("OneDrive", r"C:\Users\x\OneDrive")]);
    assert!(is_cloud_path(
        Path::new(r"\\?\C:\Users\x\OneDrive\a"),
        &plain
    ));
    let verb = env_with(&[("OneDrive", r"\\?\C:\Users\x\OneDrive")]);
    assert!(is_cloud_path(Path::new(r"C:\Users\x\OneDrive\a"), &verb));
    let unc = env_with(&[("OneDrive", r"\\srv\share\od")]);
    assert!(is_cloud_path(Path::new(r"\\?\UNC\srv\share\od\a"), &unc));
}

#[test]
fn a_folder_reached_through_a_junction_resolves_to_its_target() {
    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().join("real");
    let link = dir.path().join("link");
    std::fs::create_dir(&real).unwrap();
    // A junction needs no privilege, unlike a symbolic link.
    let made = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&link)
        .arg(&real)
        .output()
        .unwrap();
    assert!(made.status.success(), "mklink failed");
    let got = resolved(&link.join("missing").join("deeper")).unwrap();
    let want = std::fs::canonicalize(&real)
        .unwrap()
        .join("missing")
        .join("deeper");
    assert_eq!(got, want);
}

#[test]
fn a_local_folder_is_neither_on_the_network_nor_synced() {
    let dir = tempfile::tempdir().unwrap();
    let p = RealFsProbe;
    assert!(!p.is_network(&dir.path().join("not-yet")));
    assert!(!p.is_cloud_synced(&dir.path().join("not-yet")));
}

#[test]
fn the_start_probe_takes_a_share_as_writable_without_asking_it() {
    let share = Path::new(r"\\scribehook-test.invalid\share\archive");
    let started = std::time::Instant::now();
    assert!(LocalOnlyProbe.is_writable(share));
    assert!(started.elapsed() < std::time::Duration::from_secs(1));
    assert!(LocalOnlyProbe.is_network(share));
    let dir = tempfile::tempdir().unwrap();
    assert!(LocalOnlyProbe.is_writable(dir.path()));
}
