//! Combined farm boundaries. All files are made here and all printers are simulated.
#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]
#[allow(dead_code)]
#[path = "helpers/plan_farm.rs"]
pub(crate) mod plan_farm;
use axum::{body::Body, http::Request, middleware, Router};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use dutchman_print::{access, backend::Backend as _, backup};
use plan_farm::{Farm, EPOCH};
use serde_json::{json, Value};
use std::{
    collections::BTreeSet,
    io::{Cursor, Write as _},
    path::Path,
    sync::atomic::Ordering,
    time::Duration,
};
use tower::ServiceExt as _;

const CONFIG: &str = "[backend]\nkind='simulated'\n[history]\nkeep_files_gb=1\n[[printers]]\nid='alpha'\nname='Alpha'\nmodel='Example'\nfilament_profile='PLA'\n[[printers]]\nid='beta'\nname='Beta'\nmodel='Example'\nfilament_profile='PLA'\n[[printers]]\nid='gamma'\nname='Gamma'\nmodel='Example'\nfilament_profile='PLA'\n";
fn private(path: &Path, bytes: impl AsRef<[u8]>) {
    std::fs::write(path, bytes).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
}
pub(crate) fn roles(dir: &Path, extra: &str) -> Farm {
    std::fs::create_dir_all(dir).unwrap();
    private(&dir.join("password"), b"test-password");
    let mut config = format!("{CONFIG}{extra}\n[server]\nview_may_stop=true\n");
    for (name, role) in [
        ("operator", "operate"),
        ("helper", "queue"),
        ("wall", "view"),
    ] {
        config.push_str(&format!(
            "[[access]]\nname='{name}'\nrole='{role}'\npassword_file='password'\n"
        ));
    }
    let mut farm = Farm::configured(dir, &config);
    // Farm's normal helpers act as operator. Explicit credentials exercise the other roles.
    farm.app = farm.app.layer(middleware::from_fn(
        |mut request: Request<Body>, next: middleware::Next| async move {
            request.headers_mut().entry("authorization").or_insert(
                format!("Basic {}", STANDARD.encode("operator:test-password"))
                    .parse()
                    .unwrap(),
            );
            next.run(request).await
        },
    ));
    farm
}
async fn as_role(app: Router, role: &str, method: &str, path: &str, body: Value) -> (u16, Value) {
    let response = app
        .oneshot(
            Request::builder()
                .method(method)
                .uri(path)
                .header(
                    "authorization",
                    format!("Basic {}", STANDARD.encode(format!("{role}:test-password"))),
                )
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
fn routes() -> BTreeSet<(String, String)> {
    let source = include_str!("../src/server.rs")
        .split("async fn guard(")
        .next()
        .unwrap();
    let mut routes = BTreeSet::new();
    for declaration in source.split(".route(").skip(1) {
        let mut fields = declaration.split('"');
        fields.next();
        let path = fields.next().unwrap();
        for token in fields
            .next()
            .unwrap()
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        {
            if matches!(
                token,
                "get" | "post" | "delete" | "put" | "patch" | "head" | "options" | "trace"
            ) {
                routes.insert((token.to_ascii_uppercase(), path.to_owned()));
            }
        }
    }
    routes
}
#[test]
fn every_real_route_has_a_role_rule_and_api_description_in_both_directions() {
    let actual = routes();
    let policy = access::ROUTES
        .iter()
        .map(|(method, path, _)| (method.to_string(), path.to_string()))
        .collect::<BTreeSet<_>>();
    assert_eq!(actual, policy);
    assert_eq!(policy.len(), access::ROUTES.len());
    let spec: Value = serde_json::from_str(include_str!("../../../docs/openapi.json")).unwrap();
    let described = spec["paths"]
        .as_object()
        .unwrap()
        .iter()
        .flat_map(|(path, item)| {
            item.as_object()
                .unwrap()
                .keys()
                .filter(|key| {
                    matches!(
                        key.as_str(),
                        "get" | "post" | "delete" | "put" | "patch" | "head" | "options" | "trace"
                    )
                })
                .map(|method| (method.to_ascii_uppercase(), path.clone()))
                .collect::<Vec<_>>()
        })
        .collect::<BTreeSet<_>>();
    let mut expected = actual.clone();
    expected.extend(
        actual
            .iter()
            .filter(|(m, _)| m == "GET")
            .map(|(_, p)| ("HEAD".into(), p.clone())),
    );
    assert_eq!(expected, described);
}
#[tokio::test]
async fn roles_refuse_unknown_routes_and_cannot_start_through_any_preparation_path() {
    let root = tempfile::tempdir().unwrap();
    let farm = roles(root.path(), "");
    let job = farm.upload("alpha", "part.3mf", "PLA").await;
    let entry = farm.add(&job, "alpha", 1).await.remove(0);
    farm.clear("alpha").await;
    for role in ["wall", "helper", "operator"] {
        assert_eq!(
            as_role(
                farm.app.clone(),
                role,
                "GET",
                "/api/v1/no-policy",
                Value::Null
            )
            .await
            .0,
            404
        );
    }
    let direct = farm
        .post(
            "/api/v1/confirmations",
            json!({"action":"start","printer":"alpha","job":job}),
            201,
        )
        .await;
    let queued = farm
        .post(
            &format!(
                "/api/v1/queue/{}/confirmations",
                entry["id"].as_str().unwrap()
            ),
            json!({"printer":"alpha"}),
            201,
        )
        .await;
    for role in ["wall", "helper"] {
        for (path, confirmation) in [
            (format!("/api/v1/jobs/{job}/start"), &direct),
            (
                format!("/api/v1/queue/{}/dispatch", entry["id"].as_str().unwrap()),
                &queued,
            ),
        ] {
            assert_eq!(
                as_role(
                    farm.app.clone(),
                    role,
                    "POST",
                    &path,
                    json!({"confirmation":confirmation["id"]})
                )
                .await
                .0,
                403
            );
        }
        assert_eq!(
            as_role(
                farm.app.clone(),
                role,
                "POST",
                "/api/v1/confirmations",
                json!({"action":"start","printer":"alpha","job":job})
            )
            .await
            .0,
            403
        );
    }
    for path in [
        "/api/v1/projects",
        "/api/v1/projects/check",
        "/api/v1/jobs",
        "/api/v1/queue",
    ] {
        assert_eq!(
            as_role(farm.app.clone(), "wall", "POST", path, json!({}))
                .await
                .0,
            403
        );
    }
    assert_eq!(
        as_role(
            farm.app.clone(),
            "wall",
            "POST",
            &format!("/api/v1/history/{job}/again"),
            json!({})
        )
        .await
        .0,
        403
    );
    assert_eq!(farm.probe.starts.load(Ordering::SeqCst), 0);
    assert_eq!(farm.get("/api/v1/queue").await.as_array().unwrap().len(), 1);
}
#[tokio::test]
async fn cached_roles_and_controls_survive_damaged_files_and_a_held_start() {
    let root = tempfile::tempdir().unwrap();
    let farm = roles(root.path(), "");
    let stop = farm.upload("alpha", "stop.3mf", "PLA").await;
    let cancel = farm.upload("beta", "cancel.3mf", "PLA").await;
    let slow = farm.upload("gamma", "slow.3mf", "PLA").await;
    for printer in ["alpha", "beta", "gamma"] {
        farm.clear(printer).await;
    }
    farm.job_action(&stop, "alpha", "start").await;
    farm.job_action(&cancel, "beta", "start").await;
    farm.probe.hold_start.store(true, Ordering::SeqCst);
    let held = farm.safety.start(&slow);
    tokio::pin!(held);
    tokio::select! { _ = &mut held => panic!("Start did not reach the held backend"), _ = farm.probe.entered.notified() => {} }
    for file in [
        "password",
        "results.jsonl",
        "result-context.jsonl",
        "inbox-broken.json",
    ] {
        private(&root.path().join(file), b"{damaged");
    }
    tokio::time::timeout(Duration::from_secs(1), async {
        for (action, printer, job, path) in [
            (
                "stop",
                "alpha",
                None,
                "/api/v1/printers/alpha/stop".to_owned(),
            ),
            (
                "cancel",
                "beta",
                Some(cancel.as_str()),
                format!("/api/v1/jobs/{cancel}/cancel"),
            ),
        ] {
            let (status, c) = as_role(
                farm.app.clone(),
                "wall",
                "POST",
                "/api/v1/confirmations",
                json!({"action":action,"printer":printer,"job":job}),
            )
            .await;
            assert_eq!(status, 201, "{c}");
            assert_eq!(
                as_role(
                    farm.app.clone(),
                    "wall",
                    "POST",
                    &path,
                    json!({"confirmation":c["id"]})
                )
                .await
                .0,
                200
            );
        }
    })
    .await
    .unwrap();
    assert_eq!(farm.probe.stops.load(Ordering::SeqCst), 1);
    assert_eq!(farm.probe.cancels.load(Ordering::SeqCst), 1);
    farm.probe.release.add_permits(1);
    held.await.unwrap();
    assert_eq!(farm.probe.starts.load(Ordering::SeqCst), 3);
}
fn model() -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, text) in [
        ("3D/demo.model", "<model/>"),
        ("[Content_Types].xml", "<Types/>"),
        (
            "Metadata/project_settings.config",
            r#"{"filament_type":["PLA"]}"#,
        ),
    ] {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}
#[tokio::test]
async fn inbox_uses_upload_preparation_and_waits_for_bed_and_start_review() {
    let root = tempfile::tempdir().unwrap();
    let exports = root.path().join("exports");
    std::fs::create_dir(&exports).unwrap();
    let data = root.path().join("data");
    let extra = format!(
        "\n[[folders]]\npath={}\nprinter='alpha'\nfilament_profile='PLA'\ndone='keep'\n",
        toml::Value::String(exports.to_string_lossy().into_owned())
    );
    let farm = roles(&data, &extra);
    private(&exports.join("part.3mf"), model());
    let entries = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let queue = farm.get("/api/v1/queue").await;
            if !queue.as_array().unwrap().is_empty() {
                break queue;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(farm.probe.starts.load(Ordering::SeqCst), 0);
    let job = entries[0]["job"].as_str().unwrap();
    let uploaded = farm
        .send(
            Request::post("/api/v1/jobs?printer=alpha&filament_profile=PLA")
                .header("content-type", "model/3mf")
                .body(Body::from(model()))
                .unwrap(),
            201,
        )
        .await;
    let inbox = farm.get(&format!("/api/v1/jobs/{job}")).await;
    assert_eq!(inbox["estimate"]["note"], uploaded["estimate"]["note"]);
    assert_eq!(
        inbox["estimate"]["filaments"],
        uploaded["estimate"]["filaments"]
    );
    assert_eq!(
        as_role(
            farm.app.clone(),
            "operator",
            "POST",
            "/api/v1/confirmations",
            json!({"action":"start","printer":"alpha","job":job})
        )
        .await
        .0,
        409
    );
    farm.clear("alpha").await;
    farm.dispatch(&entries[0], "alpha").await;
    assert_eq!(farm.probe.starts.load(Ordering::SeqCst), 1);
}
#[tokio::test]
async fn backup_keeps_all_feature_files_and_attempts_without_starting_after_restore() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let farm = Farm::configured(&data, CONFIG);
    let job = farm.upload("alpha", "uncertain.3mf", "PLA").await;
    let entry = farm.add(&job, "alpha", 1).await.remove(0);
    farm.clear("alpha").await;
    farm.probe.no_reply.store(true, Ordering::SeqCst);
    // Dispatch reserves the entry before a lost reply, so it must not dispatch again after restore.
    let path = format!("/api/v1/queue/{}", entry["id"].as_str().unwrap());
    let c = farm
        .post(
            &format!("{path}/confirmations"),
            json!({"printer":"alpha"}),
            201,
        )
        .await;
    let response = farm
        .app
        .clone()
        .oneshot(
            Request::post(format!("{path}/dispatch"))
                .header("content-type", "application/json")
                .header(
                    "Plugin-Confirmation",
                    dutchman_print::new_job_id().unwrap().repeat(2),
                )
                .body(Body::from(json!({"confirmation":c["id"]}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(!response.status().is_success());
    farm.safety.shutdown().await.unwrap();
    farm.store.flush().await;
    let safety_file = data.join("safety.json");
    let mut state: Value = serde_json::from_slice(&std::fs::read(&safety_file).unwrap()).unwrap();
    let slots = json!({"map":{"1":3},"observation":[]});
    state["reviews"][&job]["slots"] = slots.clone();
    state["reviews"][&job]["project"] = json!({"data":data,"original":job,"folder":root.path().join("models"),"file":"part.3mf","hash":"a".repeat(64)});
    private(&safety_file, serde_json::to_vec(&state).unwrap());
    let names = [
        "care.json",
        "statistics.json",
        "statistics-recovery.json",
        "spools.json",
        "messages-test.json",
        "mqtt-discovery.json",
        "cost-test.json",
        "projects/test.json",
        "projects/links/test.json",
        "results.jsonl",
        "result-context.jsonl",
        "inbox-test.json",
    ];
    for name in names {
        let file = data.join(name);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        private(&file, b"private feature data");
    }
    let config = root.path().join("config.toml");
    private(
        &config,
        format!(
            "{CONFIG}\n[[access]]\nname='helper'\nrole='queue'\npassword_hash='private-hash'\n"
        ),
    );
    let archive = root.path().join("farm.print-backup");
    let report = backup::create(&data, &archive, Some(&config)).unwrap();
    for name in names {
        assert!(report.index.files.iter().any(|f| f.name == name), "{name}");
    }
    let restored = root.path().join("restored");
    backup::restore(&archive, &restored).unwrap();
    let state: Value =
        serde_json::from_slice(&std::fs::read(restored.join("safety.json")).unwrap()).unwrap();
    assert_eq!(state["reviews"][&job]["slots"], slots);
    assert_eq!(
        state["reviews"][&job]["project"]["data"],
        restored.to_string_lossy().as_ref()
    );
    assert_eq!(state["reviews"][&job]["attempted"], true);
    for name in names {
        assert_eq!(
            std::fs::read(data.join(name)).unwrap(),
            std::fs::read(restored.join(name)).unwrap(),
            "{name}"
        );
    }
    assert!(
        !std::fs::read_to_string(restored.join("backup-config.toml"))
            .unwrap()
            .contains("private-hash")
    );
    let restarted = Farm::configured(&restored, CONFIG);
    restarted.set_time(EPOCH as i64);
    assert_eq!(restarted.get("/api/v1/queue").await[0]["attempted"], true);
    assert_eq!(restarted.probe.starts.load(Ordering::SeqCst), 0);
    restarted.clear("alpha").await;
    let reply = restarted
        .app
        .clone()
        .oneshot(
            Request::post(format!("{path}/dispatch"))
                .header("content-type", "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(!reply.status().is_success());
    let error: Value = serde_json::from_slice(
        &axum::body::to_bytes(reply.into_body(), 65536)
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(error["sent"].is_null(), "{error}");
    assert_eq!(restarted.probe.starts.load(Ordering::SeqCst), 0);
}

// Expanded inside Safety only: the integration test cannot access its private lock.
// Both contexts compile this file, keeping the regression and its farm helper together.
#[allow(unused_macros)]
macro_rules! state_lock_test {
    () => {
        #[tokio::test]
        async fn stack_all_state_lock_never_delays_job_waiting_jobs_stop_or_cancel() {
            for snapshot in [false, true] {
                let root = tempfile::tempdir().unwrap();
                let farm = crate::stack_all::roles(root.path(), "");
                let stop = farm.upload("alpha", "stop.3mf", "PLA").await;
                let cancel = farm.upload("beta", "cancel.3mf", "PLA").await;
                let waiting = farm.upload("gamma", "waiting.3mf", "PLA").await;
                farm.clear("alpha").await;
                farm.clear("beta").await;
                farm.job_action(&stop, "alpha", "start").await;
                farm.job_action(&cancel, "beta", "start").await;
                // A save holds this guard. No snapshot models other state work before a save.
                let held = farm.safety.state.lock().await;
                if snapshot {
                    *farm.safety.checkpoint_reviews.lock().unwrap() = Some(held.reviews.clone());
                }
                tokio::time::timeout(std::time::Duration::from_secs(1), async {
                    assert!(farm.safety.waiting_jobs(&[waiting.as_str()]).await.unwrap().contains_key(&waiting));
                    farm.safety.job(&cancel).await.unwrap();
                }).await.unwrap();
                let controls = async { tokio::join!(farm.printer_action("alpha", "stop"), farm.job_action(&cancel, "beta", "cancel")); };
                tokio::pin!(controls);
                let sent = async {
                    while farm.probe.stops.load(std::sync::atomic::Ordering::SeqCst) != 1 || farm.probe.cancels.load(std::sync::atomic::Ordering::SeqCst) != 1 { tokio::task::yield_now().await; }
                };
                let completed = tokio::select! {
                    _ = &mut controls => true,
                    result = tokio::time::timeout(std::time::Duration::from_secs(1), sent) => { result.unwrap(); false }
                };
                assert_eq!(farm.probe.stops.load(std::sync::atomic::Ordering::SeqCst), 1);
                assert_eq!(farm.probe.cancels.load(std::sync::atomic::Ordering::SeqCst), 1);
                assert_eq!(farm.probe.starts.load(std::sync::atomic::Ordering::SeqCst), 2);
                drop(held);
                if !completed { controls.await; }
            }
        }
    };
}
#[allow(unused_imports)]
pub(crate) use state_lock_test;

#[tokio::test]
async fn lasting_results_repeat_and_role_refusals_keep_history_and_prior_attempts() {
    let root = tempfile::tempdir().unwrap();
    let farm = roles(root.path(), "");
    let job = farm.upload("alpha", "finished.3mf", "PLA").await;
    farm.clear("alpha").await;
    farm.job_action(&job, "alpha", "start").await;
    farm.set_time((EPOCH + 3600) as i64);
    assert_eq!(
        farm.get(&format!("/api/v1/jobs/{job}")).await["state"],
        "done"
    );
    farm.safety.flush_history().await;
    farm.store.flush().await;
    farm.post(
        &format!("/api/v1/results/{job}"),
        json!({"verdict":"bad","reason":"warped"}),
        201,
    )
    .await;
    let history = farm.get("/api/v1/history").await;
    let row = history
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["job_id"] == job)
        .unwrap();
    assert_eq!(row["result"]["verdict"], "bad");
    assert_eq!(row["can_repeat"], true);
    assert!(row["who"]
        .as_array()
        .unwrap()
        .iter()
        .any(|a| a["name"] == "operator"));
    let (status, copies) = as_role(
        farm.app.clone(),
        "helper",
        "POST",
        &format!("/api/v1/history/{job}/again"),
        json!({"queue":true}),
    )
    .await;
    assert_eq!(status, 201, "{copies}");
    let entry = copies[0]["id"].as_str().unwrap();
    assert_eq!(
        as_role(
            farm.app.clone(),
            "helper",
            "POST",
            &format!("/api/v1/queue/{entry}/dispatch"),
            json!({})
        )
        .await
        .0,
        403
    );
    let (status, refusal) = as_role(
        farm.app.clone(),
        "helper",
        "POST",
        &format!("/api/v1/jobs/{job}/start"),
        json!({}),
    )
    .await;
    assert_eq!(status, 403);
    assert!(refusal["sent"].is_null(), "{refusal}");
    assert_eq!(farm.probe.starts.load(Ordering::SeqCst), 1);
}
