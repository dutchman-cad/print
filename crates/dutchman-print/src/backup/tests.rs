use super::*;
use serde_json::json;
use std::io::Write as _;

fn archive(path: &Path, files: &[(&str, &[u8])]) {
    let index = Index {
        format_version: 1,
        print_version: "test".into(),
        created_at: crate::history::now(),
        source_data_dir: PathBuf::from("/old"),
        reenter: Vec::new(),
        files: files
            .iter()
            .map(|(name, bytes)| Entry {
                name: (*name).into(),
                size: bytes.len() as u64,
                hash: crate::safety::hash(bytes),
                kind: kind(name).into(),
            })
            .collect(),
    };
    let mut file = std::fs::File::create(path).unwrap();
    container::header(&mut file, &index).unwrap();
    for (_, bytes) in files {
        file.write_all(bytes).unwrap();
    }
}
#[test]
fn backup_round_trip_keeps_unknown_files_and_private_permissions() {
    let dir = tempdir();
    let data = dir.path().join("data");
    std::fs::create_dir(&data).unwrap();
    std::fs::write(data.join("jobs.json"), "{}").unwrap();
    std::fs::write(data.join("queue.json"), "[]").unwrap();
    std::fs::write(data.join("future-state.bin"), [0, 1, 2, 255]).unwrap();
    std::fs::write(data.join("serve.lock"), "").unwrap();
    std::fs::write(data.join("safety.new"), "partial").unwrap();
    let file = dir.path().join("farm.print-backup");
    let report = create(&data, &file, None).unwrap();
    assert_eq!(report.index.files.len(), 3);
    assert!(report.index.files.iter().any(|e| e.kind == "unrecognized"));
    assert!(create(&data, &file, None).is_err());
    let dest = dir.path().join("restored");
    restore(&file, &dest).unwrap();
    assert_eq!(
        std::fs::read(dest.join("future-state.bin")).unwrap(),
        [0, 1, 2, 255]
    );
    assert!(!dest.join("serve.lock").exists());
    assert!(restore(&file, &dest).is_err());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            std::fs::metadata(dest.join("jobs.json"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        assert_eq!(
            std::fs::metadata(&dest).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }
}
#[test]
fn backup_damaged_and_cut_containers_never_create_a_destination() {
    let dir = tempdir();
    let file = dir.path().join("backup");
    archive(
        &file,
        &[("jobs.json", b"{}"), ("unknown", b"some private bytes")],
    );
    let original = std::fs::read(&file).unwrap();
    let destination = dir.path().join("restored");
    // Every cut and every single-byte corruption, including lengths and JSON nesting.
    for cut in 0..original.len() {
        std::fs::write(&file, &original[..cut]).unwrap();
        assert!(restore(&file, &destination).is_err(), "cut {cut}");
        assert!(!destination.exists());
    }
    for at in 0..original.len() {
        let mut damaged = original.clone();
        damaged[at] ^= 0xff;
        std::fs::write(&file, damaged).unwrap();
        assert!(check(&file).is_err(), "byte {at}");
        assert!(restore(&file, &destination).is_err());
        assert!(!destination.exists());
    }
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}
#[test]
fn backup_rejects_traversal_duplicates_versions_sizes_and_trailing_bytes() {
    let dir = tempdir();
    let file = dir.path().join("backup");
    for names in [
        vec!["/escape"],
        vec!["../escape"],
        vec!["a/../../escape"],
        vec!["C:/escape"],
        vec!["a\\escape"],
        vec!["same", "same"],
        vec!["Same", "same"],
        vec!["a", "a/b"],
        vec!["serve.lock"],
        vec!["a/CON.txt"],
    ] {
        let files: Vec<_> = names.iter().map(|s| (*s, b"x".as_slice())).collect();
        archive(&file, &files);
        assert!(restore(&file, &dir.path().join("restored")).is_err());
    }
    archive(&file, &[("file", b"x")]);
    let original = std::fs::read(&file).unwrap();
    let index = container::index(&mut original.as_slice()).unwrap();
    for (version, size) in [(2, 1), (1, MAX_FILE + 1)] {
        let mut index = index.clone();
        index.format_version = version;
        index.files[0].size = size;
        let mut f = std::fs::File::create(&file).unwrap();
        container::header(&mut f, &index).unwrap();
        drop(f);
        assert!(check(&file).is_err());
    }
    std::fs::write(&file, [MAGIC.as_slice(), &u64::MAX.to_le_bytes()].concat()).unwrap();
    assert!(check(&file).is_err());
    std::fs::write(&file, [original.as_slice(), b"extra"].concat()).unwrap();
    assert!(check(&file).is_err());
    assert!(!dir.path().join("restored").exists());
}
#[cfg(unix)]
#[test]
fn backup_rejects_links_in_source_and_restore_destination() {
    use std::os::unix::fs::symlink;
    let dir = tempdir();
    let data = dir.path().join("data");
    std::fs::create_dir(&data).unwrap();
    symlink(dir.path(), data.join("link")).unwrap();
    assert!(create(&data, &dir.path().join("backup"), None).is_err());
    let file = dir.path().join("backup");
    archive(&file, &[("file", b"x")]);
    let alias = dir.path().join("alias");
    symlink(dir.path(), &alias).unwrap();
    assert!(restore(&file, &alias.join("outside")).is_err());
    assert!(!dir.path().join("outside").exists());
}
#[test]
fn backup_redacts_all_credentials_and_url_keys() {
    let dir = tempdir();
    let config = dir.path().join("config.toml");
    std::fs::write(&config, "[backend]\nkind='printers'\n[notify]\ncommand=['/bin/program','hidden-argument']\n[slicer_upload]\nenabled=true\n[slicer_upload.keys]\none='hidden-upload-key'\n[[printers]]\nid='one'\nname='One'\nmodel='One'\nurl='https://user:hidden-url-password@example.invalid/?token=hidden-token'\nproxy='https://user:hidden-proxy@example.invalid/'\napi_key='hidden-api-key'\npassword='hidden-password'\naccess_code='hidden-access-code'\n").unwrap();
    let (bytes, reenter) = config::redact(&config).unwrap();
    assert!(!String::from_utf8(bytes.clone()).unwrap().contains("hidden"));
    assert_eq!(reenter.len(), 7);
    let _: crate::config::Config = toml::from_str(std::str::from_utf8(&bytes).unwrap()).unwrap();
    let data = dir.path().join("data");
    std::fs::create_dir(&data).unwrap();
    let file = dir.path().join("backup");
    create(&data, &file, Some(&config)).unwrap();
    assert!(!String::from_utf8_lossy(&std::fs::read(&file).unwrap()).contains("hidden"));
    restore(&file, &dir.path().join("restored")).unwrap();
    assert_eq!(
        std::fs::read(dir.path().join("restored/backup-config.toml")).unwrap(),
        bytes
    );
}
#[test]
fn backup_restore_preserves_attempts_receipts_and_clears_legacy_beds() {
    let dir = tempdir();
    let file = dir.path().join("backup");
    let safety = json!({"reviews":{"job":{"path":"/old/job/input.3mf","hash":"abc","printer":"one"}},"cleared":{"one":true},"clearance":{"one":true},"stop_required":["one"]});
    let queue = json!([{"attempted":true,"job":"0123456789abcdef0123456789abcdef"}]);
    let jobs =
        json!({"0123456789abcdef0123456789abcdef":{"path":"/old/job/input.3mf","attempted":true}});
    archive(
        &file,
        &[
            ("safety.json", safety.to_string().as_bytes()),
            ("queue.json", queue.to_string().as_bytes()),
            ("jobs.json", jobs.to_string().as_bytes()),
            ("stop-one.json", b"receipt"),
            ("job/input.3mf", b"print file"),
            ("0123456789abcdef0123456789abcdef/input.3mf", b"print file"),
        ],
    );
    let target = dir.path().join("restored");
    restore(&file, &target).unwrap();
    let restored: serde_json::Value =
        serde_json::from_slice(&std::fs::read(target.join("safety.json")).unwrap()).unwrap();
    assert!(restored.get("cleared").is_none());
    assert!(restored.get("clearance").is_none());
    assert_eq!(restored["stop_required"], json!(["one"]));
    assert_eq!(
        restored["reviews"]["job"]["path"],
        target.join("job/input.3mf").to_str().unwrap()
    );
    assert_eq!(
        std::fs::read(target.join("queue.json")).unwrap(),
        queue.to_string().as_bytes()
    );
    assert_eq!(
        std::fs::read(target.join("stop-one.json")).unwrap(),
        b"receipt"
    );
    let jobs: serde_json::Value =
        serde_json::from_slice(&std::fs::read(target.join("jobs.json")).unwrap()).unwrap();
    assert_eq!(jobs["0123456789abcdef0123456789abcdef"]["attempted"], true);
}

#[test]
fn backup_never_copies_the_active_config_from_inside_data() {
    let dir = tempdir();
    let data = dir.path().join("data");
    std::fs::create_dir(&data).unwrap();
    let config = data.join("private.toml");
    std::fs::write(&config, "[backend]\nkind='printers'\n[[printers]]\nid='one'\nname='One'\nmodel='One'\npassword='do-not-copy-me'\n").unwrap();
    for with_config in [false, true] {
        let backup = dir.path().join(format!("backup-{with_config}"));
        let report = create_selected(&data, &backup, Some(&config), with_config).unwrap();
        assert!(!report.index.files.iter().any(|e| e.name == "private.toml"));
        assert_eq!(report.index.files.len(), usize::from(with_config));
        assert!(
            !String::from_utf8_lossy(&std::fs::read(&backup).unwrap()).contains("do-not-copy-me")
        );
    }
}

#[test]
fn backup_bounds_json_allocations_and_ignores_unknown_index_fields() {
    assert!(container::json_limits(&b"[0,".repeat(100_000)).is_err());
    let bytes = [b"{\"a\":\"".as_slice(), &vec![b'x'; (1 << 20) + 1], b"\"}"].concat();
    assert!(container::json_limits(&bytes).is_err());
    let dir = tempdir();
    let file = dir.path().join("backup");
    archive(&file, &[]);
    let bytes = std::fs::read(&file).unwrap();
    let index = container::index(&mut bytes.as_slice()).unwrap();
    let mut value = serde_json::to_value(index).unwrap();
    value["future"] = json!({"harmless":true});
    let encoded = serde_json::to_vec(&value).unwrap();
    let mut file = std::fs::File::create(&file).unwrap();
    file.write_all(MAGIC).unwrap();
    file.write_all(&(encoded.len() as u64).to_le_bytes())
        .unwrap();
    file.write_all(&encoded).unwrap();
    drop(file);
    check(&dir.path().join("backup")).unwrap();
}

#[test]
fn backup_restore_cleans_staging_after_a_later_file_fails() {
    let dir = tempdir();
    let file = dir.path().join("backup");
    archive(
        &file,
        &[
            ("first", b"written to staging"),
            ("simulation-one.safety.json", b"{bad JSON"),
        ],
    );
    let destination = dir.path().join("restored");
    std::fs::create_dir(&destination).unwrap();
    assert!(restore(&file, &destination).is_err());
    assert_eq!(std::fs::read_dir(&destination).unwrap().count(), 0);
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
}
#[test]
fn backup_rejects_a_stable_but_incomplete_queue_snapshot() {
    let dir = tempdir();
    let file = dir.path().join("backup");
    let id = "0123456789abcdef0123456789abcdef";
    archive(
        &file,
        &[
            ("jobs.json", json!({id:{}}).to_string().as_bytes()),
            ("queue.json", json!([{"job":id}]).to_string().as_bytes()),
        ],
    );
    assert!(check(&file).is_err());
    assert!(restore(&file, &dir.path().join("restored")).is_err());
    assert!(!dir.path().join("restored").exists());
}

fn tempdir() -> tempfile::TempDir {
    let root =
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../.lane/backup-tests");
    std::fs::create_dir_all(&root).unwrap();
    tempfile::tempdir_in(std::fs::canonicalize(root).unwrap()).unwrap()
}

#[test]
fn backup_publication_never_overwrites_a_competing_creator() {
    let dir = tempdir();
    let target = dir.path().join("backup");
    let mut pending = restore::Scratch::file(&target).unwrap();
    pending.open().unwrap().write_all(b"new backup").unwrap();
    std::fs::write(&target, b"another creator's backup").unwrap();
    assert!(pending.publish_file(&target).is_err());
    assert_eq!(std::fs::read(&target).unwrap(), b"another creator's backup");
    drop(pending);
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}
