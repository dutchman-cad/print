//! `init` writes a private config that loads, without contacting anything.
#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use dutchman_print::config::Config;

const SECRET: &str = "init-test-secret-7f3a";
const FINGERPRINT: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

/// Runs `dutchman-print init` without a terminal, with every config folder inside `dir`.
/// Where PrusaSlicer's folder can be under the home folder that `init` below sets: on Linux,
/// Windows, and macOS, and for a computer that has the Flatpak installed.
const PRUSASLICER_HOMES: [&str; 4] = [
    "xdg",
    "appdata",
    "Library/Application Support",
    ".var/app/com.prusa3d.PrusaSlicer/config",
];

fn init(dir: &Path, args: &[&str]) -> Output {
    let home = dir.join("home");
    Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
        .arg("init")
        .args(args)
        .env_remove("DUTCHMAN_PRINT_CONFIG")
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", home.join("xdg"))
        .env("APPDATA", home.join("appdata"))
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// A loopback port this test owns; any connection to it would be visible.
fn listener() -> (TcpListener, String) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port().to_string();
    (listener, port)
}

fn assert_untouched(listener: &TcpListener) {
    match listener.accept() {
        Err(err) => assert_eq!(err.kind(), std::io::ErrorKind::WouldBlock),
        Ok(_) => panic!("init connected to the printer address"),
    }
}

#[cfg(unix)]
fn assert_private(path: &Path) {
    use std::os::unix::fs::PermissionsExt as _;
    let mode = std::fs::metadata(path).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600, "{}", path.display());
}

#[cfg(not(unix))]
fn assert_private(_: &Path) {}

#[test]
fn every_kind_writes_a_private_config_that_loads_without_contacting_anything() {
    let (listener, port) = listener();
    let url = format!("http://127.0.0.1:{port}");
    let cases: Vec<(&str, Vec<&str>)> = vec![
        (
            "prusalink",
            vec![
                "--url",
                &url,
                "--username",
                "workshop",
                "--password",
                SECRET,
                "--storage",
                "local",
                "--nozzle-diameter",
                "0.4",
            ],
        ),
        ("simulated", vec![]),
        ("prusalink", vec!["--url", &url, "--api-key", SECRET]),
        (
            "prusalink",
            vec!["--url", &url, "--username", "maker", "--password", SECRET],
        ),
        (
            "octoprint",
            vec!["--url", &url, "--api-key", SECRET, "--slicer", "orcaslicer"],
        ),
        ("moonraker", vec!["--url", &url, "--api-key", SECRET]),
        ("snapmaker-u1", vec!["--url", &url]),
        (
            "duet",
            vec![
                "--url",
                &url,
                "--password",
                SECRET,
                "--nozzle-diameter",
                "0.4",
            ],
        ),
        ("duet-sbc", vec!["--url", &url, "--nozzle-diameter", "0.4"]),
        (
            "repetier",
            vec![
                "--url",
                &url,
                "--api-key",
                SECRET,
                "--slug",
                "workshop_mk3",
                "--nozzle-diameter",
                "0.4",
            ],
        ),
        (
            "bambu",
            vec![
                "--host",
                "127.0.0.1",
                "--port",
                &port,
                "--serial",
                "01S00A000000000",
                "--access-code",
                SECRET,
                "--cert-sha256",
                FINGERPRINT,
            ],
        ),
        (
            "elegoo-sdcp",
            vec!["--host", "127.0.0.1", "--port", &port, "--profile", "resin"],
        ),
        (
            "elegoo-sdcp",
            vec!["--host", "127.0.0.1", "--profile", "centauri"],
        ),
        ("snapmaker-2", vec!["--host", "127.0.0.1", "--port", &port]),
        ("snapmaker-j1", vec!["--host", "127.0.0.1", "--port", &port]),
    ];
    let mut written_configs = Vec::new();
    for (kind, args) in cases {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let mut all = vec!["--kind", kind, "--output", path.to_str().unwrap()];
        all.extend(args);
        let out = init(dir.path(), &all);
        let (stdout, stderr) = (text(&out.stdout), text(&out.stderr));
        assert!(out.status.success(), "{kind}: {stderr}");
        assert!(
            !stdout.contains(SECRET) && !stderr.contains(SECRET),
            "{kind}"
        );
        assert!(stdout.contains(" printers\n"), "{kind}: {stdout}");
        assert!(stdout.contains("--config"), "{kind}: {stdout}");
        if kind != "simulated" {
            assert!(stdout.contains("Nothing has been sent to the printer"));
        }
        assert_private(&path);
        let config = Config::load(&path).unwrap_or_else(|err| panic!("{kind}: {err}"));
        assert_eq!(config.printers.len(), 1);
        let written = std::fs::read_to_string(&path).unwrap();
        assert!(written.lines().filter(|l| l.starts_with('#')).count() > 5);
        if kind == "simulated" {
            assert_eq!(config.backend.kind, "simulated");
        } else {
            assert_eq!(config.printers[0].kind.as_deref(), Some(kind));
        }
        written_configs.push((dir, path, config));
    }
    assert_untouched(&listener);
    // Listing polls real backends. Close our loopback listener so every protocol
    // gets an immediate connection refusal and reports its configured identity.
    drop(listener);
    for (dir, path, config) in written_configs {
        let listed = Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
            .arg("--config")
            .arg(&path)
            .arg("--data-dir")
            .arg(dir.path().join("data"))
            .args(["printers", "--json"])
            .env_remove("DUTCHMAN_PRINT_CONFIG")
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(listed.status.success(), "{}", text(&listed.stderr));
        assert!(!text(&listed.stdout).contains(SECRET));
        assert!(!text(&listed.stderr).contains(SECRET));
        let reports: serde_json::Value = serde_json::from_slice(&listed.stdout).unwrap();
        assert_eq!(reports.as_array().unwrap().len(), 1);
        let printer = &config.printers[0];
        assert_eq!(reports[0]["id"], printer.id);
        assert_eq!(reports[0]["name"], printer.name);
        assert_eq!(reports[0]["model"], printer.model);
        assert_private(&path);
    }
}

// Exercise both slicer templates through the file loader after editing their presets,
// just as a user replaces the examples with names installed in their slicer.
fn slicer_template_round_trip(kind: &str) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let out = init(
        dir.path(),
        &[
            "--kind",
            "octoprint",
            "--url",
            "http://127.0.0.1:1",
            "--api-key",
            SECRET,
            "--slicer",
            kind,
            "--printer-profile",
            "PRINTER_PLACEHOLDER",
            "--print-profile",
            "PRINT_PLACEHOLDER",
            "--filament-profile",
            "FILAMENT_PLACEHOLDER",
            "--output",
            path.to_str().unwrap(),
        ],
    );
    assert!(out.status.success(), "{kind}: {}", text(&out.stderr));
    assert_private(&path);
    let template = std::fs::read_to_string(&path).unwrap();
    let completed = template
        .replace("PRINTER_PLACEHOLDER", "Synthetic printer 0.4 mm")
        .replace("PRINT_PLACEHOLDER", "Synthetic 0.2 mm")
        .replace("FILAMENT_PLACEHOLDER", "Synthetic PLA");
    assert_ne!(completed, template);
    std::fs::write(&path, completed).unwrap();
    assert_private(&path);
    let config = Config::load(&path).unwrap();
    assert_eq!(config.slicer.as_ref().unwrap().kind, kind);
    let printer = &config.printers[0];
    assert_eq!(
        printer.printer_profile.as_deref(),
        Some("Synthetic printer 0.4 mm")
    );
    assert_eq!(printer.print_profile.as_deref(), Some("Synthetic 0.2 mm"));
    assert_eq!(printer.filament_profile.as_deref(), Some("Synthetic PLA"));
}

#[test]
fn prusaslicer_template_round_trips_after_filling_presets() {
    slicer_template_round_trip("prusaslicer");
}

#[test]
fn orcaslicer_template_round_trips_after_filling_presets() {
    slicer_template_round_trip("orcaslicer");
}

#[test]
fn simulated_config_lists_its_printer() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let out = init(
        dir.path(),
        &["--kind", "simulated", "--output", path.to_str().unwrap()],
    );
    assert!(out.status.success(), "{}", text(&out.stderr));
    let listed = Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
        .arg("--config")
        .arg(&path)
        .arg("--data-dir")
        .arg(dir.path().join("data"))
        .arg("printers")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(listed.status.success(), "{}", text(&listed.stderr));
    assert_eq!(
        text(&listed.stdout),
        "Workbench demo: idle, Bed check needed: Check the bed, then confirm it is clear.\n"
    );
}

#[test]
fn bambu_without_trust_loads_for_fingerprint_and_keeps_control_off() {
    let (listener, port) = listener();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let out = init(
        dir.path(),
        &[
            "--kind",
            "bambu",
            "--host",
            "127.0.0.1",
            "--port",
            &port,
            "--serial",
            "01S00A000000000",
            "--access-code",
            SECRET,
            "--id",
            "a1",
            "--output",
            path.to_str().unwrap(),
        ],
    );
    let stdout = text(&out.stdout);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(stdout.contains("fingerprint a1"), "{stdout}");
    assert!(!stdout.contains(SECRET) && !text(&out.stderr).contains(SECRET));
    Config::load_for_fingerprint(&path, "a1").unwrap();
    let refused = Config::load(&path).err().unwrap();
    assert!(refused.contains("ca_file or cert_sha256"), "{refused}");
    let written = std::fs::read_to_string(&path).unwrap();
    assert!(written.contains("\nlan_control = false\n"));
    assert!(written.contains("experimental"));
    assert!(written.contains("[slicer]\nkind = \"orcaslicer\"\n"));
    assert_private(&path);
    let placeholder = "# cert_sha256 = \"64 hexadecimal digits\"";
    assert!(written.contains(placeholder));
    let completed = written.replace(placeholder, &format!("cert_sha256 = {FINGERPRINT:?}"));
    std::fs::write(&path, completed).unwrap();
    assert_private(&path);
    let config = Config::load(&path).unwrap();
    assert_eq!(config.printers[0].cert_sha256.as_deref(), Some(FINGERPRINT));
    assert!(!config.printers[0].lan_control);

    assert_untouched(&listener);
}

#[test]
fn monitoring_only_kinds_say_so() {
    for (kind, extra) in [
        ("elegoo-sdcp", &["--profile", "centauri"][..]),
        ("snapmaker-2", &[][..]),
        ("snapmaker-j1", &[][..]),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let mut args = vec![
            "--kind",
            kind,
            "--host",
            "printer.local",
            "--output",
            path.to_str().unwrap(),
        ];
        args.extend(extra);
        assert!(init(dir.path(), &args).status.success());
        let written = std::fs::read_to_string(&path).unwrap();
        assert!(written.contains("Monitoring only"), "{kind}");
        assert!(!written.contains("[slicer]"), "{kind}");
    }
}

#[test]
fn existing_files_are_kept_unless_forced() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(&path, "keep me").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    }
    let args = ["--kind", "simulated", "--output", path.to_str().unwrap()];
    let out = init(dir.path(), &args);
    assert!(!out.status.success());
    assert!(text(&out.stderr).contains("--force"));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "keep me");

    let mut forced = args.to_vec();
    forced.push("--force");
    let out = init(dir.path(), &forced);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_private(&path);
    Config::load(&path).unwrap();
    let leftovers = std::fs::read_dir(dir.path()).unwrap().count();
    assert_eq!(leftovers, 1, "only config.toml remains");
}

#[test]
fn missing_answers_name_the_flag_without_a_terminal() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let output = path.to_str().unwrap();
    for (args, flag) in [
        (vec![], "--kind"),
        (vec!["--kind", "prusalink"], "--url"),
        (
            vec!["--kind", "prusalink", "--url", "http://printer.local"],
            "--api-key",
        ),
        (
            vec![
                "--kind",
                "prusalink",
                "--url",
                "http://printer.local",
                "--username",
                "maker",
            ],
            "--password",
        ),
        (
            vec!["--kind", "octoprint", "--url", "http://printer.local"],
            "--api-key",
        ),
        (
            vec!["--kind", "duet", "--url", "http://printer.local"],
            "--nozzle-diameter",
        ),
        (
            vec!["--kind", "bambu", "--host", "printer.local"],
            "--serial",
        ),
        (
            vec![
                "--kind",
                "bambu",
                "--host",
                "printer.local",
                "--serial",
                "01S00A000000000",
            ],
            "--access-code",
        ),
        (vec!["--kind", "elegoo-sdcp"], "--profile"),
        (vec!["--kind", "snapmaker-2"], "--host"),
    ] {
        let mut all = args.clone();
        all.extend(["--output", output]);
        let out = init(dir.path(), &all);
        let stderr = text(&out.stderr);
        assert!(!out.status.success(), "{args:?}");
        assert!(
            stderr.contains(&format!("Missing {flag}")),
            "{args:?}: {stderr}"
        );
        assert!(!path.exists());
    }
}

#[test]
fn wrong_answers_are_refused_before_writing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let output = path.to_str().unwrap();
    for (args, message) in [
        (vec!["--kind", "cura"], "Set --kind to one of"),
        (
            vec!["--kind", "bambu", "--url", "http://printer.local"],
            "Use --host",
        ),
        (
            vec!["--kind", "snapmaker-2", "--host", "a", "--api-key", SECRET],
            "--api-key does not apply",
        ),
        (
            vec![
                "--kind",
                "prusalink",
                "--url",
                "ftp://printer.local",
                "--api-key",
                SECRET,
            ],
            "http://host[:port]",
        ),
        (
            vec![
                "--kind",
                "prusalink",
                "--url",
                "http://printer.local",
                "--api-key",
                SECRET,
                "--slicer",
                "orcaslicer",
            ],
            "need prusaslicer",
        ),
        (
            vec![
                "--kind",
                "moonraker",
                "--url",
                "http://printer.local",
                "--id",
                "has space",
            ],
            "unique id",
        ),
        (
            vec![
                "--kind",
                "duet",
                "--url",
                "http://duet.local",
                "--nozzle-diameter",
                "11",
            ],
            "at most 10",
        ),
        (
            vec![
                "--kind",
                "repetier",
                "--url",
                "http://repetier.local",
                "--api-key",
                "key",
                "--nozzle-diameter",
                "0.4",
            ],
            "Missing --slug",
        ),
        (
            vec![
                "--kind",
                "octoprint",
                "--url",
                "http://octoprint.local",
                "--slug",
                "mk3",
            ],
            "--slug does not apply",
        ),
    ] {
        let mut all = args.clone();
        all.extend(["--output", output]);
        let out = init(dir.path(), &all);
        let stderr = text(&out.stderr);
        assert!(!out.status.success(), "{args:?}");
        assert!(stderr.contains(message), "{args:?}: {stderr}");
        assert!(!stderr.contains(SECRET));
        assert!(!path.exists());
    }
}

/// The path other commands read when no --config is given, for the environment `init` sets.
fn default_config(dir: &Path) -> PathBuf {
    let home = dir.join("home");
    if cfg!(target_os = "windows") {
        home.join("appdata")
    } else if cfg!(target_os = "macos") {
        home.join("Library/Application Support")
    } else {
        home.join("xdg")
    }
    .join("dutchman-print")
    .join("config.toml")
}

#[test]
fn default_and_global_config_paths_are_used() {
    let dir = tempfile::tempdir().unwrap();
    let out = init(dir.path(), &["--kind", "simulated"]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    let path = default_config(dir.path());
    Config::load(&path).unwrap();
    assert_private(&path);
    let stdout = text(&out.stdout);
    assert!(stdout.contains("  dutchman-print printers\n"), "{stdout}");

    let chosen = dir.path().join("chosen.toml");
    let out = Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
        .arg("--config")
        .arg(&chosen)
        .args(["init", "--kind", "simulated"])
        .env_remove("DUTCHMAN_PRINT_CONFIG")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out.stderr));
    Config::load(&chosen).unwrap();
}

#[test]
fn pi_init_writes_storage_and_nozzle_and_refuses_bad_values() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("pi.toml");
    for (storage, diameter, accepted) in [
        ("local", "0.4", true),
        ("../local", "0.4", false),
        ("local", "0", false),
        ("local", "NaN", false),
    ] {
        let out = init(
            dir.path(),
            &[
                "--kind",
                "prusalink",
                "--url",
                "http://127.0.0.1:1",
                "--username",
                "workshop",
                "--password",
                SECRET,
                "--storage",
                storage,
                "--nozzle-diameter",
                diameter,
                "--output",
                path.to_str().unwrap(),
            ],
        );
        assert_eq!(out.status.success(), accepted, "{}", text(&out.stderr));
        if accepted {
            let config = Config::load(&path).unwrap();
            assert_eq!(config.printers[0].storage.as_deref(), Some("local"));
            assert_eq!(config.printers[0].nozzle_diameter, Some(0.4));
            std::fs::remove_file(&path).unwrap();
        } else {
            assert!(!path.exists());
        }
    }
}

#[test]
fn unusual_names_round_trip_and_list_as_json() {
    for name in [
        "Workshop printer",
        "Maker's \"printer\"",
        r"Workshop\printer",
        "Étage 打印机",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let out = init(
            dir.path(),
            &[
                "--kind",
                "simulated",
                "--id",
                "synthetic",
                "--name",
                name,
                "--output",
                path.to_str().unwrap(),
            ],
        );
        assert!(out.status.success(), "{}", text(&out.stderr));
        assert_private(&path);
        let config = Config::load(&path).unwrap();
        assert_eq!(config.printers[0].id, "synthetic");
        assert_eq!(config.printers[0].name, name);
        let listed = Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
            .arg("--config")
            .arg(&path)
            .arg("--data-dir")
            .arg(dir.path().join("data"))
            .args(["printers", "--json"])
            .env_remove("DUTCHMAN_PRINT_CONFIG")
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(listed.status.success(), "{}", text(&listed.stderr));
        let reports: serde_json::Value = serde_json::from_slice(&listed.stdout).unwrap();
        assert_eq!(reports.as_array().unwrap().len(), 1);
        assert_eq!(reports[0]["id"], "synthetic");
        assert_eq!(reports[0]["name"], name);
        assert_eq!(reports[0]["model"], config.printers[0].model);
    }
}

#[test]
fn quoted_credentials_load_without_appearing_in_init_output() {
    let (listener, port) = listener();
    let url = format!("http://127.0.0.1:{port}");
    let secret = "init-secret-\"quoted\"-\\-é";
    for credentials in [
        vec!["--api-key", secret],
        vec!["--username", "maker", "--password", secret],
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let mut args = vec![
            "--kind",
            "prusalink",
            "--url",
            &url,
            "--output",
            path.to_str().unwrap(),
        ];
        args.extend(credentials);
        let out = init(dir.path(), &args);
        assert!(out.status.success(), "{}", text(&out.stderr));
        for output in [&out.stdout, &out.stderr] {
            // Also catch a secret leaked with TOML/JSON escaping.
            assert!(!text(output).contains("init-secret-"));
        }
        assert_private(&path);
        let config = Config::load(&path).unwrap();
        let printer = &config.printers[0];
        assert!(
            printer.api_key.as_deref() == Some(secret)
                || printer.password.as_deref() == Some(secret)
        );
    }
    assert_untouched(&listener);
}

#[test]
fn bambu_ca_file_can_be_installed_after_init() {
    let (listener, port) = listener();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let ca = dir.path().join("future CA é.pem");
    assert!(!ca.exists());
    let out = init(
        dir.path(),
        &[
            "--kind",
            "bambu",
            "--host",
            "127.0.0.1",
            "--port",
            &port,
            "--serial",
            "01S00A000000000",
            "--access-code",
            SECRET,
            "--ca-file",
            ca.to_str().unwrap(),
            "--output",
            path.to_str().unwrap(),
        ],
    );
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(!text(&out.stdout).contains(SECRET));
    assert!(!text(&out.stderr).contains(SECRET));
    assert_private(&path);
    let config = Config::load(&path).unwrap();
    assert_eq!(config.printers[0].ca_file.as_ref(), Some(&ca));
    assert_eq!(config.printers[0].access_code.as_deref(), Some(SECRET));
    assert!(!ca.exists());
    assert_untouched(&listener);
}

#[cfg(unix)]
#[test]
fn unwritable_folder_fails_without_leaking_credentials_or_leaving_a_file() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("read-only");
    std::fs::create_dir(&folder).unwrap();
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o500)).unwrap();
    // Root and processes with DAC override can still write mode 0500 folders.
    // Detect that capability rather than assuming a particular user id.
    let probe = folder.join("permission-probe");
    if std::fs::File::create(&probe).is_ok() {
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700)).unwrap();
        eprintln!("Skipping unwritable-folder case: directory permissions can be bypassed");
        return;
    }
    let path = folder.join("config.toml");
    let out = init(
        dir.path(),
        &[
            "--kind",
            "prusalink",
            "--url",
            "http://127.0.0.1:1",
            "--api-key",
            SECRET,
            "--output",
            path.to_str().unwrap(),
        ],
    );
    // Restore permissions before assertions so temporary-directory cleanup works.
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(
        !out.status.success(),
        "Run this test without permission to bypass directory modes"
    );
    assert!(
        text(&out.stderr).contains("Cannot write"),
        "{}",
        text(&out.stderr)
    );
    assert!(!text(&out.stdout).contains(SECRET));
    assert!(!text(&out.stderr).contains(SECRET));
    assert!(!path.exists());
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 0);
}

fn private_file(path: &Path, contents: &str) {
    std::fs::write(path, contents).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
}

fn add(dir: &Path, path: &Path, args: &[&str]) -> Output {
    let mut all = vec!["--add", "--output", path.to_str().unwrap()];
    all.extend_from_slice(args);
    init(dir, &all)
}

#[test]
fn add_appends_second_and_third_printers_and_keeps_every_byte() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    // Comments, CRLF endings, and no newline at the end of the file.
    let mut before = format!(
        "# my farm\r\n[backend]\r\nkind = \"printers\"  # real\r\n\r\n\r\n[slicer]\r\nkind = \"prusaslicer\"\r\n\r\n\
         [[printers]]\r\nkind = \"moonraker\"\r\nid = \"first\"\r\nname = \"First\"\r\nmodel = \"m\"\r\n\
         url = \"http://127.0.0.1:1\"\r\napi_key = \"{SECRET}\"\r\nprinter_profile = \"P\"\r\n\
         print_profile = \"Q\"\r\nfilament_profile = \"F\"\r\n# last words"
    );
    private_file(&path, &before);
    let args = [
        "--kind",
        "moonraker",
        "--url",
        "http://127.0.0.1:1",
        "--api-key",
        SECRET,
    ];
    for expected in [
        ["first", "klipper-printer"].as_slice(),
        ["first", "klipper-printer", "klipper-printer-2"].as_slice(),
    ] {
        let out = add(dir.path(), &path, &args);
        assert!(out.status.success(), "{}", text(&out.stderr));
        assert!(!text(&out.stdout).contains(SECRET));
        assert!(!text(&out.stderr).contains(SECRET));
        let after = std::fs::read_to_string(&path).unwrap();
        assert!(after.starts_with(&before), "{after}");
        assert_eq!(after.matches('\n').count(), after.matches("\r\n").count());
        let config = Config::load(&path).unwrap();
        let ids: Vec<_> = config.printers.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, expected);
        assert_private(&path);
        before = after;
    }
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn add_names_the_slicer_table_and_offers_the_slicer_the_file_has() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    private_file(
        &path,
        "[backend]\nkind = \"printers\"\n[slicers.main]\nkind = \"orcaslicer\"\n",
    );
    let out = add(
        dir.path(),
        &path,
        &["--kind", "moonraker", "--url", "http://127.0.0.1:1"],
    );
    assert!(out.status.success(), "{}", text(&out.stderr));
    let config = Config::load(&path).unwrap();
    assert_eq!(config.printers[0].slicer.as_deref(), Some("main"));
}

#[cfg(unix)]
#[test]
fn add_keeps_the_mode_and_a_link() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("real.toml");
    let link = dir.path().join("config.toml");
    private_file(&target, "[backend]\nkind = \"simulated\"\n");
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o400)).unwrap();
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let out = add(dir.path(), &link, &["--kind", "simulated"]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
    let mode = std::fs::metadata(&target).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o400);
    assert_eq!(Config::load(&link).unwrap().printers.len(), 1);
}

#[test]
fn add_refusals_leave_the_file_untouched() {
    const DEMO: &str =
        "[backend]\nkind = \"simulated\"\n[[printers]]\nid = \"a\"\nname = \"A\"\nmodel = \"m\"";
    const REAL: &str = "[backend]\nkind = \"printers\"\n";
    const PRUSA: &str = "[backend]\nkind = \"printers\"\n[slicer]\nkind = \"prusaslicer\"\n";
    let moonraker: &[&str] = &["--kind", "moonraker", "--url", "http://127.0.0.1:1"];
    let bambu: &[&str] = &[
        "--kind",
        "bambu",
        "--host",
        "127.0.0.1",
        "--serial",
        "SERIAL123",
        "--access-code",
        SECRET,
    ];
    let trusted = [bambu, &["--cert-sha256", FINGERPRINT]].concat();
    let cases: Vec<(&str, Vec<&str>, &str)> = vec![
        (
            "not a config",
            vec!["--kind", "simulated"],
            "init --add again",
        ),
        (DEMO, vec!["--kind", "simulated", "--id", "a"], "that id"),
        (
            DEMO,
            vec!["--kind", "simulated", "--name", "a"],
            "that name",
        ),
        (DEMO, moonraker.to_vec(), "simulated backend"),
        (REAL, vec!["--kind", "simulated"], "holds real printers"),
        (PRUSA, trusted, "[slicers.orcaslicer]"),
        (PRUSA, bambu.to_vec(), "not supported yet"),
        (
            "printers = []\n[backend]\nkind = \"simulated\"\n",
            vec!["--kind", "simulated"],
            "printers = [...]",
        ),
        (DEMO, vec!["--kind", "simulated", "--force"], "not both"),
    ];
    for (contents, args, expected) in cases {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        private_file(&path, contents);
        let out = add(dir.path(), &path, &args);
        let error = text(&out.stderr);
        assert!(!out.status.success(), "{expected}");
        assert!(error.contains(expected), "{expected}: {error}");
        assert!(!error.contains(SECRET), "{error}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), contents);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let out = add(dir.path(), &path, &["--kind", "simulated"]);
    assert!(!out.status.success());
    assert!(text(&out.stderr).contains("without --add"));
    assert!(!path.exists());
}

#[test]
fn a_piped_secret_reaches_only_the_file() {
    use std::io::Write as _;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let mut child = Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
        .args(["init", "--kind", "octoprint", "--url", "http://127.0.0.1:9"])
        .args(["--secret-stdin", "--output"])
        .arg(&path)
        .env_remove("DUTCHMAN_PRINT_CONFIG")
        .env("HOME", dir.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    writeln!(input, "{SECRET}").unwrap();
    drop(input);
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(!text(&out.stdout).contains(SECRET));
    assert!(!text(&out.stderr).contains(SECRET));
    let config = Config::load(&path).unwrap();
    assert_eq!(config.printers[0].api_key.as_deref(), Some(SECRET));
    assert_private(&path);
}

#[test]
fn a_secret_given_the_wrong_way_is_not_repeated() {
    const KEY: &str = "synthetic-key-0123";
    let dir = tempfile::tempdir().unwrap();
    let inline = format!("--secret-stdin={KEY}");
    let misspelled = format!("--apikey={KEY}");
    let dashed = format!("-{KEY}");
    for args in [
        &["--secret-stdin", KEY][..],
        &[inline.as_str()],
        &[misspelled.as_str()],
        &["--api-key", "one", KEY],
        &["--password", "one", KEY],
        &["--access-code", "one", KEY],
        &["--api-key", dashed.as_str()],
        &["--password", KEY, "--password", KEY],
        &["--password", KEY, "--port", KEY],
    ] {
        let out = init(dir.path(), args);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        let shown = format!("{}{}", text(&out.stdout), text(&out.stderr));
        assert!(!shown.contains("synthetic"), "{args:?}: {shown}");
        assert!(shown.contains("standard input"), "{args:?}: {shown}");
    }
    // Without a secret flag, and for other commands, the usual message stays.
    for args in [
        &["init", "--nozle", "x"][..],
        &["printers", "--api-key", "x"],
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
            .args(args)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2));
        assert!(text(&out.stderr).contains("unexpected argument"));
    }
}

/// Installed presets are offered on a terminal only: a script sees and writes the same.
#[test]
fn installed_presets_change_nothing_without_a_terminal() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let file = dir.path().join("print.toml");
    let run = || {
        let output = init(
            dir.path(),
            &[
                "--kind",
                "octoprint",
                "--url",
                "http://127.0.0.1:1",
                "--api-key",
                SECRET,
                "--force",
                "--output",
                file.to_str().unwrap(),
            ],
        );
        assert!(output.status.success(), "{}", text(&output.stderr));
        (
            text(&output.stdout),
            text(&output.stderr),
            std::fs::read_to_string(&file).unwrap(),
        )
    };
    let before = run();
    for base in PRUSASLICER_HOMES {
        for kind in ["printer", "print", "filament"] {
            let folder = home.join(base).join("PrusaSlicer").join(kind);
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("Installed here.ini"), "").unwrap();
        }
        let vendor = home.join(base).join("PrusaSlicer/vendor");
        std::fs::create_dir_all(&vendor).unwrap();
        std::fs::write(vendor.join("Acme.ini"), "[printer:Acme One]\n").unwrap();
    }
    assert_eq!(run(), before);
}

#[test]
fn a_named_presets_model_lets_its_sliced_files_in_also_with_add() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    for base in PRUSASLICER_HOMES {
        let vendor = home.join(base).join("PrusaSlicer/vendor");
        std::fs::create_dir_all(&vendor).unwrap();
        std::fs::write(
            vendor.join("Acme.ini"),
            "[printer:*base*]\nprinter_model = ONE\n[printer:Acme One]\ninherits = *base*\n\
             [printer:Acme Bare]\n",
        )
        .unwrap();
    }
    let file = dir.path().join("print.toml");
    let path = file.to_str().unwrap();
    let run = |extra: &[&str]| {
        let mut args = vec![
            "--kind",
            "prusalink",
            "--url",
            "http://127.0.0.1:1",
            "--api-key",
            SECRET,
            "--output",
            path,
        ];
        args.extend_from_slice(extra);
        let output = init(dir.path(), &args);
        assert!(output.status.success(), "{}", text(&output.stderr));
        text(&output.stdout)
    };
    let hint = "An already sliced file is only accepted if it names";
    let last = || {
        let config = Config::from_text(&std::fs::read_to_string(&file).unwrap(), None).unwrap();
        config.printers.last().unwrap().sliced_for.clone()
    };

    assert!(!run(&["--printer-profile", "Acme One"]).contains(hint));
    assert_eq!(last(), ["ONE"]);
    let shown = run(&["--add", "--printer-profile", "Acme Bare"]);
    assert!(shown.contains(hint) && shown.contains("sliced_for = [\"NAME\"]"));
    assert!(last().is_empty());
    assert!(!run(&["--add", "--printer-profile", "Acme One"]).contains(hint));
    assert_eq!(last(), ["ONE"]);
    // The example preset was not named by anyone, and a typed model needs no line.
    assert!(run(&["--add"]).contains(hint));
    assert!(last().is_empty());
    assert!(!run(&["--add", "--model", "Bench machine"]).contains(hint));
}

#[test]
fn the_line_about_sliced_files_is_only_for_printers_that_take_them() {
    let dir = tempfile::tempdir().unwrap();
    let hint = "An already sliced file";
    for (name, args, shown) in [
        (
            "orca",
            &[
                "--kind",
                "moonraker",
                "--url",
                "http://127.0.0.1:1",
                "--slicer",
                "orcaslicer",
            ][..],
            true,
        ),
        (
            "monitor",
            &["--kind", "snapmaker-j1", "--host", "127.0.0.1"],
            false,
        ),
        ("demo", &["--kind", "simulated"], false),
        (
            "u1",
            &["--kind", "snapmaker-u1", "--url", "http://127.0.0.1:1"],
            false,
        ),
    ] {
        let file = dir.path().join(format!("{name}.toml"));
        let mut args = args.to_vec();
        args.extend(["--output", file.to_str().unwrap()]);
        let output = init(dir.path(), &args);
        assert!(output.status.success(), "{}", text(&output.stderr));
        assert_eq!(text(&output.stdout).contains(hint), shown, "{name}");
    }
}
