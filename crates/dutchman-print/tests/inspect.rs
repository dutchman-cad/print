//! Inspection uses only the supplied file and private configuration, without a backend.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
use std::{path::Path, process::Command};

#[test]
fn inspect_for_uses_config_without_opening_a_printer_connection() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.lane");
    std::fs::create_dir_all(&root).unwrap();
    let dir = tempfile::tempdir_in(root).unwrap();
    let config = dir.path().join("config.toml");
    let text = "[backend]\nkind = 'printers'\n[[printers]]\nid='bench'\nname='Bench'\nmodel='Example'\nkind='prusalink'\nurl='http://127.0.0.1:1'\napi_key='private-test-key'\nslicer='none'\nbuild_volume=[100,100,100]\n[printers.file_setup]\nnozzle_diameter=0.4\nfilament_types=['PLA']\nfirmware_flavor='marlin'\n";
    std::fs::write(&config, text).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let file = dir.path().join("part.gcode");
    std::fs::write(&file, ";nozzle_diameter = 0.6\n;filament_type = PLA\n;gcode_flavor = marlin\nG28\nG90\nM83\nG1 X1 Y1 Z5\nG1 X9 E1\n").unwrap();
    let run = |json| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_dutchman-print"));
        command
            .arg("--config")
            .arg(&config)
            .arg("inspect")
            .arg(&file)
            .args(["--for", "bench"]);
        if json {
            command.arg("--json");
        }
        command.output().unwrap()
    };
    let text = run(false);
    assert!(
        text.status.success(),
        "{}",
        String::from_utf8_lossy(&text.stderr)
    );
    let text = String::from_utf8(text.stdout).unwrap();
    assert!(text.contains("nozzle diameter: doesn't fit (line 1)"));
    assert!(text.contains("not permission to print"));
    let json = run(true);
    assert!(
        json.status.success(),
        "{}",
        String::from_utf8_lossy(&json.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
    assert_eq!(report["compatibility"]["printer"], "bench");
    for check in report["compatibility"]["checks"].as_array().unwrap() {
        assert!(text.contains(check["point"].as_str().unwrap()));
        assert!(text.contains(check["detail"].as_str().unwrap()));
    }
    assert!(!text.contains("private-test-key") && !text.contains("127.0.0.1"));
}
