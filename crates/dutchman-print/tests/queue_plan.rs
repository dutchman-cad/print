//! Forecasts exercised through the HTTP router and our simulated three-printer farm.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
#[path = "helpers/plan_farm.rs"]
mod plan_farm;
use plan_farm::{Farm, EPOCH};
use serde_json::{json, Value};
use std::sync::atomic::Ordering;
use std::time::Duration;

fn timestamp(value: &Value) -> i64 {
    time::OffsetDateTime::parse(
        value.as_str().unwrap(),
        &time::format_description::well_known::Rfc3339,
    )
    .unwrap()
    .unix_timestamp()
}
async fn nine_jobs(farm: &Farm) -> Vec<Value> {
    let mut entries = Vec::new();
    for (printer, name, material, target, copies) in [
        ("alpha", "bracket.3mf", "PLA", "any", 3),
        ("beta", "cover.3mf", "PLA", "any", 2),
        ("workbench", "clip.3mf", "PETG", "workbench", 2),
        ("alpha", "unknown-a.3mf", "PLA", "alpha", 1),
        ("workbench", "unknown-b.3mf", "PETG", "workbench", 1),
    ] {
        let job = farm.upload(printer, name, material).await;
        entries.extend(farm.add(&job, target, copies).await);
    }
    assert_eq!(entries.len(), 9);
    entries
}

#[tokio::test]
async fn plan_nine_jobs_follow_forecast_with_fresh_clear_and_start() {
    let dir = tempfile::tempdir().unwrap();
    let farm = Farm::new(dir.path(), 3);
    let entries = nine_jobs(&farm).await;
    let before = farm.get("/api/v1/queue").await;
    let first = farm
        .get("/api/v1/queue/plan?clear_minutes=1&suggest=true")
        .await;
    assert_eq!(
        first,
        farm.get("/api/v1/queue/plan?clear_minutes=1&suggest=true")
            .await
    );
    assert_eq!(before, farm.get("/api/v1/queue").await);
    assert_eq!(farm.probe.starts.load(Ordering::SeqCst), 0);
    let rows = first["current"]["entries"].as_array().unwrap();
    assert_eq!(rows.len(), 9);
    assert!(first["current"]["done"].is_null());
    // Equal availability keeps printer configuration order, and equal jobs keep FIFO.
    assert_eq!(rows[0]["printer"], "alpha");
    assert_eq!(rows[1]["printer"], "beta");
    assert!(timestamp(&rows[2]["start"]) > timestamp(&rows[0]["start"]));
    assert_eq!(
        rows.iter().map(|row| &row["id"]).collect::<Vec<_>>(),
        entries.iter().map(|entry| &entry["id"]).collect::<Vec<_>>()
    );
    assert_eq!(rows[7]["reason"], "No estimate.");
    assert_eq!(rows[8]["reason"], "No estimate.");
    assert_eq!(rows[5]["printer"], "workbench");
    let expected = [
        ("alpha", 60),
        ("beta", 60),
        ("alpha", 180),
        ("beta", 180),
        ("alpha", 300),
        ("workbench", 60),
        ("workbench", 180),
        ("alpha", 420),
        ("workbench", 300),
    ];
    for (row, (printer, seconds)) in rows.iter().zip(expected) {
        assert_eq!(row["printer"], printer);
        assert_eq!(timestamp(&row["start"]), EPOCH as i64 + seconds);
    }
    // Play start/end events in clock order. A person spends the forecast's full minute
    // clearing each bed, then obtains a new acknowledgement and Start confirmation.
    let mut events = Vec::new();
    for (index, row) in rows.iter().enumerate() {
        events.push((timestamp(&row["start"]), 2, index));
        if !row["end"].is_null() {
            events.push((timestamp(&row["end"]) - 1, 1, index));
            events.push((timestamp(&row["end"]), 0, index));
        }
    }
    events.sort();
    let mut running = vec![Value::Null; rows.len()];
    for (at, phase, index) in events {
        farm.set_time(at);
        let row = &rows[index];
        let printer = row["printer"].as_str().unwrap();
        if phase != 2 {
            let job = farm
                .get(&format!(
                    "/api/v1/jobs/{}",
                    running[index]["id"].as_str().unwrap()
                ))
                .await;
            assert_eq!(
                job["state"],
                if phase == 0 { "done" } else { "printing" },
                "{row}"
            );
            assert_eq!(job["printer"], printer);
            if phase == 0 {
                assert_eq!(
                    at - timestamp(&row["start"]),
                    running[index]["estimate"]["seconds"].as_i64().unwrap()
                );
            }
        } else {
            let statuses = farm.get("/api/v1/printers").await;
            let status = statuses
                .as_array()
                .unwrap()
                .iter()
                .find(|p| p["id"] == printer)
                .unwrap();
            assert_eq!(status["state"], "idle");
            farm.clear(printer).await;
            let job = farm.dispatch(&entries[index], printer).await;
            assert_eq!(job["state"], "printing", "{row}");
            assert_eq!(job["printer"], printer);
            running[index] = job;
        }
    }
    assert_eq!(farm.probe.starts.load(Ordering::SeqCst), 9);
}

#[tokio::test]
async fn plan_offline_paused_material_mismatch_and_unknown_estimates() {
    let dir = tempfile::tempdir().unwrap();
    let farm = Farm::new(dir.path(), 3);
    let warmup = farm.upload("workbench", "warmup.3mf", "PETG").await;
    farm.clear("workbench").await;
    farm.job_action(&warmup, "workbench", "start").await;
    farm.printer_action("workbench", "pause").await;
    let entries = nine_jobs(&farm).await;
    // The simulated beta loses connectivity after queueing.
    farm.probe.offline.store(true, Ordering::SeqCst);
    let mismatch = farm.upload("alpha", "wrong-material.3mf", "PETG").await;
    let mismatch = farm.add(&mismatch, "alpha", 1).await;
    let reply = farm.get("/api/v1/queue/plan?clear_minutes=1").await;
    let rows = reply["current"]["entries"].as_array().unwrap();
    for row in rows.iter().take(5) {
        assert_eq!(row["printer"], "alpha");
        assert!(row["start"].is_string());
    }
    assert_eq!(rows[5]["id"], entries[5]["id"]);
    assert!(rows[5]["start"].is_null());
    assert!(rows[5]["reason"].as_str().unwrap().contains("paused"));
    assert_eq!(rows[9]["id"], mismatch[0]["id"]);
    assert!(rows[9]["printer"].is_null());
    assert_eq!(rows[9]["reason"], "Needs PETG on alpha.");
    assert!(reply["current"]["done"].is_null());
    let printers = reply["current"]["printers"].as_array().unwrap();
    assert!(printers[1]["free_from"].is_null());
    assert_eq!(printers[1]["reason"], "Printer offline.");
    // Only the explicit warmup Start above was sent.
    assert_eq!(farm.probe.starts.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn plan_refuses_a_thousand_entries_on_64_printers_before_reading_files() {
    let dir = tempfile::tempdir().unwrap();
    let farm = Farm::new(dir.path(), 64);
    for n in 0..10 {
        let job = farm.upload("alpha", &format!("part{n}.3mf"), "PLA").await;
        farm.add(&job, "any", 100).await;
    }
    let reads = farm.probe.job_reads.load(Ordering::SeqCst);
    farm.send(
        axum::http::Request::get("/api/v1/queue/plan")
            .body(axum::body::Body::empty())
            .unwrap(),
        400,
    )
    .await;
    // Refused before any compatibility/file reads, rather than timing out after work.
    assert_eq!(farm.probe.job_reads.load(Ordering::SeqCst), reads);
    let response = farm
        .send(
            axum::http::Request::get("/api/v1/queue/plan")
                .body(axum::body::Body::empty())
                .unwrap(),
            400,
        )
        .await;
    assert_eq!(
        response["error"],
        "Plan capacity exceeded. Use at most 10,000 entry-printer combinations."
    );
}

#[tokio::test]
async fn plan_pending_read_does_not_block_stop_cancel_add_or_start_confirmation() {
    let dir = tempfile::tempdir().unwrap();
    let farm = Farm::new(dir.path(), 3);
    let stop = farm.upload("alpha", "stop.3mf", "PLA").await;
    farm.clear("alpha").await;
    farm.job_action(&stop, "alpha", "start").await;
    let cancel = farm.upload("beta", "cancel.3mf", "PLA").await;
    farm.clear("beta").await;
    farm.job_action(&cancel, "beta", "start").await;
    let blocked = farm.upload("workbench", "slow-plan.3mf", "PETG").await;
    farm.add(&blocked, "workbench", 1).await;
    let add = farm.upload("workbench", "add.3mf", "PETG").await;
    let confirm = farm.upload("workbench", "confirm.3mf", "PETG").await;
    farm.clear("workbench").await;
    *farm.probe.held_job.lock().unwrap() = Some(blocked);
    let forecast = farm.get("/api/v1/queue/plan");
    tokio::pin!(forecast);
    let finished = tokio::select! {
        _ = &mut forecast => true,
        _ = farm.probe.entered.notified() => false,
    };
    assert!(!finished, "forecast did not reach the held read");
    // The same single-thread runtime must keep serving actions while the forecast is pending.
    let actions = async {
        farm.printer_action("alpha", "stop").await;
        farm.job_action(&cancel, "beta", "cancel").await;
        farm.add(&add, "workbench", 1).await;
        farm.post(
            "/api/v1/confirmations",
            json!({"action":"start","printer":"workbench","job":confirm}),
            201,
        )
        .await;
    };
    tokio::time::timeout(Duration::from_secs(8), actions)
        .await
        .unwrap();
    assert_eq!(farm.probe.stops.load(Ordering::SeqCst), 1);
    assert_eq!(farm.probe.cancels.load(Ordering::SeqCst), 1);
    assert_eq!(farm.probe.starts.load(Ordering::SeqCst), 2);
    // Releasing the read cannot cause a machine action, and the snapshot predates queue add.
    *farm.probe.held_job.lock().unwrap() = None;
    farm.probe.release.add_permits(1);
    let reply = forecast.await;
    assert_eq!(reply["current"]["entries"].as_array().unwrap().len(), 1);
    assert_eq!(farm.get("/api/v1/queue").await.as_array().unwrap().len(), 2);
    assert_eq!(farm.probe.starts.load(Ordering::SeqCst), 2);
    assert_eq!(farm.clock.0.load(Ordering::SeqCst), EPOCH);
}

#[tokio::test(start_paused = true)]
async fn a_switched_off_printer_does_not_cost_the_farm_its_forecast() {
    let dir = tempfile::tempdir().unwrap();
    let farm = Farm::new(dir.path(), 3);
    let job = farm.upload("alpha", "part.3mf", "PLA").await;
    farm.add(&job, "alpha", 1).await;
    farm.probe.offline.store(true, Ordering::SeqCst);
    farm.probe.slow_status.store(true, Ordering::SeqCst);
    let reply = farm.get("/api/v1/queue/plan").await;
    assert_eq!(reply["current"]["entries"][0]["printer"], "alpha");
}

#[tokio::test(start_paused = true)]
async fn plan_stalled_read_times_out_without_starting_or_leaving_queue_locked() {
    let dir = tempfile::tempdir().unwrap();
    let farm = Farm::new(dir.path(), 3);
    let job = farm.upload("alpha", "stalled.3mf", "PLA").await;
    farm.add(&job, "alpha", 1).await;
    *farm.probe.held_job.lock().unwrap() = Some(job);
    let reply = farm
        .send(
            axum::http::Request::get("/api/v1/queue/plan")
                .body(axum::body::Body::empty())
                .unwrap(),
            400,
        )
        .await;
    assert_eq!(
        reply["error"],
        "Plan timed out while reading the printers and the queue. Check slow or unreachable printers, then try again."
    );
    let queue = tokio::time::timeout(Duration::from_millis(100), farm.get("/api/v1/queue"))
        .await
        .unwrap();
    assert_eq!(queue.as_array().unwrap().len(), 1);
    assert_eq!(farm.probe.starts.load(Ordering::SeqCst), 0);
}
