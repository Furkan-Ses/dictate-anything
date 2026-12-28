#![no_main]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use dictate_anything::engine::models::fuzz_unpack;
use libfuzzer_sys::fuzz_target;

const MAX_UNPACKED: u64 = 256 * 1024;

fn make_writable_and_audit(dir: &Path, total_bytes: &mut u64) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let meta = fs::symlink_metadata(&path).expect("stat unpacked entry");
        assert!(
            !meta.file_type().is_symlink(),
            "symlink escaped archive validation: {}",
            path.display()
        );
        if meta.is_dir() {
            let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o700));
            make_writable_and_audit(&path, total_bytes);
        } else if meta.is_file() {
            *total_bytes = total_bytes.saturating_add(meta.len());
            let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
        }
    }
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > 128 * 1024 {
        return;
    }
    let root = tempfile::tempdir().expect("tempdir");
    let sentinel = root.path().join("sentinel");
    fs::write(&sentinel, b"untouched").expect("write sentinel");

    let archive = root.path().join("archive.tar.bz2");
    fs::write(&archive, data).expect("write archive");

    let work = root.path().join("work");
    fs::create_dir(&work).expect("create work dir");
    let temp = work.join("m.tmp");
    let target = work.join("m");

    let _ = fuzz_unpack(&archive, &temp, &target, MAX_UNPACKED);

    // 1. Sentinel outside work dir must remain completely intact.
    assert_eq!(
        fs::read(&sentinel).expect("sentinel missing"),
        b"untouched",
        "archive unpack modified sentinel outside target dir!"
    );

    // 2. Only expected entries may exist in root and work.
    for entry in fs::read_dir(root.path()).expect("read root").flatten() {
        let name = entry.file_name();
        assert!(
            name == "sentinel" || name == "archive.tar.bz2" || name == "work",
            "unexpected file escaped into parent dir: {:?}",
            name
        );
    }
    for entry in fs::read_dir(&work).expect("read work").flatten() {
        let name = entry.file_name();
        assert!(
            name == "m.tmp" || name == "m",
            "unexpected sibling created in work dir: {:?}",
            name
        );
    }

    // 3. No symlinks and bounded unpacked size; also restore permissions for cleanup.
    let mut total_bytes = 0u64;
    if temp.exists() {
        let _ = fs::set_permissions(&temp, fs::Permissions::from_mode(0o700));
        make_writable_and_audit(&temp, &mut total_bytes);
    }
    if target.exists() {
        let _ = fs::set_permissions(&target, fs::Permissions::from_mode(0o700));
        make_writable_and_audit(&target, &mut total_bytes);
    }
    assert!(
        total_bytes <= MAX_UNPACKED,
        "unpacked bytes {total_bytes} exceeded cap {MAX_UNPACKED}"
    );
});
