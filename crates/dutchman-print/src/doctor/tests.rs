use super::*;
use crate::config::Config;
use std::{
    path::Path,
    sync::Arc,
    time::{Duration, SystemTime},
};

fn private(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
}
fn config(root: &Path) -> (std::path::PathBuf, Config) {
    let path = root.join("config.toml");
    private(&path, "[backend]\nkind = 'simulated'\n[[printers]]\nid='synthetic'\nname='Synthetic'\nmodel='Invented'\n");
    let config = Config::load(&path).unwrap();
    (path, config)
}

#[test]
fn ranking_text_and_json_agree() {
    let report = Report::new(vec![
        Check::unknown("optional", "Not requested.", "Ask for it."),
        Check::new(
            "bad",
            ResultKind::Broken,
            "A file is missing.",
            "Choose the file.",
        ),
    ]);
    assert_eq!(report.first, Some(1));
    assert!(!report.ok);
    assert!(report.text().contains("First: bad: Choose the file."));
    let value = serde_json::to_value(report).unwrap();
    assert_eq!(value["checks"][0]["result"], "look_at_this");
    assert_eq!(value["checks"][1]["result"], "broken");
    assert!(
        Report::new(vec![Check::unknown(
            "optional",
            "Not supported yet.",
            "Inspect locally."
        )])
        .ok
    );
    assert!(Report::new(Vec::new()).ok);
}

#[test]
fn config_permissions_bounded_files_and_clock() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("private");
    assert_eq!(computer::privacy(&file, "test").result, ResultKind::Broken);
    private(&file, "synthetic");
    assert_eq!(computer::read(&file, 9).unwrap(), "synthetic");
    assert!(computer::read(&file, 8).is_err());
    assert!(computer::read(dir.path(), 100).is_err());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(computer::privacy(&file, "test").result, ResultKind::Fine);
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(computer::privacy(&file, "test").result, ResultKind::Broken);
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&file, &link).unwrap();
        assert!(computer::read(&link, 100).is_err());
    }
    assert_eq!(
        computer::clock(SystemTime::UNIX_EPOCH).result,
        ResultKind::Broken
    );
    assert_eq!(
        computer::clock(SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000)).result,
        ResultKind::Fine
    );
}

#[tokio::test]
async fn damaged_files_are_counted_without_being_changed_and_other_checks_survive() {
    let dir = tempfile::tempdir().unwrap();
    let (path, _) = config(dir.path());
    let damaged = dir.path().join("jobs.damaged.json");
    private(&damaged, "broken saved data");
    let checks = computer::check(&path, dir.path()).await;
    assert!(checks
        .iter()
        .any(|c| c.name == "data-folder.damaged-files" && c.result == ResultKind::Broken));
    assert_eq!(
        std::fs::read_to_string(&damaged).unwrap(),
        "broken saved data"
    );
    assert!(checks
        .iter()
        .any(|c| c.name == "computer.version" && c.result == ResultKind::Fine));
    assert!(!printers::check(None).await.is_empty());
    assert!(!slicers::check(None, dir.path(), false).await.is_empty());
}

#[test]
fn log_categories_withhold_all_text_and_read_only_a_tail() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("private.log");
    private(&path, "authentication failed secret-key\nsave failed /home/private\nslicer error private-preset\nconnection timed out private-address\nerror private-name\n");
    let checks = service::log(Some(&path));
    for kind in ["authentication", "storage", "slicer", "connection", "other"] {
        assert!(
            checks
                .iter()
                .any(|c| c.name == format!("service-log.{kind}")
                    && c.sentence.starts_with("1 recent"))
        );
    }
    let output = Report::new(checks).text();
    for secret in [
        "secret-key",
        "/home/private",
        "private-preset",
        "private-address",
        "private-name",
    ] {
        assert!(!output.contains(secret));
    }
    private(
        &path,
        &format!(
            "{}\nconnection failed newest-secret\n",
            "old error\n".repeat(10000)
        ),
    );
    let checks = service::log(Some(&path));
    assert!(checks
        .iter()
        .any(|c| c.name == "service-log.connection" && c.sentence.starts_with("1 recent")));
    private(&path, "everything fine\n");
    assert!(service::log(Some(&path))
        .iter()
        .all(|c| c.result == ResultKind::Fine));
    assert_eq!(service::log(None)[0].result, ResultKind::LookAtThis);
    assert_eq!(
        service::log(Some(dir.path()))[0].result,
        ResultKind::LookAtThis
    );
}

#[test]
fn running_service_config_is_compared_without_exposing_paths() {
    let dir = tempfile::tempdir().unwrap();
    let (path, _) = config(dir.path());
    let args = format!(
        "dutchman-print\0--config\0{}\0serve\0--log-file=/private/log\0",
        path.display()
    );
    let (check, log) = service::command_config(Some(&args), &path);
    assert_eq!(check.result, ResultKind::Fine);
    assert_eq!(log.as_deref(), Some(Path::new("/private/log")));
    let (check, _) =
        service::command_config(Some("serve\0--config=/missing/private-config\0"), &path);
    assert_eq!(check.result, ResultKind::Broken);
    assert!(!check.sentence.contains("/missing"));
    assert_eq!(
        service::command_config(None, &path).0.result,
        ResultKind::LookAtThis
    );
}

#[tokio::test]
async fn report_export_refuses_existing_files_and_is_private() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("report.txt");
    let report = Report::new(vec![Check::new(
        "printer-1",
        ResultKind::Fine,
        "Readable.",
        "No change needed.",
    )]);
    report.save(&path).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), report.text());
    assert!(report.save(&path).is_err());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o077,
            0
        );
    }
}

#[tokio::test]
async fn secrets_of_every_configured_kind_never_enter_any_output() {
    let dir = tempfile::tempdir().unwrap();
    let (path, mut config) = config(dir.path());
    // The simulator ignores connection fields, letting every secret category be exercised
    // without DNS or any network connection. A raw backend reply must not be exported.
    let secrets = [
        "private-printer-id",
        "Private Printer Name",
        "Private Model",
        "private-host.invalid",
        "private-serial",
        "private-access-code",
        "private-api-key",
        "private-user",
        "private-password",
        "private-board",
        "private-slug",
        "private-job.gcode",
        "Private Preset",
    ];
    let p = config.printers.first_mut().unwrap();
    p.id = secrets[0].into();
    p.name = secrets[1].into();
    p.model = secrets[2].into();
    p.host = Some(secrets[3].into());
    p.url = Some(format!("https://{}/private-folder", secrets[3]));
    p.serial = Some(secrets[4].into());
    p.access_code = Some(secrets[5].into());
    p.api_key = Some(secrets[6].into());
    p.username = Some(secrets[7].into());
    p.password = Some(secrets[8].into());
    p.mainboard_id = Some(secrets[9].into());
    p.slug = Some(secrets[10].into());
    p.external_job = Some(secrets[11].into());
    p.printer_profile = Some(secrets[12].into());
    p.proxy = Some("http://proxy-user:proxy-password@private-proxy.invalid".into());
    p.ca_file = Some(dir.path().join("private-certificate"));
    let checks = printers::check(Some(&config)).await;
    let report = Report::new(checks);
    let export = dir.path().join("redacted-report.txt");
    report.save(&export).unwrap();
    let text = format!(
        "{}{}{}",
        report.text(),
        serde_json::to_string(&report).unwrap(),
        std::fs::read_to_string(export).unwrap()
    );
    for secret in secrets.into_iter().chain([
        "proxy-user",
        "proxy-password",
        "private-proxy.invalid",
        "private-certificate",
    ]) {
        assert!(!text.contains(secret), "leaked {secret}");
    }
    assert!(!text.contains(&dir.path().display().to_string()));
    // A malformed config still produces fixed safe diagnostics, without copying loader text.
    private(&path, "private-password = 'synthetic-super-secret'\n");
    let flags = Flags {
        listen: None,
        ..Default::default()
    };
    let report = run(&flags, &path, dir.path()).await;
    assert!(!report.ok);
    assert!(!report.text().contains("synthetic-super-secret"));
}

#[tokio::test]
async fn printer_checks_cover_fine_broken_and_unavailable() {
    let dir = tempfile::tempdir().unwrap();
    let (_, mut config) = config(dir.path());
    let fine = printers::check(Some(&config)).await;
    assert!(fine
        .iter()
        .any(|c| c.name.ends_with("status-1") && c.result == ResultKind::Fine));
    config.printers.first_mut().unwrap().offline = true;
    let bad = printers::check(Some(&config)).await;
    assert!(bad
        .iter()
        .any(|c| c.name.ends_with("status-1") && c.result == ResultKind::Broken));
}

#[tokio::test]
async fn a_healthy_first_run_has_nothing_to_look_at_but_the_service() {
    let dir = tempfile::tempdir().unwrap();
    let (path, config) = config(dir.path());
    let missing = dir.path().join("not-made-yet");
    let mut checks = computer::check(&path, &missing).await;
    checks.extend(printers::check(Some(&config)).await);
    checks.extend(slicers::check(Some(&config), &missing, false).await);
    // The time zone and, off Unix, file permissions depend on the computer.
    checks.retain(|c| c.name != "computer.time-zone" && !c.name.ends_with("privacy"));
    for check in &checks {
        assert_eq!(check.result, ResultKind::Fine, "{}", check.name);
    }
    assert!(checks.iter().any(|c| c.name == "data-folder"));
    assert!(!missing.exists());
}

async fn mock_service(body: &'static str) -> (std::net::SocketAddr, tokio::task::JoinHandle<()>) {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = vec![0; 4096];
        let count = socket.read(&mut request).await.unwrap();
        assert!(String::from_utf8_lossy(&request[..count]).starts_with("GET /healthz "));
        let reply = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        socket.write_all(reply.as_bytes()).await.unwrap();
    });
    (addr, task)
}

#[tokio::test]
async fn service_probe_recognizes_print_wrong_service_and_missing_version() {
    for (body, expected) in [
        (
            concat!(
                "{\"service\":\"dutchman-print\",\"api\":1,\"version\":\"",
                env!("CARGO_PKG_VERSION"),
                "\"}"
            ),
            ResultKind::Fine,
        ),
        (
            "{\"service\":\"other-private-name\",\"api\":1}",
            ResultKind::LookAtThis,
        ),
        (
            "{\"service\":\"dutchman-print\",\"api\":1}",
            ResultKind::Fine,
        ),
    ] {
        let (addr, task) = mock_service(body).await;
        let checks = service::connection(Some(addr)).await;
        assert_eq!(checks[0].result, expected);
        assert!(!Report::new(checks).text().contains("other-private-name"));
        task.await.unwrap();
    }
    assert_eq!(
        service::connection(Some("192.0.2.1:8730".parse().unwrap())).await[0].result,
        ResultKind::LookAtThis
    );
}

#[tokio::test(start_paused = true)]
async fn a_slow_read_does_not_hold_up_an_independent_read() {
    let dir = tempfile::tempdir().unwrap();
    let (_, config) = config(dir.path());
    let backend = Arc::new(
        crate::simulated::Simulated::new(config, Arc::new(crate::simulated::WallClock)).unwrap(),
    );
    let never = std::future::pending::<()>();
    let fast = printers::reads(backend.as_ref(), "synthetic", "printer-2", None);
    let (slow, fast) = tokio::join!(tokio::time::timeout(Duration::from_secs(4), never), async {
        tokio::time::timeout(Duration::from_secs(1), fast)
            .await
            .unwrap()
    });
    assert!(slow.is_err());
    assert!(fast.iter().any(|c| c.result == ResultKind::Fine));
}

#[test]
fn cube_has_twelve_triangles_and_bounded_coordinates() {
    let bytes = slicers::cube_bytes();
    assert_eq!(bytes.len(), 84 + 12 * 50);
    assert_eq!(&bytes[80..84], &12u32.to_le_bytes());
    for triangle in bytes[84..].as_chunks::<50>().0 {
        for coordinate in triangle[12..48].as_chunks::<4>().0 {
            let value = f32::from_le_bytes(*coordinate);
            assert!(value == 0.0 || value == 5.0);
        }
    }
}

#[cfg(unix)]
#[tokio::test]
async fn diagnostic_programs_are_bounded_and_fail_without_echoing_output() {
    use std::os::unix::fs::PermissionsExt as _;
    let root = tempfile::tempdir().unwrap();
    let program = root.path().join("synthetic-version");
    for (body, okay) in [
        ("echo synthetic-version", true),
        ("echo secret; exit 1", false),
        ("head -c 70000 /dev/zero", false),
    ] {
        private(&program, &format!("#!/bin/sh\n{body}\n"));
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(process::run(&program, &[]).await.is_ok(), okay);
    }
    assert!(process::run(&root.path().join("missing"), &[])
        .await
        .is_err());
}

#[cfg(unix)]
#[tokio::test]
async fn a_version_wrapper_that_never_finishes_is_terminated() {
    use std::os::unix::fs::PermissionsExt as _;
    let root = tempfile::tempdir().unwrap();
    let program = root.path().join("stalled-version");
    private(&program, "#!/bin/sh\nsleep 60\n");
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(
        tokio::time::timeout(Duration::from_secs(5), process::run(&program, &[]))
            .await
            .unwrap()
            .is_err()
    );
}

#[tokio::test]
async fn mock_printer_authentication_and_wrong_kind_have_actionable_results() {
    for status in ["401 Unauthorized", "200 OK"] {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut bytes = [0; 4096];
                    let n = socket.read(&mut bytes).await.unwrap();
                    if n == 0 {
                        return;
                    }
                    assert!(bytes[..n].starts_with(b"GET "));
                    let reply = format!(
                        "HTTP/1.1 {status}\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
                    );
                    let _ = socket.write_all(reply.as_bytes()).await;
                });
            }
        });
        let config: Config = toml::from_str(&format!("[backend]\nkind='printers'\n[[printers]]\nid='synthetic'\nname='Synthetic'\nmodel='Invented'\nkind='octoprint'\nurl='http://{address}'\napi_key='synthetic-secret'\nslicer='none'\n")).unwrap();
        let checks = printers::check(Some(&config)).await;
        assert!(checks
            .iter()
            .any(|c| c.name == "printer-1.status-1" && c.result == ResultKind::Broken));
        assert!(checks
            .iter()
            .filter(|c| c.result == ResultKind::Broken)
            .all(|c| !c.next_step.is_empty()));
        let text = Report::new(checks).text();
        assert!(!text.contains("synthetic-secret"));
        assert!(!text.contains(&address.to_string()));
        server.abort();
    }
}

#[tokio::test]
async fn a_silent_mock_printer_does_not_delay_fast_printer_requests() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let fast_reads = Arc::new(AtomicUsize::new(0));
    let notified = Arc::new(tokio::sync::Notify::new());
    let seen = fast_reads.clone();
    let signal = notified.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let fast_address = listener.local_addr().unwrap();
    let app = axum::Router::new().fallback(move |request: axum::extract::Request| {
        let seen = seen.clone(); let signal = signal.clone();
        async move {
            assert_eq!(request.method(), hyper::Method::GET);
            let value = match request.uri().path() {
                "/api/connection" => serde_json::json!({"current":{"state":"Operational"}}),
                "/api/job" => serde_json::json!({"state":"Operational", "job":{"file":null}, "progress":{}}),
                "/api/printer" => {
                    if seen.fetch_add(1, Ordering::SeqCst) + 1 == 2 { signal.notify_one(); }
                    serde_json::json!({"state":{"text":"Operational", "flags":{"operational":true, "printing":false, "paused":false, "pausing":false, "cancelling":false, "error":false, "ready":true, "closedOrError":false}}, "temperature":{}})
                }
                "/api/files" => serde_json::json!({"files":[]}),
                _ => serde_json::json!({}),
            };
            axum::Json(value)
        }
    });
    let fast = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let slow_address = listener.local_addr().unwrap();
    let (done, mut ended) = tokio::sync::oneshot::channel::<()>();
    let slow = tokio::spawn(async move {
        let mut sockets = Vec::new();
        loop {
            tokio::select! {
                accepted = listener.accept() => { sockets.push(accepted.unwrap().0); if sockets.len() >= 8 { break; } },
                _ = &mut ended => break,
            }
        }
    });
    let printers: String = [slow_address, fast_address].iter().enumerate().map(|(i, address)|
        format!("[[printers]]\nid='p{i}'\nname='Synthetic'\nmodel='Invented'\nkind='octoprint'\nurl='http://{address}'\napi_key='synthetic-key'\nslicer='none'\n")).collect();
    let text = format!("[backend]\nkind='printers'\n{printers}");
    let config: Config = toml::from_str(&text).unwrap();
    let checks = tokio::spawn(async move { printers::check(Some(&config)).await });
    tokio::time::timeout(Duration::from_secs(2), notified.notified())
        .await
        .unwrap();
    assert_eq!(fast_reads.load(Ordering::SeqCst), 2);
    assert!(
        !checks.is_finished(),
        "The silent printer should still be waiting."
    );
    let results = tokio::time::timeout(Duration::from_secs(12), checks)
        .await
        .unwrap()
        .unwrap();
    assert!(results
        .iter()
        .any(|c| c.name == "printer-1.status-1" && c.result == ResultKind::Broken));
    assert!(
        results
            .iter()
            .any(|c| c.name == "printer-2.status-1" && c.result == ResultKind::Fine),
        "{:?}",
        results
            .iter()
            .map(|c| (&c.name, &c.sentence))
            .collect::<Vec<_>>()
    );
    let _ = done.send(());
    slow.await.unwrap();
    fast.abort();
}

#[test]
fn version_extraction_allows_only_known_dotted_versions_and_refuses_secrets() {
    let root = tempfile::tempdir().unwrap();
    let (_, mut config) = config(root.path());
    for (kind, text, expected) in [
        ("prusaslicer", "PrusaSlicer 2.9.4", Some("2.9.4")),
        ("orcaslicer", "OrcaSlicer 2.3.1", Some("2.3.1")),
        ("cura", "Cura_SteamEngine version 5.8.0", Some("5.8.0")),
        ("cura", "wrapper /home/private-user running 5.8.0", None),
        ("prusaslicer", "PrusaSlicer 192.168.1.23", None),
        ("prusaslicer", "PrusaSlicer private-password", None),
    ] {
        assert_eq!(slicers::version(text, kind, &config).as_deref(), expected);
    }
    config.printers.first_mut().unwrap().password = Some("2.9.4".into());
    assert!(slicers::version("PrusaSlicer 2.9.4", "prusaslicer", &config).is_none());
}

#[test]
fn lock_owner_command_never_copies_private_arguments() {
    assert_eq!(
        computer::command_name("dutchman-print\0--config\0/private/print\0serve\0"),
        Some("serve")
    );
    assert_eq!(
        computer::command_name("dutchman-print\0--config=private-file\0print\0/private/model\0"),
        Some("print")
    );
    assert_eq!(
        computer::command_name("dutchman-print\0private-command\0"),
        None
    );
}

#[tokio::test]
async fn inspection_setup_is_validated_by_doctor_without_exposing_its_values() {
    let root = tempfile::tempdir().unwrap();
    let (path, _) = config(root.path());
    let original = std::fs::read_to_string(&path).unwrap();
    let flags = Flags {
        listen: None,
        ..Default::default()
    };
    for (nozzle, expected) in [("0.4", ResultKind::Fine), ("-1", ResultKind::Broken)] {
        private(
            &path,
            &format!("{original}[printers.file_setup]\nnozzle_diameter={nozzle}\nfilament_types=['Private material']\nfirmware_flavor='Private firmware'\n"),
        );
        let report = run(&flags, &path, root.path()).await;
        assert_eq!(
            report
                .checks
                .iter()
                .find(|c| c.name == "config-file")
                .unwrap()
                .result,
            expected
        );
        let text = report.text();
        assert!(!text.contains("Private material"));
        assert!(!text.contains("Private firmware"));
    }
}

#[test]
fn care_diagnosis_never_repairs_or_locks_saved_data() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("care.json");
    assert_eq!(care::check(root.path()).result, ResultKind::Fine);
    for (text, expected) in [
        ("{damaged private-care-note", ResultKind::Broken),
        (
            r#"{"tasks":[],"totals":{},"seen":[],"log":[],"future":true}"#,
            ResultKind::Fine,
        ),
        (
            r#"{"tasks":[],"totals":{},"seen":[],"log":[{}]}"#,
            ResultKind::Broken,
        ),
    ] {
        private(&path, text);
        let check = care::check(root.path());
        assert_eq!(check.result, expected);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        assert!(!check.sentence.contains("private-care-note"));
        assert!(!root.path().join("care.lock").exists());
    }
    std::fs::File::create(&path)
        .unwrap()
        .set_len(crate::care::MAX_BYTES + 1)
        .unwrap();
    assert_eq!(care::check(root.path()).result, ResultKind::Broken);
    #[cfg(unix)]
    {
        let link = root.path().join("linked");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert!(computer::read(&link, crate::care::MAX_BYTES).is_err());
    }
}

#[test]
fn optional_feature_files_are_checked_without_recovery_or_private_output() {
    let root = tempfile::tempdir().unwrap();
    let message = format!("messages-{}.json", "a".repeat(64));
    std::fs::create_dir(root.path().join("kept-files")).unwrap();
    let cost = format!("cost-{}.json", "b".repeat(64));
    for file in [
        "results.jsonl",
        "result-context.jsonl",
        "statistics.json",
        "kept-files/index.json",
        &cost,
        "spools.json",
        "mqtt-discovery.json",
        &message,
    ] {
        private(&root.path().join(file), "{damaged-private-value");
    }
    let checks = saved::check(root.path());
    assert_eq!(checks.len(), 8);
    for check in checks {
        assert_eq!(check.result, ResultKind::Broken);
        assert!(!check.name.contains(&"a".repeat(64)));
        assert!(!check.sentence.contains("private-value"));
    }
    // No locks, quarantine, writes, or repair as a side effect of diagnosis.
    assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 8);
    assert_eq!(
        std::fs::read_to_string(root.path().join(&message)).unwrap(),
        "{damaged-private-value"
    );
    private(&root.path().join("spools.json"), "{\"unknown\":true}");
    private(&root.path().join("mqtt-discovery.json"), "[]");
    let checks = saved::check(root.path());
    for name in ["data-folder.spools", "data-folder.mqtt-discovery"] {
        assert_eq!(
            checks.iter().find(|c| c.name == name).unwrap().result,
            ResultKind::Fine
        );
    }
}

#[test]
fn mqtt_and_phone_credentials_cannot_be_reported_as_slicer_versions() {
    let root = tempfile::tempdir().unwrap();
    let (_, mut config) = config(root.path());
    config.mqtt =
        Some(toml::from_str("host='127.0.0.1'\nuser='reader'\npassword='2.9.4'").unwrap());
    assert_eq!(
        slicers::version("PrusaSlicer 2.9.4", "prusaslicer", &config),
        None
    );
    config.mqtt = None;
    config.messages =
        vec![
            toml::from_str("kind='webhook'\naddress='http://127.0.0.1/event'\ntoken='2.9.4'")
                .unwrap(),
        ];
    assert_eq!(
        slicers::version("PrusaSlicer 2.9.4", "prusaslicer", &config),
        None
    );
    config.messages.first_mut().unwrap().token = None;
    config.messages.first_mut().unwrap().token_file = Some(root.path().join("never-open-secret"));
    assert_eq!(
        slicers::version("PrusaSlicer 2.9.4", "prusaslicer", &config),
        None
    );
    assert!(!root.path().join("never-open-secret").exists());
}

#[test]
fn project_records_and_links_are_checked_without_exposing_or_changing_them() {
    let root = tempfile::tempdir().unwrap();
    let links = root.path().join("projects/links");
    std::fs::create_dir_all(&links).unwrap();
    let record = root
        .path()
        .join("projects")
        .join(format!("{}.json", "a".repeat(32)));
    let link = links.join(format!("{}.json", "b".repeat(32)));
    private(&record, "{private-project-name");
    private(&link, "false");
    let checks = saved::check(root.path());
    assert_eq!(checks.len(), 8);
    for check in checks
        .iter()
        .filter(|c| c.name.starts_with("data-folder.projects"))
    {
        assert_eq!(check.result, ResultKind::Broken);
        assert!(!check.sentence.contains("private-project-name"));
        assert!(!check.name.contains(&"a".repeat(32)));
    }
    assert_eq!(
        std::fs::read_to_string(record).unwrap(),
        "{private-project-name"
    );
    private(&link, &serde_json::to_string(&"c".repeat(32)).unwrap());
    assert_eq!(
        saved::check(root.path())
            .iter()
            .filter(|c| c.name.starts_with("data-folder.projects") && c.result == ResultKind::Fine)
            .count(),
        1
    );
}
