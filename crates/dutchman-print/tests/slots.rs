//! Synthetic files and the simulated backend only; no printer connections.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
use axum::{body::Body, http::Request};
use dutchman_print::{
    backend::Backend,
    simulated::{Simulated, SystemClock},
};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::{
    io::{Cursor, Write},
    path::Path,
    process::Command,
    sync::Arc,
};
use tower::ServiceExt;

const CONFIG: &str =
    "[backend]\nkind='simulated'\n[[printers]]\nid='demo'\nname='Demo'\nmodel='Example'\n";
fn model() -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    zip.start_file("3D/demo.model", zip::write::SimpleFileOptions::default())
        .unwrap();
    zip.write_all(b"<model/>").unwrap();
    zip.start_file(
        "Metadata/project_settings.config",
        zip::write::SimpleFileOptions::default(),
    )
    .unwrap();
    zip.write_all(br##"{"filament_type":["PLA","PETG"],"filament_colour":["#FF0000","#000000"]}"##)
        .unwrap();
    zip.finish().unwrap().into_inner()
}
fn config(root: &Path) -> std::path::PathBuf {
    let path = root.join("config.toml");
    std::fs::write(&path, CONFIG).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    path
}
#[test]
fn command_line_lists_unknown_slots_and_saves_explicit_job_mapping() {
    let root = tempfile::tempdir().unwrap();
    let config = config(root.path());
    let file = root.path().join("part.3mf");
    std::fs::write(&file, model()).unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
            .arg("--config")
            .arg(&config)
            .arg("--data-dir")
            .arg(root.path().join("data"))
            .args(args)
            .env_remove("DUTCHMAN_PRINT_PASSWORD")
            .output()
            .unwrap()
    };
    for (args, shown) in [
        (&["printers"][..], false),
        (&["printers", "--slots"][..], true),
    ] {
        let output = run(args);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let text = String::from_utf8_lossy(&output.stdout);
        assert_eq!(text.contains("Filament slots: not reported."), shown);
    }
    let output = run(&[
        "print",
        file.to_str().unwrap(),
        "--printer",
        "demo",
        "--slot-map",
        "1=3,2=0",
        "--json",
    ]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let job: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(job["state"], "ready");
    assert!(job["estimate"]["note"]
        .as_str()
        .unwrap()
        .contains("Selected --slot-map 1=3,2=0"));
    let output = run(&["status", job["id"].as_str().unwrap(), "--json"]);
    let again: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(again["estimate"]["note"], job["estimate"]["note"]);
    let output = run(&[
        "print",
        file.to_str().unwrap(),
        "--printer",
        "demo",
        "--slot-map",
        "1=99",
        "--json",
    ]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("filament=slot"));
}

#[tokio::test]
async fn api_upload_forms_share_slot_map_validation_and_report_fields() {
    let root = tempfile::tempdir().unwrap();
    let backend = Arc::new(
        Simulated::new(
            toml::from_str(CONFIG).unwrap(),
            Arc::new(SystemClock::default()),
        )
        .unwrap(),
    );
    assert_eq!(
        serde_json::to_value(backend.printers().await.unwrap()).unwrap()[0]["slots"],
        json!([])
    );
    let mut settings = dutchman_print::ServerConfig::default();
    settings.storage.data_dir = root.path().into();
    settings.storage.min_free = 0;
    let app = dutchman_print::router(backend, settings);
    for multipart in [false, true] {
        for mapping in ["1=3,2=0", "1=16"] {
            let request = if multipart {
                let mut bytes = b"--b\r\nContent-Disposition: form-data; name=\"file\"; filename=\"part.3mf\"\r\n\r\n".to_vec();
                bytes.extend(model());
                bytes.extend(format!("\r\n--b\r\nContent-Disposition: form-data; name=\"printer\"\r\n\r\ndemo\r\n--b\r\nContent-Disposition: form-data; name=\"slot_map\"\r\n\r\n{mapping}\r\n--b--\r\n").bytes());
                Request::post("/api/v1/jobs")
                    .header("content-type", "multipart/form-data; boundary=b")
                    .body(Body::from(bytes))
                    .unwrap()
            } else {
                Request::post(format!("/api/v1/jobs?printer=demo&slot_map={mapping}"))
                    .header("content-type", "model/3mf")
                    .body(Body::from(model()))
                    .unwrap()
            };
            let response = app.clone().oneshot(request).await.unwrap();
            assert_eq!(
                response.status().as_u16(),
                if mapping == "1=16" { 400 } else { 201 }
            );
            let bytes = response.into_body().collect().await.unwrap().to_bytes();
            let value: Value = serde_json::from_slice(&bytes).unwrap();
            if mapping == "1=3,2=0" {
                assert_eq!(value["state"], "ready");
                assert!(value["estimate"]["note"]
                    .as_str()
                    .unwrap()
                    .contains("Selected --slot-map 1=3,2=0"));
            }
        }
    }
}
