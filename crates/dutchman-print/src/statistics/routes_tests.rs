use super::*;
use crate::backend::{JobState, PrinterState};

#[tokio::test]
async fn stop_and_running_cancel_ignore_statistics_locks_and_damaged_storage() {
    for name in ["stop", "cancel"] {
        let dir = tempfile::tempdir().unwrap();
        let mut text = String::from("[backend]\nkind='simulated'\n[[printers]]\nid='demo'\nname='Demo'\nmodel='Synthetic'\n");
        if name == "stop" {
            text.push_str("external_job='Synthetic part'\n");
        }
        let raw = Arc::new(
            crate::simulated::Simulated::new(
                toml::from_str(&text).unwrap(),
                Arc::new(crate::simulated::SystemClock::default()),
            )
            .unwrap(),
        );
        let app = super::super::coverage_tests::app_with(dir.path(), raw.clone());
        let id = "a".repeat(32);
        if name == "cancel" {
            let input = dir.path().join("synthetic.3mf");
            std::fs::write(&input, b"synthetic").unwrap();
            raw.prepare(&id, &input, "demo", Options::default())
                .await
                .unwrap();
            raw.start(&id).await.unwrap();
            app.saved.lock().await.insert(
                id.clone(),
                Saved {
                    options: Options::default(),
                    created: app.config.clock.now(),
                    preview: None,
                    files: None,
                },
            );
        }
        let challenge = app
            .confirmations
            .issue_with_clock(
                &app.backend,
                Intent {
                    action: name.into(),
                    printer: "demo".into(),
                    job: (name == "cancel").then(|| id.clone()),
                },
                app.config.clock.as_ref(),
                app.config.confirmation_ttl,
            )
            .await
            .unwrap();
        std::fs::write(dir.path().join("statistics.json"), b"damaged").unwrap();
        let _history = crate::history::lock(dir.path()).await.unwrap();
        let _refresh = app.statistics.refresh.lock().await;
        let _snapshot = app.statistics.snapshot.lock().await;
        let mut headers = HeaderMap::new();
        headers.insert("Plugin-Confirmation", "b".repeat(64).parse().unwrap());
        let request = Request::builder()
            .uri(format!("/?confirmation={}", challenge.id))
            .body(axum::body::Body::empty())
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            if name == "stop" {
                stop(State(app.clone()), Path("demo".into()), headers, request)
                    .await
                    .map(|_| ())
            } else {
                action(&app, &id, headers, request, "cancel")
                    .await
                    .map(|_| ())
            }
        })
        .await
        .unwrap()
        .unwrap();
        if name == "stop" {
            assert_eq!(raw.printer("demo").await.unwrap().state, PrinterState::Idle);
        } else {
            assert_eq!(raw.job(&id).await.unwrap().state, JobState::Cancelled);
        }
        assert_eq!(
            std::fs::read(dir.path().join("statistics.json")).unwrap(),
            b"damaged"
        );
    }
}
