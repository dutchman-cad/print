//! Disk-level regressions: failures must never replace the original state.
#[tokio::test]
async fn damaged_state_bytes_and_directories_remain_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    for name in [
        "jobs.json",
        "saved.json",
        "history-pending.json",
        "history.jsonl",
        "queue.json",
        "confirmations.json",
        "safety.json",
    ] {
        let path = dir.path().join(name);
        for bytes in [b"".as_slice(), b"{", b"{\"future\":true}", b"false"] {
            std::fs::write(&path, bytes).unwrap();
            assert_eq!(crate::safety::read_state(&path).await.unwrap(), bytes);
            assert_eq!(std::fs::read(&path).unwrap(), bytes);
        }
        // Use a separate path so no cleanup can conceal replacement of the input.
        let folder = dir.path().join(format!("{name}.directory"));
        std::fs::create_dir(&folder).unwrap();
        assert!(crate::safety::read_state(&folder).await.is_err());
        assert!(folder.is_dir());
    }
}

#[cfg(unix)]
#[tokio::test]
async fn readonly_state_folder_preserves_saved_bytes() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    for name in [
        "jobs.json",
        "saved.json",
        "history-pending.json",
        "history.jsonl",
        "queue.json",
        "confirmations.json",
        "safety.json",
    ] {
        let path = dir.path().join(name);
        std::fs::write(&path, b"keep").unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o500)).unwrap();
        let result = crate::safety::write_state(&path, b"replace").await;
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(
            result.is_err(),
            "permission tests require an unprivileged runner"
        );
        assert_eq!(std::fs::read(path).unwrap(), b"keep");
    }
}
