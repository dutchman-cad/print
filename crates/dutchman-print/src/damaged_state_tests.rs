//! A failed write must never replace the saved state.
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
