//! Local cost commands use generated files and the test slicer only.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
use std::{path::Path, process::Command};

fn config(root: &Path) -> std::path::PathBuf {
    let slicer = env!("CARGO_BIN_EXE_dutchman-fake-slicer");
    let text = format!(
        "[backend]\nkind='simulated'\n[slicer]\nkind='prusaslicer'\npath={}\n[cost]\ncurrency='USD'\nfilament_per_kg=20\n[[printers]]\nid='p'\nname='P'\nmodel='P'\n",
        toml::Value::String(slicer.into())
    );
    let path = root.join("config.toml");
    std::fs::write(&path, text).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    path
}
#[test]
fn cost_local_quote_json_text_and_limits() {
    use std::io::Write as _;
    let root = tempfile::tempdir().unwrap();
    let cfg = config(root.path());
    let input = root.path().join("part.3mf");
    let mut zip = zip::ZipWriter::new(std::fs::File::create(&input).unwrap());
    zip.start_file("3D/3dmodel.model", zip::write::SimpleFileOptions::default())
        .unwrap();
    zip.write_all(b"<model/>").unwrap();
    zip.finish().unwrap();
    let run = |json: bool, copies: &str| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_dutchman-print"));
        command
            .args(["--config"])
            .arg(&cfg)
            .arg("--data-dir")
            .arg(root.path().join("data"))
            .args(["cost", "quote"])
            .arg(&input)
            .args(["--printer", "p", "--copies", copies, "--margin", "12.5"])
            .env("DUTCHMAN_FAKE_SLICER_ANY_ARGS", "1")
            .env_remove("DUTCHMAN_PRINT_PASSWORD");
        if json {
            command.arg("--json");
        }
        command.output().unwrap()
    };
    let output = run(true, "3");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let quote: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(quote["unit_cost"]["filament"], 30_000);
    assert_eq!(quote["cost"]["total"], 90_000);
    assert_eq!(quote["margin_amount"], 11_250);
    assert_eq!(quote["total"], 101_250);
    let output = run(false, "3");
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("USD 0.101250"));
    assert!(text.contains("Nothing was sent"));
    assert!(!run(true, "0").status.success());
    assert!(!root.path().join("data/history.jsonl").exists());
    // The source remains present after temporary quote storage is cleaned up.
    assert!(input.exists());
}
#[test]
fn cost_config_check_names_the_typo_and_line() {
    let root = tempfile::tempdir().unwrap();
    let cfg = config(root.path());
    let text = std::fs::read_to_string(&cfg).unwrap();
    let text = text.replace("filament_per_kg", "filamnet_per_kg");
    std::fs::write(&cfg, &text).unwrap();
    let line = text
        .lines()
        .position(|l| l.starts_with("filamnet_per_kg"))
        .unwrap()
        + 1;
    let output = Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
        .arg("--config")
        .arg(&cfg)
        .args(["config-check", "--json"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let message = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(message.contains("filamnet_per_kg"));
    assert!(message.contains(&format!("line {line}")));
}
