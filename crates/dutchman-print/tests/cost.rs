//! Pre-print cost checks use generated files and the test slicer only.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
use std::{path::Path, process::Command};

fn config(root: &Path) -> std::path::PathBuf {
    let slicer = env!("CARGO_BIN_EXE_dutchman-fake-slicer");
    let text = format!(
        "[backend]\nkind='simulated'\nslice=true\n[slicer]\nkind='prusaslicer'\npath={}\n[cost]\ncurrency='USD'\nfilament_per_kg=20\n[[printers]]\nid='p'\nname='P'\nmodel='P'\nprinter_profile='Machine'\nprint_profile='Draft'\nfilament_profile='PLA'\n",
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

#[test]
fn cost_check_reads_local_slicer_output_without_saving_costs() {
    use std::io::Write as _;
    let root = tempfile::tempdir().unwrap();
    let cfg = config(root.path());
    let input = root.path().join("part.3mf");
    let mut zip = zip::ZipWriter::new(std::fs::File::create(&input).unwrap());
    zip.start_file("3D/3dmodel.model", zip::write::SimpleFileOptions::default())
        .unwrap();
    zip.write_all(b"<model/>").unwrap();
    zip.finish().unwrap();
    let data = root.path().join("data");
    let output = Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
        .arg("--config")
        .arg(&cfg)
        .arg("--data-dir")
        .arg(&data)
        .args(["check", "p", "--prepare"])
        .arg(&input)
        .arg("--json")
        .env("DUTCHMAN_FAKE_SLICER_ANY_ARGS", "1")
        .env_remove("DUTCHMAN_PRINT_PASSWORD")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["estimate"]["filament_g"], 1.5);
    assert_eq!(report["cost"]["filament"], 30_000);
    assert_eq!(report["cost"]["total"], 30_000);
    assert!(report["estimate"].get("cost").is_none());
    assert!(report["estimate"].get("filaments").is_none());
    assert!(!data.join("history.jsonl").exists());
    assert!(std::fs::read_dir(&data).unwrap().all(|entry| {
        let entry = entry.unwrap();
        !entry.file_type().unwrap().is_dir()
            && !entry.file_name().to_string_lossy().starts_with("cost-")
    }));
    assert!(input.exists());
}

#[test]
fn cost_check_partial_estimate_and_no_prices_preserve_main_output() {
    use serde_json::{json, Value};
    let root = tempfile::tempdir().unwrap();
    let cfg = root.path().join("config.toml");
    let input = root.path().join("part.gcode");
    std::fs::write(&input, "; estimated printing time (normal mode) = 1m\n; filament used [mm] = 120\n; filament used [g] = 10\n; filament_type = PLA\n; filament_settings_id = Generic PLA\n; total layers count = 12\n; printer_model = P\n; nozzle_diameter = 0.4\nG1 X0\n").unwrap();
    let base = "[backend]\nkind='simulated'\n[[printers]]\nid='p'\nname='P'\nmodel='P'\n";
    let expected = json!({
        "seconds":60, "filament_mm":120.0, "filament_g":10.0, "layers":12,
        "note":"This file was sliced elsewhere. Print did not choose its settings and has not compared it with this printer's build volume or material. The file names the printer model \"P\", which matches this printer.",
        "sliced":true
    });
    for prices in [false, true] {
        let text = if prices {
            format!("{base}\n[cost]\ncurrency='USD'\nfilament_per_kg=20\n")
        } else {
            base.to_owned()
        };
        std::fs::write(&cfg, text).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&cfg, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let run = |args: &[&str]| {
            let output = Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
                .arg("--config")
                .arg(&cfg)
                .arg("--data-dir")
                .arg(root.path().join("data"))
                .args(args)
                .env_remove("DUTCHMAN_PRINT_PASSWORD")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            serde_json::from_slice::<Value>(&output.stdout).unwrap()
        };
        let report = run(&["check", "p", "--prepare", input.to_str().unwrap(), "--json"]);
        assert_eq!(report["estimate"], expected);
        if prices {
            let cost = &report["cost"];
            assert_eq!(cost["filament"], 200_000);
            assert_eq!(cost["total"], 200_000);
            assert!(cost["power"].is_null());
            assert!(cost["missing"]
                .as_array()
                .unwrap()
                .contains(&json!("power_per_kwh")));
            assert_eq!(cost["materials"][0]["milligrams"], 10_000);
        } else {
            let fields: std::collections::BTreeSet<_> = report
                .as_object()
                .unwrap()
                .keys()
                .map(String::as_str)
                .collect();
            assert_eq!(
                fields,
                std::collections::BTreeSet::from([
                    "printer",
                    "budget_ms",
                    "reads",
                    "stable_state",
                    "estimate_present",
                    "estimate",
                ])
            );
        }
        let job = run(&["print", input.to_str().unwrap(), "--printer", "p", "--json"]);
        assert_eq!(job["state"], "ready");
        assert_eq!(job["estimate"], expected);
        assert!(job.get("cost").is_none());
    }
}
