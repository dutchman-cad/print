//! Cross-feature Start checks use our simulated backend, with explicit lost replies and held reads.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
#[allow(dead_code)] // The farm also supplies the planning feature's integration tests.
#[path = "helpers/plan_farm.rs"]
mod plan_farm;
use axum::{body::Body, http::Request};
use dutchman_print::backend::Backend as _;
use plan_farm::{Farm, EPOCH};
use serde_json::{json, Value};
use std::{sync::atomic::Ordering, time::Duration};
use tower::ServiceExt as _;

const CONFIG: &str = "[backend]\nkind='simulated'\n[history]\nkeep_files_gb=1\n[cost]\ncurrency='USD'\nfilament_per_kg=20\n[[printers]]\nid='alpha'\nname='Alpha'\nmodel='Example'\nfilament_profile='PLA'\n[[printers]]\nid='beta'\nname='Beta'\nmodel='Example'\nfilament_profile='PLA'\n[[printers]]\nid='gamma'\nname='Gamma'\nmodel='Example'\nfilament_profile='PLA'\n";

async fn finished(farm: &Farm) -> String {
    let job = farm.upload("alpha", "bracket.3mf", "PLA").await;
    farm.clear("alpha").await;
    farm.job_action(&job, "alpha", "start").await;
    farm.set_time(EPOCH as i64 + 120);
    assert_eq!(
        farm.get(&format!("/api/v1/jobs/{job}")).await["state"],
        "done"
    );
    farm.safety.flush_history().await;
    farm.store.flush().await;
    job
}
async fn confirm(farm: &Farm, entry: &str) -> Value {
    farm.post(
        &format!("/api/v1/queue/{entry}/confirmations"),
        json!({"printer":"alpha"}),
        201,
    )
    .await
}
async fn raw_post(farm: &Farm, path: &str, body: &Value) -> (u16, Value) {
    let reply = farm
        .app
        .clone()
        .oneshot(
            Request::post(path)
                .header("content-type", "application/json")
                .header(
                    "Plugin-Confirmation",
                    dutchman_print::new_job_id().unwrap().repeat(2),
                )
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = reply.status().as_u16();
    let bytes = axum::body::to_bytes(reply.into_body(), 4 << 20)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

#[tokio::test]
async fn stack_repeat_rechecks_match_bed_and_filament_before_dispatch() {
    let dir = tempfile::tempdir().unwrap();
    let farm = Farm::configured(dir.path(), CONFIG);
    let original = finished(&farm).await;
    let repeated = farm
        .post(
            &format!("/api/v1/history/{original}/again"),
            json!({"queue":true,"copies":1}),
            201,
        )
        .await;
    let entry = repeated[0]["id"].as_str().unwrap();
    assert!(farm.get("/api/v1/queue/proposals").await[0]["printer"].is_null());
    // A finished print's old bed acknowledgement never clears the new print.
    let refused = farm
        .post(
            &format!("/api/v1/queue/{entry}/confirmations"),
            json!({"printer":"alpha"}),
            409,
        )
        .await;
    assert_eq!(refused["sent"], false);
    farm.clear("alpha").await;
    assert_eq!(
        farm.get("/api/v1/queue/proposals").await[0]["printer"],
        "alpha"
    );
    // Unknown setup and a newly conflicting material both refuse a formerly matching repeat.
    for unknown in [true, false] {
        farm.probe.unknown_profile.store(unknown, Ordering::SeqCst);
        farm.probe.mismatch.store(!unknown, Ordering::SeqCst);
        let proposal = farm.get("/api/v1/queue/proposals").await;
        assert!(proposal[0]["printer"].is_null(), "{proposal}");
        let refused = farm
            .post(
                &format!("/api/v1/queue/{entry}/confirmations"),
                json!({"printer":"alpha"}),
                409,
            )
            .await;
        assert_eq!(refused["sent"], false);
        assert_eq!(farm.probe.starts.load(Ordering::SeqCst), 1);
    }
    farm.probe.mismatch.store(false, Ordering::SeqCst);
    let started = farm.dispatch(&repeated[0], "alpha").await;
    assert_eq!(started["state"], "printing");
    assert_eq!(farm.probe.starts.load(Ordering::SeqCst), 2);
    farm.safety.shutdown().await.unwrap();
}

#[tokio::test]
async fn stack_file_changed_after_plan_and_confirmation_sends_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let farm = Farm::new(dir.path(), 1);
    let job = farm.upload("alpha", "part.3mf", "PLA").await;
    let entries = farm.add(&job, "alpha", 1).await;
    let entry = entries[0]["id"].as_str().unwrap();
    farm.clear("alpha").await;
    let plan = farm.get("/api/v1/queue/plan").await;
    assert_eq!(plan["current"]["entries"][0]["printer"], "alpha");
    let c = confirm(&farm, entry).await;
    let file = dir.path().join(&job).join("input.3mf");
    let mut bytes = std::fs::read(&file).unwrap();
    bytes.push(0); // Keep the container readable but change its reviewed bytes.
    std::fs::write(&file, bytes).unwrap();
    let refused = farm
        .post(
            &format!("/api/v1/queue/{entry}/dispatch"),
            json!({"confirmation":c["id"]}),
            409,
        )
        .await;
    assert_eq!(refused["sent"], false);
    assert_eq!(farm.probe.starts.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn stack_same_entry_concurrent_dispatch_sends_one_start() {
    let dir = tempfile::tempdir().unwrap();
    let farm = Farm::new(dir.path(), 1);
    let job = farm.upload("alpha", "part.3mf", "PLA").await;
    let entries = farm.add(&job, "alpha", 1).await;
    let entry = entries[0]["id"].as_str().unwrap();
    farm.clear("alpha").await;
    let c = confirm(&farm, entry).await;
    let second_confirmation = confirm(&farm, entry).await;
    farm.probe.hold_start.store(true, Ordering::SeqCst);
    let path = format!("/api/v1/queue/{entry}/dispatch");
    let body = json!({"confirmation":c["id"]});
    let first = raw_post(&farm, &path, &body);
    tokio::pin!(first);
    tokio::select! {
        _ = &mut first => panic!("Start did not reach the held send"),
        _ = farm.probe.entered.notified() => {}
    }
    let (status, refused) = tokio::time::timeout(
        Duration::from_secs(1),
        raw_post(
            &farm,
            &path,
            &json!({"confirmation":second_confirmation["id"]}),
        ),
    )
    .await
    .unwrap();
    assert_eq!(status, 409, "{refused}");
    // The first Start is on its way: this refusal must not read as "nothing was sent".
    assert!(refused["sent"].is_null(), "{refused}");
    assert_eq!(farm.probe.starts.load(Ordering::SeqCst), 1);
    farm.probe.release.add_permits(1);
    assert_eq!(first.await.0, 200);
    assert_eq!(farm.probe.starts.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn stack_lost_start_reply_stays_reserved_across_plan_repeat_and_restart() {
    let dir = tempfile::tempdir().unwrap();
    let farm = Farm::configured(dir.path(), CONFIG);
    let original = finished(&farm).await;
    let repeat = farm
        .post(
            &format!("/api/v1/history/{original}/again"),
            json!({"queue":true,"copies":1}),
            201,
        )
        .await;
    let entry = repeat[0]["id"].as_str().unwrap();
    let job = repeat[0]["job"].as_str().unwrap();
    farm.clear("alpha").await;
    let c = confirm(&farm, entry).await;
    farm.probe.no_reply.store(true, Ordering::SeqCst);
    let (status, error) = raw_post(
        &farm,
        &format!("/api/v1/queue/{entry}/dispatch"),
        &json!({"confirmation":c["id"]}),
    )
    .await;
    assert_ne!(status, 200, "{error}");
    assert_ne!(
        error["sent"], false,
        "an unknown outcome is not proof of non-delivery"
    );
    assert_eq!(farm.probe.starts.load(Ordering::SeqCst), 2);
    farm.clear("alpha").await; // Even a new acknowledgement cannot release an uncertain entry.
    let plan = farm.get("/api/v1/queue/plan?suggest=true").await;
    assert!(plan["current"]["entries"].as_array().unwrap().is_empty());
    assert_eq!(farm.get("/api/v1/queue").await[0]["attempted"], true);
    let (status, again) = raw_post(
        &farm,
        &format!("/api/v1/queue/{entry}/dispatch"),
        &json!({"confirmation":c["id"]}),
    )
    .await;
    assert_eq!(status, 409);
    assert!(again["sent"].is_null(), "{again}");
    let (status, _) = raw_post(
        &farm,
        &format!("/api/v1/history/{job}/again"),
        &json!({"queue":true}),
    )
    .await;
    assert_ne!(status, 201);
    assert_eq!(farm.probe.starts.load(Ordering::SeqCst), 2);
    farm.safety.shutdown().await.unwrap();
    let restarted = Farm::configured(dir.path(), CONFIG);
    assert_eq!(restarted.get("/api/v1/queue").await[0]["attempted"], true);
    let (status, again) = raw_post(
        &restarted,
        &format!("/api/v1/queue/{entry}/dispatch"),
        &json!({"confirmation":c["id"]}),
    )
    .await;
    assert_eq!(status, 409);
    assert!(again["sent"].is_null(), "{again}");
    assert_eq!(restarted.probe.starts.load(Ordering::SeqCst), 0);
    restarted.safety.shutdown().await.unwrap();
}

#[tokio::test]
async fn stack_matching_or_planning_with_costs_never_holds_stop_or_cancel() {
    for route in ["/api/v1/queue/proposals", "/api/v1/queue/plan"] {
        let dir = tempfile::tempdir().unwrap();
        let farm = Farm::configured(dir.path(), CONFIG);
        let stop = farm.upload("alpha", "stop.3mf", "PLA").await;
        let cancel = farm.upload("beta", "cancel.3mf", "PLA").await;
        farm.clear("alpha").await;
        farm.clear("beta").await;
        farm.job_action(&stop, "alpha", "start").await;
        farm.job_action(&cancel, "beta", "start").await;
        let waiting = farm.upload("gamma", "waiting.3mf", "PLA").await;
        farm.clear("gamma").await;
        farm.add(&waiting, "gamma", 1).await;
        *farm.probe.held_job.lock().unwrap() = Some(waiting);

        let read = farm.get(route);
        tokio::pin!(read);
        tokio::select! {
            _ = &mut read => panic!("advisory read did not reach its held job"),
            _ = farm.probe.entered.notified() => {}
        }
        let controls = async {
            farm.printer_action("alpha", "stop").await;
            farm.job_action(&cancel, "beta", "cancel").await;
        };
        tokio::time::timeout(Duration::from_secs(1), controls)
            .await
            .unwrap();
        assert_eq!(farm.probe.stops.load(Ordering::SeqCst), 1);
        assert_eq!(farm.probe.cancels.load(Ordering::SeqCst), 1);
        *farm.probe.held_job.lock().unwrap() = None;
        farm.probe.release.add_permits(2);
        read.await;
        assert_eq!(farm.probe.starts.load(Ordering::SeqCst), 2);
        farm.safety.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn stack_repeat_plate_keeps_parts_estimate_cost_and_queue_count_together() {
    use dutchman_print::plates::{self, Bed, Settings};
    let dir = tempfile::tempdir().unwrap();
    let farm = Farm::configured(dir.path(), CONFIG);
    let input = dir.path().join("clip.stl");
    std::fs::write(&input, "solid clip\nfacet normal 0 0 1\nouter loop\nvertex 0 0 0\nvertex 10 0 0\nvertex 0 10 2\nendloop\nendfacet\nendsolid clip\n").unwrap();
    let (models, layout) = plates::compose(
        &[input],
        &Bed {
            rectangle: [0., 0., 200., 200.],
            height: 200.,
            keep_out: vec![],
        },
        &Settings {
            per_plate: 4,
            brim_width: 0.,
            ..Settings::default()
        },
    )
    .unwrap();
    let plate = dir.path().join("plate.3mf");
    plates::write(&plate, &models, &layout).unwrap();
    let original = farm
        .send(
            Request::post("/api/v1/jobs?printer=alpha&filament_profile=PLA")
                .header("content-type", "model/3mf")
                .body(Body::from(std::fs::read(&plate).unwrap()))
                .unwrap(),
            201,
        )
        .await;
    assert_eq!(original["estimate"]["parts"], 4);
    let job = original["id"].as_str().unwrap();
    farm.clear("alpha").await;
    farm.job_action(job, "alpha", "start").await;
    farm.set_time(EPOCH as i64 + 120);
    assert_eq!(
        farm.get(&format!("/api/v1/jobs/{job}")).await["state"],
        "done"
    );
    farm.safety.flush_history().await;
    farm.store.flush().await;
    // No copies argument means one whole plate, rather than one part of a four-part plate.
    let repeated = farm
        .post(
            &format!("/api/v1/history/{job}/again"),
            json!({"queue":true}),
            201,
        )
        .await;
    let repeated_job = farm
        .get(&format!(
            "/api/v1/jobs/{}",
            repeated[0]["job"].as_str().unwrap()
        ))
        .await;
    assert_eq!(repeated_job["estimate"]["parts"], 4);
    assert_eq!(
        repeated_job["estimate"]["seconds"],
        original["estimate"]["seconds"]
    );
    assert_eq!(
        repeated_job["estimate"]["filament_g"],
        original["estimate"]["filament_g"]
    );
    assert_eq!(
        repeated_job["estimate"]["cost"],
        original["estimate"]["cost"]
    );
    let copies = farm
        .post(
            &format!("/api/v1/history/{job}/again"),
            json!({"queue":true,"copies":8}),
            201,
        )
        .await;
    assert_eq!(copies.as_array().unwrap().len(), 2);
    let refused = farm
        .post(
            &format!("/api/v1/history/{job}/again"),
            json!({"queue":true,"copies":5}),
            400,
        )
        .await;
    assert!(refused["error"]
        .as_str()
        .unwrap()
        .contains("whole multiple"));
    let plan = farm.get("/api/v1/queue/plan?clear_minutes=0").await;
    let rows = plan["current"]["entries"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    let duration = |row: &Value| {
        let timestamp = |key: &str| {
            time::OffsetDateTime::parse(
                row[key].as_str().unwrap(),
                &time::format_description::well_known::Rfc3339,
            )
            .unwrap()
            .unix_timestamp()
        };
        timestamp("end") - timestamp("start")
    };
    for row in rows {
        assert_eq!(
            duration(row),
            original["estimate"]["seconds"].as_i64().unwrap()
        );
    }
    assert_eq!(farm.probe.starts.load(Ordering::SeqCst), 1);
    farm.safety.shutdown().await.unwrap();
}

#[tokio::test]
async fn stack_plan_uses_the_reviewed_target_estimate() {
    let dir = tempfile::tempdir().unwrap();
    let farm = Farm::new(dir.path(), 2);
    let job = farm.upload("alpha", "part.3mf", "PLA").await;
    let entries = farm.add(&job, "beta", 1).await;
    farm.clear("beta").await;
    farm.probe.beta_seconds.store(90, Ordering::SeqCst);
    let entry = entries[0]["id"].as_str().unwrap();
    farm.post(
        &format!("/api/v1/queue/{entry}/confirmations"),
        json!({"printer":"beta"}),
        201,
    )
    .await;
    let source = farm.get(&format!("/api/v1/jobs/{job}")).await;
    assert_ne!(source["estimate"]["seconds"], 90);
    let plan = farm.get("/api/v1/queue/plan").await;
    let row = &plan["current"]["entries"][0];
    let time = |key: &str| {
        time::OffsetDateTime::parse(
            row[key].as_str().unwrap(),
            &time::format_description::well_known::Rfc3339,
        )
        .unwrap()
        .unix_timestamp()
    };
    assert_eq!(row["printer"], "beta");
    assert_eq!(time("end") - time("start"), 90);
    assert_eq!(farm.probe.starts.load(Ordering::SeqCst), 0);
}
