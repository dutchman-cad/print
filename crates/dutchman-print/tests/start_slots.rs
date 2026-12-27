//! Combined slot, project, repeat, and machine-control boundaries; no real printers.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
#[allow(dead_code)]
#[path = "helpers/plan_farm.rs"]
mod plan_farm;
use axum::{body::Body, http::Request};
use dutchman_print::{backend::Backend as _, slots::Slot};
use plan_farm::{Farm, EPOCH};
use serde_json::{json, Value};
use std::{
    io::{Cursor, Write as _},
    path::Path,
    sync::{atomic::Ordering, Arc},
    time::Duration,
};
use tower::ServiceExt as _;

const CONFIG: &str = "[backend]\nkind='simulated'\n[history]\nkeep_files_gb=1\n[[printers]]\nid='alpha'\nname='Alpha'\nmodel='Example'\nfilament_profile='PLA'\n[[printers]]\nid='beta'\nname='Beta'\nmodel='Example'\nfilament_profile='PLA'\n[[printers]]\nid='gamma'\nname='Gamma'\nmodel='Example'\nfilament_profile='PLA'\n";
fn loaded() -> Vec<Slot> {
    vec![Slot {
        unit: Some(0),
        slot: 3,
        material: Some("PLA".into()),
        color: Some("#00FF00".into()),
        name: None,
        remaining_percent: Some(90),
        active: Some(false),
        empty: Some(false),
        source: "Local test report".into(),
    }]
}
fn set_slots(farm: &Farm, slots: Vec<Slot>) {
    farm.probe
        .slots
        .lock()
        .unwrap()
        .insert("alpha".into(), slots);
}
fn bytes() -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, text) in [
        ("3D/demo.model", "<model/>"),
        ("[Content_Types].xml", "<Types/>"),
        (
            "Metadata/project_settings.config",
            r##"{"filament_type":["PLA"],"filament_colour":["#00FF00"]}"##,
        ),
    ] {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}
async fn mapped(farm: &Farm) -> String {
    let job = farm
        .send(
            Request::post("/api/v1/jobs?printer=alpha&filament_profile=PLA&slot_map=1%3D3")
                .header("content-type", "model/3mf")
                .body(Body::from(bytes()))
                .unwrap(),
            201,
        )
        .await;
    assert!(job["estimate"]["note"]
        .as_str()
        .unwrap()
        .contains("Selected --slot-map 1=3"));
    job["id"].as_str().unwrap().into()
}
async fn raw_post(farm: &Farm, path: &str, body: Value) -> (u16, Value) {
    let response = farm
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
    let status = response.status().as_u16();
    let bytes = axum::body::to_bytes(response.into_body(), 4 << 20)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}
async fn confirmation(farm: &Farm, entry: &Value, printer: &str) -> Value {
    farm.post(
        &format!(
            "/api/v1/queue/{}/confirmations",
            entry["id"].as_str().unwrap()
        ),
        json!({"printer":printer}),
        201,
    )
    .await
}
async fn refused(farm: &Farm, entry: &Value, c: &Value) {
    let error = farm
        .post(
            &format!("/api/v1/queue/{}/dispatch", entry["id"].as_str().unwrap()),
            json!({"confirmation":c["id"]}),
            409,
        )
        .await;
    assert_eq!(error["sent"], false, "{error}");
    assert_eq!(farm.get("/api/v1/queue").await[0]["attempted"], false);
}
async fn done(farm: &Farm, job: &str, at: u64) {
    farm.set_time(at as i64);
    assert_eq!(
        farm.get(&format!("/api/v1/jobs/{job}")).await["state"],
        "done"
    );
    farm.safety.flush_history().await;
    farm.store.flush().await;
}

#[tokio::test]
async fn chosen_slot_refuses_empty_unknown_or_other_material_before_any_send() {
    for change in ["empty", "unknown", "missing", "material"] {
        for changed_since_review in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let farm = Farm::configured(dir.path(), CONFIG);
            let mut changed = loaded();
            match change {
                "empty" => changed[0].empty = Some(true),
                "unknown" => {
                    changed[0].material = None;
                    changed[0].empty = None;
                }
                "missing" => changed.clear(),
                _ => changed[0].material = Some("PETG".into()),
            }
            set_slots(
                &farm,
                if changed_since_review {
                    loaded()
                } else {
                    changed.clone()
                },
            );
            let job = mapped(&farm).await;
            let entries = farm.add(&job, "alpha", 1).await;
            farm.clear("alpha").await;
            // A new confirmation cannot authorize an old choice on a changed load.
            set_slots(&farm, changed);
            let c = confirmation(&farm, &entries[0], "alpha").await;
            refused(&farm, &entries[0], &c).await;
            assert_eq!(farm.probe.starts.load(Ordering::SeqCst), 0);
        }
    }
}

#[tokio::test]
async fn direct_start_and_queue_copy_recheck_the_same_slot_choice() {
    let dir = tempfile::tempdir().unwrap();
    let farm = Farm::configured(dir.path(), CONFIG);
    set_slots(&farm, loaded());
    let direct = mapped(&farm).await;
    farm.clear("alpha").await;
    let mut changed = loaded();
    changed[0].material = Some("ABS".into());
    set_slots(&farm, changed.clone());
    let c = farm
        .post(
            "/api/v1/confirmations",
            json!({"action":"start","printer":"alpha","job":direct}),
            201,
        )
        .await;
    let error = farm
        .post(
            &format!("/api/v1/jobs/{direct}/start"),
            json!({"confirmation":c["id"]}),
            409,
        )
        .await;
    assert_eq!(error["sent"], false);
    assert_eq!(farm.probe.starts.load(Ordering::SeqCst), 0);
    set_slots(&farm, loaded());
    let source = mapped(&farm).await;
    let copies = farm.add(&source, "alpha", 2).await;
    farm.dispatch(&copies[0], "alpha").await;
    done(&farm, &source, EPOCH + 120).await;
    farm.clear("alpha").await;
    set_slots(&farm, changed);
    let c = confirmation(&farm, &copies[1], "alpha").await;
    refused(&farm, &copies[1], &c).await;
    assert_eq!(farm.probe.starts.load(Ordering::SeqCst), 1);
    // A different printer's matching material never grants its physically numbered tray.
    let (status, _) = raw_post(
        &farm,
        &format!(
            "/api/v1/queue/{}/confirmations",
            copies[1]["id"].as_str().unwrap()
        ),
        json!({"printer":"beta"}),
    )
    .await;
    assert_eq!(status, 409);
}

#[tokio::test]
async fn repeat_keeps_its_map_and_refuses_a_changed_load_or_another_printer() {
    let dir = tempfile::tempdir().unwrap();
    let farm = Farm::configured(dir.path(), CONFIG);
    set_slots(&farm, loaded());
    let job = mapped(&farm).await;
    farm.clear("alpha").await;
    farm.job_action(&job, "alpha", "start").await;
    done(&farm, &job, EPOCH + 120).await;
    let path = format!("/api/v1/history/{job}/again");
    let error = farm.post(&path, json!({"printer":"beta"}), 409).await;
    assert!(error["error"].as_str().unwrap().contains("another printer"));
    let repeated = farm
        .post(&path, json!({"queue":true,"copies":1}), 201)
        .await;
    let repeated_job = farm
        .get(&format!(
            "/api/v1/jobs/{}",
            repeated[0]["job"].as_str().unwrap()
        ))
        .await;
    assert!(repeated_job["estimate"]["note"]
        .as_str()
        .unwrap()
        .contains("Selected --slot-map 1=3"));
    farm.clear("alpha").await;
    set_slots(&farm, vec![]);
    let c = confirmation(&farm, &repeated[0], "alpha").await;
    refused(&farm, &repeated[0], &c).await;
    assert_eq!(farm.probe.starts.load(Ordering::SeqCst), 1);
}

async fn project(farm: &Farm, root: &Path, count: u32, target: &str) -> String {
    std::fs::write(root.join("part.3mf"), bytes()).unwrap();
    let file = root.join("project.toml");
    std::fs::write(&file, format!("name='Assembly'\n[[parts]]\nfile='part.3mf'\ncount={count}\nmaterial='PLA'\nprinter='{target}'\n[parts.options]\nfilament_profile='PLA'\n")).unwrap();
    farm.post("/api/v1/projects", json!({"file":file}), 201)
        .await["id"]
        .as_str()
        .unwrap()
        .into()
}
fn project_config(root: &Path) -> String {
    format!(
        "{CONFIG}\n[projects]\nfolder={}\n",
        serde_json::to_string(root).unwrap()
    )
}
async fn part(farm: &Farm, project: &str) -> Value {
    farm.get(&format!("/api/v1/projects/{project}")).await["parts"][0].clone()
}
async fn queue_part(farm: &Farm, project: &str) -> Value {
    farm.post(
        &format!("/api/v1/projects/{project}/queue"),
        json!({"part":1,"count":1}),
        200,
    )
    .await["queued"][0]
        .clone()
}

#[tokio::test]
async fn project_changed_after_review_refuses_the_rebound_job_without_counting() {
    let dir = tempfile::tempdir().unwrap();
    let farm = Farm::configured(&dir.path().join("data"), &project_config(dir.path()));
    let id = project(&farm, dir.path(), 2, "any").await;
    let entry = queue_part(&farm, &id).await;
    farm.clear("beta").await;
    let c = confirmation(&farm, &entry, "beta").await;
    let before = part(&farm, &id).await;
    // Change the original part, not just the job's private copy.
    let mut changed = bytes();
    changed.push(0);
    std::fs::write(dir.path().join("part.3mf"), changed).unwrap();
    refused(&farm, &entry, &c).await;
    let after = part(&farm, &id).await;
    for key in ["printed", "printing", "queued", "missing", "unresolved"] {
        assert_eq!(before[key], after[key], "{key}");
    }
    assert_eq!(after["printed"], 0);
    assert_eq!(farm.probe.starts.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn project_counts_each_success_once_after_lost_reply_repeat_and_restart() {
    let dir = tempfile::tempdir().unwrap();
    let config = project_config(dir.path());
    let data = dir.path().join("data");
    let farm = Farm::configured(&data, &config);
    let id = project(&farm, dir.path(), 3, "alpha").await;
    let first = queue_part(&farm, &id).await;
    let job = first["job"].as_str().unwrap();
    farm.clear("alpha").await;
    farm.dispatch(&first, "alpha").await;
    done(&farm, job, EPOCH + 120).await;
    assert_eq!(part(&farm, &id).await["printed"], 1);
    let repeated = farm
        .post(
            &format!("/api/v1/history/{job}/again"),
            json!({"queue":true,"copies":1}),
            201,
        )
        .await;
    farm.clear("alpha").await;
    farm.dispatch(&repeated[0], "alpha").await;
    done(&farm, repeated[0]["job"].as_str().unwrap(), EPOCH + 240).await;
    assert_eq!(part(&farm, &id).await["printed"], 1);
    let second = queue_part(&farm, &id).await;
    farm.clear("alpha").await;
    let c = confirmation(&farm, &second, "alpha").await;
    farm.probe.no_reply.store(true, Ordering::SeqCst);
    farm.probe.accept_no_reply.store(true, Ordering::SeqCst);
    let path = format!("/api/v1/queue/{}/dispatch", second["id"].as_str().unwrap());
    let (status, error) = raw_post(&farm, &path, json!({"confirmation":c["id"]})).await;
    assert_ne!(status, 200);
    assert!(error["sent"].is_null(), "{error}");
    done(&farm, second["job"].as_str().unwrap(), EPOCH + 360).await;
    for _ in 0..2 {
        assert_eq!(part(&farm, &id).await["printed"], 2);
    }
    assert_eq!(farm.probe.starts.load(Ordering::SeqCst), 3);
    farm.safety.shutdown().await.unwrap();
    let restarted = Farm::configured(&data, &config);
    restarted.set_time((EPOCH + 360) as i64);
    assert_eq!(part(&restarted, &id).await["printed"], 2);
    let (status, error) = raw_post(&restarted, &path, json!({"confirmation":c["id"]})).await;
    assert_eq!(status, 409);
    assert!(error["sent"].is_null(), "{error}");
    assert_eq!(restarted.probe.starts.load(Ordering::SeqCst), 0);
}

async fn controls(farm: &Farm, cancel: &str) {
    tokio::time::timeout(Duration::from_secs(1), async {
        farm.printer_action("alpha", "stop").await;
        farm.job_action(cancel, "beta", "cancel").await;
    })
    .await
    .unwrap();
    assert_eq!(farm.probe.stops.load(Ordering::SeqCst), 1);
    assert_eq!(farm.probe.cancels.load(Ordering::SeqCst), 1);
}
async fn running_controls(farm: &Farm) -> String {
    let stop = farm.upload("alpha", "stop.3mf", "PLA").await;
    let cancel = farm.upload("beta", "cancel.3mf", "PLA").await;
    farm.clear("alpha").await;
    farm.clear("beta").await;
    farm.job_action(&stop, "alpha", "start").await;
    farm.job_action(&cancel, "beta", "start").await;
    cancel
}

#[tokio::test]
async fn stop_and_cancel_pass_a_held_slot_read_on_a_local_mock_server() {
    struct Gate {
        entered: tokio::sync::Notify,
        release: tokio::sync::Semaphore,
    }
    let gate = Arc::new(Gate {
        entered: tokio::sync::Notify::new(),
        release: tokio::sync::Semaphore::new(0),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = axum::Router::new()
        .route(
            "/slots",
            axum::routing::get(
                |axum::extract::State(gate): axum::extract::State<Arc<Gate>>| async move {
                    gate.entered.notify_one();
                    gate.release.acquire().await.unwrap().forget();
                    axum::Json(loaded())
                },
            ),
        )
        .with_state(gate.clone());
    let worker = tokio::spawn(async move {
        axum::serve(listener, server).await.unwrap();
    });
    let dir = tempfile::tempdir().unwrap();
    let farm = Farm::configured(dir.path(), CONFIG);
    let cancel = running_controls(&farm).await;
    farm.probe
        .slots
        .lock()
        .unwrap()
        .insert("gamma".into(), loaded());
    let waiting = farm
        .send(
            Request::post("/api/v1/jobs?printer=gamma&filament_profile=PLA&slot_map=1%3D3")
                .header("content-type", "model/3mf")
                .body(Body::from(bytes()))
                .unwrap(),
            201,
        )
        .await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    farm.clear("gamma").await;
    *farm.probe.slot_url.lock().unwrap() =
        Some(("gamma".into(), format!("http://{address}/slots")));
    let read = farm.safety.start(&waiting);
    tokio::pin!(read);
    tokio::select! { _ = &mut read => panic!("Start did not reach the held slot read"), _ = gate.entered.notified() => {} }
    controls(&farm, &cancel).await;
    gate.release.add_permits(1);
    read.await.unwrap();
    assert_eq!(farm.probe.starts.load(Ordering::SeqCst), 3);
    worker.abort();
}

#[tokio::test]
async fn stop_and_cancel_pass_a_project_progress_read() {
    let dir = tempfile::tempdir().unwrap();
    let farm = Farm::configured(&dir.path().join("data"), &project_config(dir.path()));
    let cancel = running_controls(&farm).await;
    let id = project(&farm, dir.path(), 1, "gamma").await;
    let entry = queue_part(&farm, &id).await;
    farm.clear("gamma").await;
    farm.dispatch(&entry, "gamma").await;
    *farm.probe.held_job.lock().unwrap() = Some(entry["job"].as_str().unwrap().into());
    let path = format!("/api/v1/projects/{id}");
    let read = farm.get(&path);
    tokio::pin!(read);
    tokio::select! { _ = &mut read => panic!("Project did not reach the held progress read"), _ = farm.probe.entered.notified() => {} }
    controls(&farm, &cancel).await;
    *farm.probe.held_job.lock().unwrap() = None;
    farm.probe.release.add_permits(1);
    assert_eq!(read.await["parts"][0]["printing"], 1);
    assert_eq!(farm.probe.starts.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn lost_reply_never_becomes_not_sent_after_slots_or_file_change() {
    let dir = tempfile::tempdir().unwrap();
    let farm = Farm::configured(dir.path(), CONFIG);
    set_slots(&farm, loaded());
    let job = mapped(&farm).await;
    farm.clear("alpha").await;
    let c = farm
        .post(
            "/api/v1/confirmations",
            json!({"action":"start","printer":"alpha","job":job}),
            201,
        )
        .await;
    farm.probe.no_reply.store(true, Ordering::SeqCst);
    let (_, error) = raw_post(
        &farm,
        &format!("/api/v1/jobs/{job}/start"),
        json!({"confirmation":c["id"]}),
    )
    .await;
    assert!(error["sent"].is_null(), "{error}");
    let (status, repeated) = raw_post(
        &farm,
        &format!("/api/v1/jobs/{job}/start"),
        json!({"confirmation":c["id"]}),
    )
    .await;
    assert_eq!(status, 409);
    assert!(repeated["sent"].is_null(), "{repeated}");
    set_slots(&farm, vec![]);
    let mut changed = bytes();
    changed.push(0);
    std::fs::write(dir.path().join(&job).join("input.3mf"), changed).unwrap();
    farm.clear("alpha").await;
    let (status, error) = raw_post(
        &farm,
        "/api/v1/confirmations",
        json!({"action":"start","printer":"alpha","job":job}),
    )
    .await;
    assert_eq!(status, 409);
    assert!(error["sent"].is_null(), "{error}");
    assert_eq!(farm.probe.starts.load(Ordering::SeqCst), 1);
    farm.safety.shutdown().await.unwrap();
    let restarted = Farm::configured(dir.path(), CONFIG);
    restarted.clear("alpha").await;
    let (status, error) = raw_post(
        &restarted,
        "/api/v1/confirmations",
        json!({"action":"start","printer":"alpha","job":job}),
    )
    .await;
    assert_eq!(status, 409);
    assert!(error["sent"].is_null(), "{error}");
    assert_eq!(restarted.probe.starts.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn whole_plate_copies_recheck_slots_without_losing_the_part_count() {
    use dutchman_print::plates::{self, Bed, Settings};
    let dir = tempfile::tempdir().unwrap();
    let farm = Farm::configured(dir.path(), CONFIG);
    set_slots(&farm, loaded());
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
    let job = farm
        .send(
            Request::post("/api/v1/jobs?printer=alpha&filament_profile=PLA&slot_map=1%3D3")
                .header("content-type", "model/3mf")
                .body(Body::from(std::fs::read(plate).unwrap()))
                .unwrap(),
            201,
        )
        .await;
    assert_eq!(job["estimate"]["parts"], 4);
    let id = job["id"].as_str().unwrap();
    let entries = farm.add(id, "alpha", 8).await;
    assert_eq!(entries.len(), 2);
    farm.clear("alpha").await;
    farm.dispatch(&entries[0], "alpha").await;
    done(&farm, id, EPOCH + 120).await;
    farm.clear("alpha").await;
    let mut changed = loaded();
    changed[0].empty = Some(true);
    set_slots(&farm, changed);
    let c = confirmation(&farm, &entries[1], "alpha").await;
    refused(&farm, &entries[1], &c).await;
    let copy = farm
        .get(&format!(
            "/api/v1/jobs/{}",
            entries[1]["job"].as_str().unwrap()
        ))
        .await;
    assert_eq!(copy["estimate"]["parts"], 4);
    assert_eq!(farm.probe.starts.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn project_old_preparation_cannot_start_after_dispatch_to_another_printer() {
    let dir = tempfile::tempdir().unwrap();
    let farm = Farm::configured(&dir.path().join("data"), &project_config(dir.path()));
    let id = project(&farm, dir.path(), 1, "any").await;
    let entry = queue_part(&farm, &id).await;
    farm.clear("beta").await;
    let started = farm.dispatch(&entry, "beta").await;
    done(&farm, started["id"].as_str().unwrap(), EPOCH + 120).await;
    assert_eq!(part(&farm, &id).await["printed"], 1);
    let original = entry["job"].as_str().unwrap();
    let printer = farm.get(&format!("/api/v1/jobs/{original}")).await["printer"]
        .as_str()
        .unwrap()
        .to_owned();
    farm.clear(&printer).await;
    let c = farm
        .post(
            "/api/v1/confirmations",
            json!({"action":"start","printer":printer,"job":original}),
            201,
        )
        .await;
    let error = farm
        .post(
            &format!("/api/v1/jobs/{original}/start"),
            json!({"confirmation":c["id"]}),
            409,
        )
        .await;
    assert_eq!(error["sent"], false);
    assert_eq!(farm.probe.starts.load(Ordering::SeqCst), 1);
    assert_eq!(part(&farm, &id).await["printed"], 1);
}
