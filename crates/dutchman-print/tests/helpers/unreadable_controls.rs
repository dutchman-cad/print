//! HTTP recovery must not turn a Stop review into permission to start.
use super::recovery_service as service;
use super::*;

pub(super) async fn check() {
    const JOB: &str = "0123456789abcdef0123456789abcdef";
    for filename in ["saved.json", "queue.json"] {
        for directory in [false, true] {
            let f = Fake::new().await;
            let root = tempfile::tempdir().unwrap();
            let data = root.path().join("data");
            dutchman_serve::prepare_data_dir(&data).unwrap();
            let raw = Arc::new(Printers::new(f.config()).unwrap());
            let safety = Safety::new(raw.clone());
            safety
                .prepare(JOB, &input(root.path()), "test", Options::default())
                .await
                .unwrap();
            safety.clear("test").await.unwrap();
            raw.save(&data.join("jobs.json")).await.unwrap();
            safety.save(&data.join("safety.json")).await.unwrap();
            std::fs::write(data.join("saved.json"), b"{}").unwrap();
            std::fs::write(data.join("queue.json"), b"[]").unwrap();
            let path = data.join(filename);
            let backup = data.join("backup.json");
            std::fs::rename(&path, &backup).unwrap();
            if directory {
                std::fs::create_dir(&path).unwrap();
            } else {
                std::fs::write(&path, b"{invalid").unwrap();
            }
            {
                let mut machine = f.shared.machine.lock().await;
                machine.state = "Printing".into();
                machine.name = Some("external.gcode".into());
            }
            let settings = format!("[backend]\nkind='printers'\n[slicer]\nkind='prusaslicer'\n[[printers]]\nprinter_profile='Machine'\nprint_profile='Draft'\nfilament_profile='PLA'\nkind='octoprint'\nid='test'\nname='Synthetic'\nmodel='Test model'\napi_key='secret'\nurl={}\n", serde_json::to_string(&f.url).unwrap());
            let (_child, address) = service::start_config(root.path(), Some(settings)).await;
            let (code, printers) =
                service::request(&address, "GET", "/api/v1/printers", Value::Null).await;
            assert_eq!(code, 200, "{filename}: {printers}");
            let (code, stop) = service::request(
                &address,
                "POST",
                "/api/v1/confirmations",
                json!({"action":"stop","printer":"test"}),
            )
            .await;
            assert_eq!(code, 201, "{filename}: {stop}");
            let problem = format!(
                "Cannot read {filename}. Check the private data folder and restore a valid backup."
            );
            let problem = problem.as_str();
            let before = f.shared.machine.lock().await.records.len();
            for action in ["start", "pause", "resume", "cancel", "clear"] {
                let job = matches!(action, "start" | "cancel").then_some(JOB);
                let (code, body) = service::request(
                    &address,
                    "POST",
                    "/api/v1/confirmations",
                    json!({"action":action,"printer":"test","job":job}),
                )
                .await;
                // Cancel works like Stop while the saved files are unreadable: it may be
                // confirmed and runs on the tracked job without touching the saved files.
                let cancel = action == "cancel";
                if cancel {
                    assert_eq!(code, 201, "{filename}: {action}: {body}");
                } else {
                    assert_eq!(
                        (code, body["error"].as_str()),
                        (500, Some(problem)),
                        "{filename}: {action}: {body}"
                    );
                }
                let route = if job.is_some() {
                    format!("/api/v1/jobs/{JOB}/{action}")
                } else {
                    format!("/api/v1/printers/test/{action}")
                };
                for confirmation in [Value::Null, stop["id"].clone()] {
                    let (code, body) = service::request(
                        &address,
                        "POST",
                        &route,
                        json!({"confirmation":confirmation}),
                    )
                    .await;
                    if cancel {
                        // Neither a missing confirmation nor Stop's lets Cancel through.
                        assert_ne!(code, 200, "{filename}: {route}: {body}");
                    } else {
                        assert_eq!(
                            (code, body["error"].as_str()),
                            (500, Some(problem)),
                            "{filename}: {route}: {body}"
                        );
                    }
                }
            }
            let mut archive = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
            use std::io::Write as _;
            archive
                .start_file("3D/test.model", zip::write::SimpleFileOptions::default())
                .unwrap();
            archive.write_all(b"<model/>").unwrap();
            archive
                .start_file(
                    "[Content_Types].xml",
                    zip::write::SimpleFileOptions::default(),
                )
                .unwrap();
            archive.write_all(b"<Types/>").unwrap();
            let bytes = archive.finish().unwrap().into_inner();
            let route = format!(
                "/api/v1/jobs?printer=test&confirmation={}",
                stop["id"].as_str().unwrap()
            );
            let (code, body) =
                service::request_bytes(&address, "POST", &route, "model/3mf", bytes).await;
            assert_eq!(
                (code, body["error"].as_str()),
                (500, Some(problem)),
                "{filename}: upload: {body}"
            );
            for (method, route, body) in [
                ("POST", "/api/v1/jobs".to_owned(), json!({})),
                ("GET", "/api/v1/queue".to_owned(), Value::Null),
                (
                    "POST",
                    "/api/v1/queue".to_owned(),
                    json!({"job":JOB,"target":"test","confirmation":stop["id"]}),
                ),
                (
                    "GET",
                    format!("/api/v1/jobs/{JOB}/preview.png"),
                    Value::Null,
                ),
            ] {
                let (code, body) = service::request(&address, method, &route, body).await;
                assert_eq!(
                    (code, body["error"].as_str()),
                    (500, Some(problem)),
                    "{filename}: {route}: {body}"
                );
            }
            {
                let machine = f.shared.machine.lock().await;
                for (method, route, _) in machine.records.iter().skip(before) {
                    assert_eq!(method, Method::GET, "{filename}: {route}");
                    assert!(
                        matches!(
                            route.as_str(),
                            "/api/printer"
                                | "/api/job"
                                | "/api/connection"
                                | "/api/printerprofiles"
                                // Cancelling the tracked job checks the printer's file list.
                                | "/api/files"
                        ),
                        "{filename}: unexpected read {route}"
                    );
                }
            }
            let (code, body) = service::request(
                &address,
                "POST",
                "/api/v1/printers/test/stop",
                json!({"confirmation":stop["id"]}),
            )
            .await;
            assert_eq!(code, 200, "{filename}: {body}");
            assert_eq!(f.commands().await, vec![json!({"command":"cancel"})]);
            // Restore by renaming the bad path aside, portable even for directories.
            std::fs::rename(&path, data.join("damaged")).unwrap();
            std::fs::rename(&backup, &path).unwrap();
            let (code, printers) =
                service::request(&address, "GET", "/api/v1/printers", Value::Null).await;
            assert_eq!(code, 200, "{filename}: {printers}");
            assert_eq!(printers[0]["needs_clearing"], true);
            let (code, body) = service::request(
                &address,
                "POST",
                "/api/v1/confirmations",
                json!({"action":"start","printer":"test","job":JOB}),
            )
            .await;
            assert_eq!(code, 409, "{filename}: {body}");
            // The service restarted after the Stop, so it says why the bed must be checked.
            assert_eq!(
                body["error"],
                "The service restarted. Check the bed, then confirm it is clear."
            );
            {
                let mut machine = f.shared.machine.lock().await;
                machine.name = None;
            }
            let (code, clear) = service::request(
                &address,
                "POST",
                "/api/v1/confirmations",
                json!({"action":"clear","printer":"test"}),
            )
            .await;
            assert_eq!(code, 201, "{filename}: {clear}");
            let (code, body) = service::request(
                &address,
                "POST",
                "/api/v1/printers/test/clear",
                json!({"confirmation":clear["id"]}),
            )
            .await;
            assert_eq!(code, 204, "{filename}: {body}");
            let route = format!("/api/v1/jobs/{JOB}/start");
            let (code, body) =
                service::request(&address, "POST", &route, json!({"confirmation":stop["id"]}))
                    .await;
            assert_eq!(code, 409, "{filename}: {body}");
            assert_eq!(
                body["error"],
                "This confirmation is no longer available. Ask for a new confirmation."
            );
            let (code, start) = service::request(
                &address,
                "POST",
                "/api/v1/confirmations",
                json!({"action":"start","printer":"test","job":JOB}),
            )
            .await;
            assert_eq!(code, 201, "{filename}: {start}");
            let (code, body) = service::request(
                &address,
                "POST",
                &route,
                json!({"confirmation":start["id"]}),
            )
            .await;
            assert_eq!(code, 200, "{filename}: {body}");
            assert_eq!(
                f.commands().await,
                vec![json!({"command":"cancel"}), json!({"command":"start"})]
            );
        }
    }
}
