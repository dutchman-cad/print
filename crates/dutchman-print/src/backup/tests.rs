use super::*;
use serde_json::json;
use std::io::Write as _;

fn archive(path: &Path, files: &[(&str, &[u8])]) {
    let index = Index {
        format_version: 1,
        print_version: "test".into(),
        created_at: crate::history::now(),
        source_data_dir: PathBuf::from("/old"),
        source_data_dir_given: None,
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
    restore(&file, &alias.join("outside")).unwrap();
    assert_eq!(
        std::fs::read(dir.path().join("outside/file")).unwrap(),
        b"x"
    );
    let target_link = dir.path().join("target-link");
    symlink(dir.path().join("outside"), &target_link).unwrap();
    assert!(restore(&file, &target_link).is_err());
    let missing_link = dir.path().join("missing-link");
    symlink(dir.path().join("missing"), &missing_link).unwrap();
    assert!(restore(&file, &missing_link).is_err());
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
    assert!(container::json_limits(&b"[0,".repeat(600_000)).is_err());
    // A full job list fits: 5,000 records with 40 text fields each.
    let record: serde_json::Map<_, _> = (0..40)
        .map(|n| (format!("field{n}"), json!("value")))
        .collect();
    let jobs: serde_json::Map<_, _> = (0..5000)
        .map(|n| (format!("job{n}"), json!(record)))
        .collect();
    container::json_limits(&serde_json::to_vec(&jobs).unwrap()).unwrap();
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

#[test]
fn backup_streams_a_150_mib_print_file_through_create_check_and_restore() {
    let dir = tempdir();
    let data = dir.path().join("data");
    std::fs::create_dir(&data).unwrap();
    let job = data.join("0123456789abcdef0123456789abcdef");
    std::fs::create_dir(&job).unwrap();
    let mut input = std::fs::File::create(job.join("input.gcode")).unwrap();
    // A sparse file keeps input generation quick and still exercises every payload byte.
    input.set_len(150 << 20).unwrap();
    input.write_all(b"; print file\n").unwrap();
    drop(input);
    let archive = dir.path().join("backup");
    let created = create(&data, &archive, None).unwrap();
    let checked = check(&archive).unwrap();
    assert_eq!(created.index.files, checked.index.files);
    let target = dir.path().join("restored");
    let restored = restore(&archive, &target).unwrap();
    assert_eq!(created.index.files, restored.index.files);
    let output =
        std::fs::File::open(target.join("0123456789abcdef0123456789abcdef/input.gcode")).unwrap();
    let (size, hash) = crate::safety::hash_stream(output, std::io::sink()).unwrap();
    assert_eq!(size, 150 << 20);
    assert_eq!(hash, created.index.files[0].hash);
}

#[test]
fn backup_uses_storage_limits_and_names_the_input_when_creation_is_refused() {
    let dir = tempdir();
    let data = dir.path().join("data");
    std::fs::create_dir(&data).unwrap();
    std::fs::write(data.join("one.gcode"), b"12345").unwrap();
    std::fs::write(data.join("two.gcode"), b"67890").unwrap();
    let archive = dir.path().join("backup");
    let mut storage = crate::StorageConfig {
        max_upload: 4,
        max_data: 10,
        ..crate::StorageConfig::default()
    };
    let error = create_with_storage(&data, &archive, None, &storage)
        .err()
        .unwrap();
    assert!(
        error.contains(".gcode: per-file limit is 4 bytes"),
        "{error}"
    );
    assert!(!error.contains("damaged"));
    assert!(!archive.exists());
    storage.max_upload = 5;
    storage.max_data = 9;
    let error = create_with_storage(&data, &archive, None, &storage)
        .err()
        .unwrap();
    assert!(
        error.contains(".gcode: total payload limit is 9 bytes"),
        "{error}"
    );
    assert!(!archive.exists());
    storage.max_data = 10;
    create_with_storage(&data, &archive, None, &storage).unwrap();
    check(&archive).unwrap();
    restore(&archive, &dir.path().join("restored")).unwrap();
}

#[test]
fn backup_accepts_busy_farm_sizes_but_bounds_interpreted_state_and_reader_ceilings() {
    let dir = tempdir();
    let file = dir.path().join("backup");
    archive(&file, &[("print.gcode", b"x")]);
    let mut index = check(&file).unwrap().index;
    index.files[0].size = 150 << 20;
    for n in 0..10 {
        let mut entry = index.files[0].clone();
        entry.name = format!("print-{n}.gcode");
        index.files.push(entry);
    }
    container::validate_index(&index).unwrap(); // More than the old 1 GiB total cap.
    index.files[0].size = MAX_FILE + 1;
    assert!(container::validate_index(&index).is_err());
    index.files[0].name = "jobs.json".into();
    index.files[0].size = MAX_JSON + 1;
    assert!(container::validate_index(&index).is_err());
    let data = dir.path().join("data");
    std::fs::create_dir(&data).unwrap();
    std::fs::File::create(data.join("jobs.json"))
        .unwrap()
        .set_len(MAX_JSON + 1)
        .unwrap();
    let error = create(&data, &dir.path().join("new-backup"), None)
        .err()
        .unwrap();
    assert!(
        error.contains("jobs.json: the interpreted state limit"),
        "{error}"
    );
    index.files.truncate(1);
    index.files[0].name = "print.gcode".into();
    index.files[0].size = MAX_FILE;
    for n in 0..16 {
        let mut entry = index.files[0].clone();
        entry.name = format!("full-{n}.gcode");
        index.files.push(entry);
    }
    assert!(container::validate_index(&index).is_err());
}

#[test]
fn backup_chunked_hash_matches_the_shared_hash_and_caps_read_requests() {
    struct SmallReads(std::io::Cursor<Vec<u8>>);
    impl std::io::Read for SmallReads {
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            assert!(buffer.len() <= 64 << 10);
            let count = buffer.len().min(997);
            self.0.read(&mut buffer[..count])
        }
    }
    let bytes = vec![37u8; (64 << 10) * 3 + 5];
    let mut output = Vec::new();
    let (size, hash) =
        crate::safety::hash_stream(SmallReads(std::io::Cursor::new(bytes.clone())), &mut output)
            .unwrap();
    assert_eq!(size, bytes.len() as u64);
    assert_eq!(hash, crate::safety::hash(&bytes));
    assert_eq!(output, bytes);
}

#[test]
fn backup_recognizes_later_state_and_skips_all_top_level_transients() {
    let dir = tempdir();
    let data = dir.path().join("data");
    std::fs::create_dir(&data).unwrap();
    let names = [
        "results.jsonl",
        "result-context.jsonl",
        "inbox-parts.json",
        "care.json",
    ];
    for name in names {
        std::fs::write(
            data.join(name),
            b"future state, copied without interpretation",
        )
        .unwrap();
    }
    std::fs::write(data.join("other.json"), b"unrecognized").unwrap();
    std::fs::create_dir(data.join("files")).unwrap();
    std::fs::write(data.join("files/keep.lock"), b"nested file").unwrap();
    std::fs::write(data.join("files/keep.new"), b"nested scratch name").unwrap();
    std::fs::write(data.join("future.lock"), b"locked").unwrap();
    std::fs::write(data.join("future.new"), b"incomplete").unwrap();
    #[cfg(windows)]
    let _held = {
        use std::os::windows::fs::OpenOptionsExt as _;
        std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(data.join("future.lock"))
            .unwrap()
    };
    let archive = dir.path().join("backup");
    let report = create(&data, &archive, None).unwrap();
    for name in names {
        assert_eq!(
            report
                .index
                .files
                .iter()
                .find(|e| e.name == name)
                .unwrap()
                .kind,
            "state"
        );
    }
    assert_eq!(report.index.files.len(), 7);
    assert_eq!(
        report
            .index
            .files
            .iter()
            .find(|e| e.name == "other.json")
            .unwrap()
            .kind,
        "unrecognized"
    );
    let target = dir.path().join("restored");
    restore(&archive, &target).unwrap();
    assert!(!target.join("future.lock").exists());
    assert!(!target.join("future.new").exists());
    assert_eq!(
        std::fs::read(target.join("files/keep.lock")).unwrap(),
        b"nested file"
    );
    assert_eq!(
        std::fs::read(target.join("care.json")).unwrap(),
        b"future state, copied without interpretation"
    );
}

#[cfg(unix)]
#[test]
fn backup_restore_keeps_writes_and_rename_in_the_pinned_parent() {
    use std::os::unix::fs::symlink;
    let dir = tempdir();
    let original = dir.path().join("original");
    let moved = dir.path().join("moved");
    let other = dir.path().join("other");
    std::fs::create_dir(&original).unwrap();
    std::fs::create_dir(&other).unwrap();
    let alias = dir.path().join("alias");
    symlink(&original, &alias).unwrap();
    let mut destination = destination::Destination::resolve(&alias.join("restored")).unwrap();
    // Replace the resolved path as well as the supplied alias before creating any files.
    std::fs::rename(&original, &moved).unwrap();
    symlink(&other, &original).unwrap();
    std::fs::remove_file(&alias).unwrap();
    symlink(&other, &alias).unwrap();
    destination.empty().unwrap();
    destination.stage().unwrap();
    destination
        .file("job/input.gcode")
        .unwrap()
        .write_all(b"correct folder")
        .unwrap();
    destination.publish().unwrap();
    assert_eq!(
        std::fs::read(moved.join("restored/job/input.gcode")).unwrap(),
        b"correct folder"
    );
    assert_eq!(std::fs::read_dir(&other).unwrap().count(), 0);
}

#[cfg(unix)]
#[test]
fn a_data_folder_reached_through_a_link_is_restored_to_the_new_folder() {
    let dir = tempdir();
    let real = dir.path().join("real");
    let link = dir.path().join("link");
    std::fs::create_dir_all(real.join("job")).unwrap();
    std::os::unix::fs::symlink(&real, &link).unwrap();
    std::fs::write(real.join("job/input.3mf"), b"part").unwrap();
    // As Print saves it: with the folder it was given, not the one the link leads to.
    let state = json!({"reviews":{"job":{"path":link.join("job/input.3mf"),"hash":"abc","printer":"one",
        "project":{"data":link}}}});
    std::fs::write(real.join("safety.json"), state.to_string()).unwrap();
    let file = dir.path().join("farm.print-backup");
    let report = create(&link, &file, None).unwrap();
    assert_eq!(report.index.source_data_dir, real);
    assert_eq!(report.index.source_data_dir_given, Some(link.clone()));
    let restored = dir.path().join("restored");
    restore(&file, &restored).unwrap();
    let state: serde_json::Value =
        serde_json::from_slice(&std::fs::read(restored.join("safety.json")).unwrap()).unwrap();
    let review = &state["reviews"]["job"];
    assert_eq!(review["path"], json!(restored.join("job/input.3mf")));
    assert_eq!(review["project"]["data"], json!(restored));
    // A file such a path names must be in the backup, as for a folder without a link.
    std::fs::remove_file(real.join("job/input.3mf")).unwrap();
    assert!(create(&link, &dir.path().join("second.print-backup"), None).is_err());
}
