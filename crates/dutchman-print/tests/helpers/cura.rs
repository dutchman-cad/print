//! Cura setups for the mock printers: the fake CuraEngine, its files, and one shared flow.
use crate::slicer_fixture;
use dutchman_print::{
    backend::{Backend as _, JobState, Options},
    config::Config,
    printers::Printers,
    safety::Safety,
};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Cura output with the nozzle comment that a commissioned start G-code adds.
pub const GCODE: &str =
    ";FLAVOR:Marlin\n;TIME:123\n;Filament used: 0.45m\n; nozzle_diameter = 0.4\nT0\nG1 X0\n";

/// Replaces the fake's preset-based slicer with Cura files written to `dir`.
pub fn configure(mut config: Config, dir: &Path) -> Config {
    let slicer = config.slicer.as_mut().unwrap();
    slicer.kind = "cura".into();
    slicer.path = Some(env!("CARGO_BIN_EXE_dutchman-fake-slicer").into());
    slicer.definition = Some(dir.join("printer.def.json"));
    slicer.settings = vec![dir.join("material.json"), dir.join("quality.json")];
    for path in slicer.definition.iter().chain(&slicer.settings) {
        std::fs::write(path, "{}").unwrap();
    }
    for printer in &mut config.printers {
        printer.printer_profile = None;
        printer.print_profile = None;
        printer.filament_profile = None;
    }
    config
}

/// A job folder whose fake engine accepts only the exact Cura arguments.
fn input(config: &Config, dir: &Path, gcode: &str) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join("output.gcode"), gcode).unwrap();
    let slicer = config.slicer.as_ref().unwrap();
    slicer_fixture::input(dir, |input| {
        let mut args = vec!["slice".into()];
        for path in slicer.definition.iter().chain(&slicer.settings) {
            args.extend(["-j".into(), path.display().to_string()]);
        }
        args.extend([
            "-o".into(),
            input
                .parent()
                .unwrap()
                .join("sliced.gcode")
                .display()
                .to_string(),
            "-l".into(),
            input.display().to_string(),
        ]);
        args
    })
}

/// Everything up to Start: names refused, output without a nozzle refused, and prepared jobs
/// refused after any file changes. Returns the backend with job "one" ready to start.
pub async fn ready(config: Config, dir: &Path) -> Arc<Safety> {
    let config = configure(config, dir);
    for field in 0..3 {
        let mut named = config.clone();
        let printer = &mut named.printers[0];
        *[
            &mut printer.printer_profile,
            &mut printer.print_profile,
            &mut printer.filament_profile,
        ][field] = Some("Preset".into());
        let error = Printers::new(named).err().unwrap();
        assert!(
            error.contains("use slicer.definition and slicer.settings"),
            "{error}"
        );
    }
    let b = Arc::new(Safety::new(Arc::new(
        Printers::new(config.clone()).unwrap(),
    )));
    let named = Options {
        print_profile: Some("Preset".into()),
        ..Default::default()
    };
    let path = input(&config, &dir.join("named"), GCODE);
    let error = b.prepare("named", &path, "test", named).await.unwrap_err();
    assert!(error.to_string().contains("slicer.definition"), "{error}");
    let bare = GCODE.replace("; nozzle_diameter = 0.4\n", "");
    let path = input(&config, &dir.join("bare"), &bare);
    let error = b
        .prepare("bare", &path, "test", Options::default())
        .await
        .unwrap_err();
    assert!(error.to_string().contains("machine_start_gcode"), "{error}");
    let wrong = GCODE.replace("0.4\n", "0.8\n");
    let path = input(&config, &dir.join("wrong"), &wrong);
    let error = b
        .prepare("wrong", &path, "test", Options::default())
        .await
        .unwrap_err();
    assert!(error.to_string().contains("0.8 mm"), "{error}");

    for (index, name) in ["printer.def.json", "material.json", "quality.json"]
        .into_iter()
        .enumerate()
    {
        let id = format!("old{index}");
        let path = input(&config, &dir.join(&id), GCODE);
        let estimate = b
            .prepare(&id, &path, "test", Options::default())
            .await
            .unwrap();
        assert_eq!(estimate.seconds, Some(123));
        std::fs::write(dir.join(name), r#"{"changed":true}"#).unwrap();
        b.clear("test").await.unwrap();
        let error = b.start(&id).await.unwrap_err();
        assert!(
            error.to_string().contains("Prepare and review again"),
            "{name}: {error}"
        );
        // The confirmation review refuses it as well, before anyone confirms.
        let error = b
            .review_action("start", "test", Some(&id))
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("Prepare and review again"),
            "{name}: {error}"
        );
        std::fs::write(dir.join(name), "{}").unwrap();
    }
    let path = input(&config, &dir.join("one"), GCODE);
    b.prepare("one", &path, "test", Options::default())
        .await
        .unwrap();
    b
}

/// Acknowledges the bed and starts job "one".
pub async fn start(b: &Safety) {
    b.clear("test").await.unwrap();
    b.review_action("start", "test", Some("one")).await.unwrap();
    assert_eq!(b.start("one").await.unwrap().state, JobState::Printing);
}
