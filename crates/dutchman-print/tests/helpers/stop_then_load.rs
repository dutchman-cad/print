//! Late durable state must never revive a job stopped through the live fallback.
use super::recovery_service as service;
use super::*;
use std::time::Duration;

pub(super) async fn check(kind: &str) {
    check_action(kind, "stop").await;
}

#[allow(dead_code)]
pub(super) async fn check_cancel(kind: &str) {
    check_action(kind, "cancel").await;
}

async fn check_action(kind: &str, action: &str) {
    for blocked in ["jobs.json", "safety.json", "saved.json"] {
        if action == "cancel" && blocked == "jobs.json" {
            continue; // No tracked identity is available until jobs.json has loaded.
        }
        let f = Fake::new().await;
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        dutchman_serve::prepare_data_dir(&data).unwrap();
        let raw = Arc::new(Printers::new(f.config()).unwrap());
        let safety = Safety::new(raw.clone()).with_history(data.clone());
        const JOB: &str = "0123456789abcdef0123456789abcdef";
        safety
            .prepare(JOB, &input(root.path()), "test", Options::default())
            .await
            .unwrap();
        safety.clear("test").await.unwrap();
        safety.start(JOB).await.unwrap();
        safety.flush_history().await;
        raw.save(&data.join("jobs.json")).await.unwrap();
        safety.save(&data.join("safety.json")).await.unwrap();
        std::fs::write(data.join("saved.json"), b"{}").unwrap();
        drop(safety);
        drop(raw);
        let before = f.commands().await;
        let path = data.join(blocked);
        let bytes = std::fs::read(&path).unwrap();
        // Move the real state aside, then hold its replacement open without bytes.
        let replacement = data.join("replacement.json");
        std::fs::rename(&path, &replacement).unwrap();
        assert!(std::process::Command::new("mkfifo")
            .arg(&path)
            .status()
            .unwrap()
            .success());
        let pipe = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        let settings = format!("[backend]\nkind='printers'\n[slicer]\nkind='prusaslicer'\n[[printers]]\nprinter_profile='Machine'\nprint_profile='Draft'\nfilament_profile='PLA'\nkind='{kind}'\nid='test'\nname='Synthetic'\nmodel='Synthetic'\napi_key='secret'\nurl={}\n", serde_json::to_string(&f.url).unwrap());
        let (_child, address) = service::start_config(root.path(), Some(settings)).await;
        let (code, printers) =
            service::request(&address, "GET", "/api/v1/printers", Value::Null).await;
        assert_eq!(code, 200, "{blocked}: {printers}");
        assert_eq!(printers[0]["state"], "printing");
        let began = std::time::Instant::now();
        let (code, challenge) = service::request(
            &address,
            "POST",
            "/api/v1/confirmations",
            json!({"action":action,"printer":"test","job": if action == "cancel" { Some(JOB) } else { None }}),
        )
        .await;
        assert_eq!(code, 201, "{blocked}: {challenge}");
        let action_path = if action == "cancel" {
            format!("/api/v1/jobs/{JOB}/cancel")
        } else {
            "/api/v1/printers/test/stop".to_owned()
        };
        let (code, stopped) = service::request(
            &address,
            "POST",
            &action_path,
            json!({"confirmation":challenge["id"]}),
        )
        .await;
        assert_eq!(code, 200, "{blocked}: {stopped}");
        assert!(
            began.elapsed() < Duration::from_secs(20),
            "{blocked}: {action}"
        );
        let (code, replay) = service::request(
            &address,
            "POST",
            &action_path,
            json!({"confirmation":challenge["id"]}),
        )
        .await;
        assert!((400..500).contains(&code), "{blocked}: {replay}");
        let after_stop = f.commands().await;
        assert_eq!(after_stop.len(), before.len() + 1, "one Stop must go out");
        // Supply the original bytes to an already-open reader as well as restoring
        // the pathname for subsequent loads. The keepalive closes to provide EOF.
        use std::io::Write as _;
        (&pipe).write_all(&bytes).unwrap();
        std::fs::rename(&replacement, &path).unwrap();
        drop(pipe);
        // The read that hung can still hold the file for a moment, and a request in that time is
        // refused. The next ones load it.
        let released = std::time::Instant::now();
        loop {
            let (code, queue) =
                service::request(&address, "GET", "/api/v1/queue", Value::Null).await;
            if code == 200 {
                break;
            }
            assert_eq!(code, 500, "{blocked}: {queue}");
            assert!(
                released.elapsed() < Duration::from_secs(20),
                "{blocked}: {queue}"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        for _ in 0..2 {
            let (code, job) =
                service::request(&address, "GET", &format!("/api/v1/jobs/{JOB}"), Value::Null)
                    .await;
            assert_eq!(code, 200, "{blocked}: {job}");
            // A Stop sent before the saved jobs loaded could not be tied to this job, so
            // the printer's own final report decides how the job later reads. It must
            // never read as live again.
            assert!(
                matches!(job["state"].as_str(), Some("cancelled" | "ended"))
                    || action == "stop" && job["state"] == "failed",
                "{blocked}: {job}"
            );
            let (code, printers) =
                service::request(&address, "GET", "/api/v1/printers", Value::Null).await;
            assert_eq!(code, 200, "{blocked}: {printers}");
            assert_eq!(printers[0]["needs_clearing"], true, "{blocked}: {printers}");
        }
        // History writes are asynchronous. Wait for the one terminal record, then
        // read it again after another reconciliation to catch duplicate appends.
        tokio::time::timeout(Duration::from_secs(60), async {
            loop {
                let rows = dutchman_print::history::query(&data, &Default::default())
                    .await
                    .unwrap();
                let rows: Vec<_> = rows
                    .iter()
                    .filter(|r| r.job_id.as_deref() == Some(JOB))
                    .collect();
                assert!(rows.len() <= 1, "{blocked}: duplicate history");
                if let Some(row) = rows.first() {
                    assert!(
                        if action == "cancel" {
                            matches!(row.outcome.as_str(), "cancelled" | "ended")
                        } else {
                            matches!(
                                row.outcome.as_str(),
                                "stopped" | "ended" | "cancelled" | "failed"
                            )
                        },
                        "{blocked}: {}",
                        row.outcome
                    );
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .unwrap();
        service::request(&address, "GET", &format!("/api/v1/jobs/{JOB}"), Value::Null).await;
        let rows = dutchman_print::history::query(&data, &Default::default())
            .await
            .unwrap();
        assert_eq!(
            rows.iter()
                .filter(|r| r.job_id.as_deref() == Some(JOB))
                .count(),
            1,
            "{blocked}"
        );
        assert_eq!(
            f.commands().await,
            after_stop,
            "{blocked}: no second Start or Stop"
        );
    }
}
