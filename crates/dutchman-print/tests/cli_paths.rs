//! CLI refusals and confirmations, driven through the binary with the simulated
//! backend or an empty fleet. No printer or network host is contacted.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![allow(clippy::indexing_slicing)]
use serde_json::Value;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const PRINTER: &str = "[[printers]]\nid = \"demo\"\nname = \"Demo\"\nmodel = \"Synthetic\"\n";

fn private(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
}
fn config(root: &Path, text: &str) -> PathBuf {
    let path = root.join("config.toml");
    private(&path, text);
    path
}
fn simulated(root: &Path, printer: &str) -> PathBuf {
    config(root, &format!("[backend]\nkind = \"simulated\"\n{printer}"))
}
fn model(path: &Path) {
    let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
    zip.start_file("3D/test.model", zip::write::SimpleFileOptions::default())
        .unwrap();
    zip.write_all(b"<model/>").unwrap();
    zip.finish().unwrap();
}
fn arguments(root: &Path, config: &Path) -> Vec<std::ffi::OsString> {
    vec![
        "--config".into(),
        config.into(),
        "--data-dir".into(),
        root.join("data").into(),
    ]
}
fn cli(root: &Path, config: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_dutchman-print"));
    command
        .args(arguments(root, config))
        .env_remove("DUTCHMAN_PRINT_PASSWORD")
        .stdin(Stdio::null());
    command
}
fn run(root: &Path, config: &Path, args: &[&str]) -> Output {
    cli(root, config).args(args).output().unwrap()
}
fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}
fn refused(out: Output, message: &str) {
    assert!(!out.status.success());
    if !out.stdout.is_empty() {
        let value: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(value["error"], message);
    }
    assert_eq!(stderr(&out).trim(), format!("dutchman-print: {message}"));
}
fn json(out: Output) -> Value {
    assert!(out.status.success(), "{}", stderr(&out));
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn a_data_folder_that_is_a_file_is_refused_and_left_alone() {
    for backend in ["simulated", "printers"] {
        let root = tempfile::tempdir().unwrap();
        let printer = if backend == "simulated" { PRINTER } else { "" };
        let cfg = config(
            root.path(),
            &format!("[backend]\nkind = \"{backend}\"\n{printer}"),
        );
        std::fs::write(root.path().join("data"), b"keep").unwrap();
        for args in [["printers"], ["history"]] {
            refused(
                run(root.path(), &cfg, &args),
                "Cannot use the private data folder.",
            );
        }
        assert_eq!(std::fs::read(root.path().join("data")).unwrap(), b"keep");
    }
}

#[test]
fn check_reports_status_folder_and_preparation_storage_failures() {
    let root = tempfile::tempdir().unwrap();
    let cfg = simulated(root.path(), PRINTER);
    let taken = root.path().join("taken");
    std::fs::write(&taken, b"keep").unwrap();
    refused(
        run(
            root.path(),
            &cfg,
            &["check", "demo", "--out", taken.to_str().unwrap()],
        ),
        "Cannot create status output folder. Check its permissions.",
    );
    assert_eq!(std::fs::read(&taken).unwrap(), b"keep");
    let part = root.path().join("part.3mf");
    model(&part);
    std::fs::write(root.path().join("data"), b"keep").unwrap();
    refused(
        run(
            root.path(),
            &cfg,
            &["check", "demo", "--prepare", part.to_str().unwrap()],
        ),
        "Cannot create private preparation storage. Check the data folder.",
    );
    assert_eq!(std::fs::read(root.path().join("data")).unwrap(), b"keep");
}

#[test]
fn a_held_simulation_lock_names_the_folder_to_remove() {
    let root = tempfile::tempdir().unwrap();
    let cfg = simulated(root.path(), PRINTER);
    assert!(run(root.path(), &cfg, &["history"]).status.success());
    let state = std::fs::read_dir(root.path().join("data"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| {
            // simulation-<16 hex>.json, not the safety or history files beside it.
            let name = path.file_name().unwrap().to_string_lossy();
            name.strip_prefix("simulation-")
                .and_then(|rest| rest.strip_suffix(".json"))
                .is_some_and(|hash| hash.bytes().all(|b| b.is_ascii_hexdigit()))
        })
        .expect("saved simulation state");
    let lock = state.with_extension("lock");
    std::fs::create_dir(&lock).unwrap();
    refused(
        run(root.path(), &cfg, &["history"]),
        &format!(
            "Another CLI command is using simulated jobs. If none is running, remove {}.",
            lock.display()
        ),
    );
    assert!(lock.is_dir());
}

#[test]
fn serving_on_a_taken_port_is_refused_without_keeping_the_server_lock() {
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = taken.local_addr().unwrap().to_string();
    let root = tempfile::tempdir().unwrap();
    let cfg = simulated(root.path(), PRINTER);
    let out = run(root.path(), &cfg, &["serve", "--listen", &address]);
    assert!(!out.status.success());
    assert!(
        stderr(&out).starts_with(&format!("dutchman-print: Cannot listen on {address}: ")),
        "{}",
        stderr(&out)
    );
    assert!(!root.path().join("data/serve.lock").exists());

    // Real backend: the password warning comes before the bind, so a taken
    // wildcard port shows both without ever serving.
    let taken = std::net::TcpListener::bind("0.0.0.0:0").unwrap();
    let address = format!("0.0.0.0:{}", taken.local_addr().unwrap().port());
    let cfg = config(root.path(), "[backend]\nkind = \"printers\"\n");
    let out = run(root.path(), &cfg, &["serve", "--listen", &address]);
    assert!(!out.status.success());
    assert_eq!(
        stderr(&out).lines().collect::<Vec<_>>(),
        [
            "dutchman-print: set DUTCHMAN_PRINT_PASSWORD to protect machine actions",
            "dutchman-print: Cannot listen on the selected address.",
        ]
    );
    assert!(!root.path().join("data/serve.lock").exists());
}

// The only server here that is reachable off loopback holds an empty simulated fleet.
#[cfg(unix)]
#[test]
fn an_open_server_warns_and_stops_cleanly_on_interrupt() {
    use std::io::{BufRead as _, BufReader, Read as _};
    let root = tempfile::tempdir().unwrap();
    let cfg = simulated(root.path(), "");
    let mut child = cli(root.path(), &cfg)
        .args(["serve", "--listen", "0.0.0.0:0"])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stderr.take().unwrap());
    let mut warning = String::new();
    lines.read_line(&mut warning).unwrap();
    let mut listening = String::new();
    lines.read_line(&mut listening).unwrap();
    let port: u16 = listening
        .trim()
        .rsplit(':')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(
        warning.trim(),
        "dutchman-print: anyone who can reach 0.0.0.0:0 can control jobs; set DUTCHMAN_PRINT_PASSWORD to ask for a password"
    );
    // A response proves the server is polling, so its signal handlers are installed.
    let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(10)))
        .unwrap();
    stream
        .write_all(b"GET /api/v1/printers HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    assert!(Command::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status()
        .unwrap()
        .success());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("server did not stop on interrupt");
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    assert!(status.success());
    assert!(!root.path().join("data/serve.lock").exists());
}

#[cfg(unix)]
fn job_folders(root: &Path) -> usize {
    std::fs::read_dir(root.join("data"))
        .unwrap()
        .filter(|entry| {
            // Job ids are 32 hexadecimal digits; state files have longer or dotted names.
            let name = entry.as_ref().unwrap().file_name();
            let name = name.to_string_lossy();
            name.len() == 32 && name.bytes().all(|b| b.is_ascii_hexdigit())
        })
        .count()
}

#[cfg(unix)]
#[test]
fn unreadable_and_endless_inputs_leave_no_job_behind() {
    let root = tempfile::tempdir().unwrap();
    let cfg = simulated(root.path(), PRINTER);
    let directory = root.path().join("folder.3mf");
    std::fs::create_dir(&directory).unwrap();
    let mut cases = vec![(directory, "Cannot keep the 3MF file.")];
    // Reports a length of zero and never ends, so only the copy limit stops it.
    if cfg!(target_os = "linux") {
        let endless = root.path().join("endless.3mf");
        std::os::unix::fs::symlink("/dev/zero", &endless).unwrap();
        cases.push((endless, "The 3MF file is too big."));
    }
    for (file, message) in cases {
        refused(
            run(
                root.path(),
                &cfg,
                &["print", file.to_str().unwrap(), "--printer", "demo"],
            ),
            message,
        );
        assert_eq!(job_folders(root.path()), 0);
    }
}

// A restrictive umask makes folders the CLI creates read-only for their owner.
#[cfg(unix)]
#[test]
fn job_storage_that_cannot_be_written_is_reported() {
    use std::os::unix::fs::PermissionsExt as _;
    let root = tempfile::tempdir().unwrap();
    let probe = root.path().join("probe");
    std::fs::create_dir(&probe).unwrap();
    std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(0o555)).unwrap();
    if std::fs::write(probe.join("file"), b"").is_ok() {
        return; // Running with permissions that ignore folder modes.
    }
    let cfg = simulated(root.path(), PRINTER);
    let part = root.path().join("part.3mf");
    model(&part);
    let check = || {
        Command::new("sh")
            .args(["-c", "umask 0222; exec \"$0\" \"$@\""])
            .arg(env!("CARGO_BIN_EXE_dutchman-print"))
            .args(arguments(root.path(), &cfg))
            .args(["check", "demo", "--prepare"])
            .arg(&part)
            .stdin(Stdio::null())
            .output()
            .unwrap()
    };
    let data = root.path().join("data");
    // A new data folder is itself read-only, so no job folder can be made.
    refused(check(), "Cannot create a job folder.");
    assert_eq!(job_folders(root.path()), 0);
    // In a writable data folder the job folder is made, but nothing fits in it.
    std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700)).unwrap();
    refused(check(), "Cannot keep the 3MF file.");
    assert_eq!(job_folders(root.path()), 0);
}

/// A stand-in PrusaSlicer writing only the given G-code comment.
#[cfg(unix)]
fn sliced(root: &Path, comment: &str) -> PathBuf {
    let script = root.join("slicer.sh");
    let text = format!(
        "#!/bin/sh\nfor a in \"$@\"; do case \"$a\" in --output=*) out=${{a#--output=}};; esac; done\nprintf '%s\\n' '{comment}' 'G1 X0' > \"$out\"\n"
    );
    // Written by a child so no test thread holds the script open while it is run.
    let mut writer = Command::new("sh")
        .args(["-c", "cat > \"$0\" && chmod 700 \"$0\""])
        .arg(&script)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    writer
        .stdin
        .take()
        .unwrap()
        .write_all(text.as_bytes())
        .unwrap();
    assert!(writer.wait().unwrap().success());
    config(
        root,
        &format!(
            "[backend]\nkind = \"simulated\"\nslice = true\n[slicer]\nkind = \"prusaslicer\"\npath = '{}'\n{PRINTER}",
            script.display()
        ),
    )
}

#[cfg(unix)]
#[test]
fn check_reports_whether_the_slicer_gave_any_estimate() {
    for (comment, present) in [
        ("; no estimate", false),
        ("; total layers count = 3", true),
        ("; filament used [g] = 2", true),
        ("; filament used [mm] = 20", true),
    ] {
        let root = tempfile::tempdir().unwrap();
        let cfg = sliced(root.path(), comment);
        let part = root.path().join("part.3mf");
        model(&part);
        let report = json(run(
            root.path(),
            &cfg,
            &[
                "check",
                "demo",
                "--json",
                "--prepare",
                part.to_str().unwrap(),
            ],
        ));
        assert_eq!(report["estimate_present"], present, "{comment}");
        assert_eq!(job_folders(root.path()), 0);
    }
}

#[cfg(unix)]
#[test]
fn print_says_which_estimates_are_unavailable() {
    let root = tempfile::tempdir().unwrap();
    let cfg = sliced(root.path(), "; no estimate");
    let part = root.path().join("part.3mf");
    model(&part);
    let out = run(
        root.path(),
        &cfg,
        &[
            "print",
            part.to_str().unwrap(),
            "--printer",
            "demo",
            "--bed-clear",
            "--yes",
        ],
    );
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(stderr(&out).contains(
        "Estimate: unavailable seconds, unavailable mm filament, unavailable g, unavailable layers."
    ));
    let job: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(job["state"], "printing");
}

fn prepared(root: &Path, config: &Path) -> String {
    let part = root.join("part.3mf");
    model(&part);
    let job = json(run(
        root,
        config,
        &[
            "print",
            part.to_str().unwrap(),
            "--printer",
            "demo",
            "--json",
        ],
    ));
    assert_eq!(job["state"], "ready");
    job["id"].as_str().unwrap().into()
}
fn start(root: &Path, config: &Path) -> String {
    let part = root.join("part.3mf");
    model(&part);
    let out = run(
        root,
        config,
        &[
            "print",
            part.to_str().unwrap(),
            "--printer",
            "demo",
            "--bed-clear",
            "--yes",
            "--json",
        ],
    );
    let job = json(out);
    assert_eq!(job["state"], "printing");
    job["id"].as_str().unwrap().into()
}
fn state(root: &Path, config: &Path, id: &str) -> String {
    json(run(root, config, &["status", id]))["state"]
        .as_str()
        .unwrap()
        .into()
}

#[test]
fn confirmed_cancel_and_stop_report_the_outcome() {
    let root = tempfile::tempdir().unwrap();
    let cfg = simulated(root.path(), PRINTER);
    let id = prepared(root.path(), &cfg);
    let out = run(root.path(), &cfg, &["cancel", &id, "--yes"]);
    assert!(
        stderr(&out).contains("Cancel printing 'part.3mf' on Demo"),
        "{}",
        stderr(&out)
    );
    assert_eq!(json(out)["state"], "cancelled");

    let id = start(root.path(), &cfg);
    let out = run(root.path(), &cfg, &["stop", "demo", "--yes"]);
    assert!(
        stderr(&out).contains("Stop printing 'part.3mf' on Demo"),
        "{}",
        stderr(&out)
    );
    assert_eq!(json(out)["state"], "idle");
    assert_eq!(state(root.path(), &cfg, &id), "cancelled");
}

/// Runs the CLI with stdin and stderr on a pseudo-terminal and types one answer.
#[cfg(target_os = "linux")]
fn answer(root: &Path, config: &Path, reply: &str, args: &[&str]) -> Output {
    const TERMINAL: &str = r#"
import os, pty, signal, subprocess, sys
signal.alarm(60)
master, slave = pty.openpty()
child = subprocess.Popen(sys.argv[2:], stdin=slave, stderr=slave, stdout=subprocess.PIPE)
os.close(slave)
os.write(master, sys.argv[1].encode() + b"\n")
seen = b""
while True:
    try:
        chunk = os.read(master, 4096)
    except OSError:
        break
    if not chunk:
        break
    seen += chunk
sys.stdout.buffer.write(child.stdout.read())
sys.stderr.buffer.write(seen)
sys.exit(child.wait())
"#;
    Command::new("python3")
        .args(["-I", "-c", TERMINAL, reply])
        .arg(env!("CARGO_BIN_EXE_dutchman-print"))
        .args(arguments(root, config))
        .args(args)
        .env_remove("DUTCHMAN_PRINT_PASSWORD")
        .output()
        .unwrap()
}

#[cfg(target_os = "linux")]
#[test]
fn answering_no_on_a_terminal_changes_nothing() {
    let root = tempfile::tempdir().unwrap();
    let cfg = simulated(root.path(), PRINTER);
    let declined = |args: &[&str], question: &str| {
        let out = answer(root.path(), &cfg, "n", args);
        assert!(out.status.success(), "{}", stderr(&out));
        assert_eq!(
            serde_json::from_slice::<Value>(&out.stdout).unwrap(),
            Value::Null
        );
        assert!(stderr(&out).contains(question), "{}", stderr(&out));
        assert!(stderr(&out).contains("[y/N]"), "{}", stderr(&out));
    };
    let id = start(root.path(), &cfg);
    declined(&["cancel", &id], "Cancel printing 'part.3mf' on Demo");
    declined(&["stop", "demo"], "Stop printing 'part.3mf' on Demo");
    declined(&["pause", "demo"], "Pause printing 'part.3mf' on Demo");
    assert_eq!(state(root.path(), &cfg, &id), "printing");
    assert_eq!(
        json(run(root.path(), &cfg, &["pause", "demo", "--yes"]))["state"],
        "paused"
    );
    declined(&["resume", "demo"], "Resume printing 'part.3mf' on Demo");
    assert_eq!(state(root.path(), &cfg, &id), "paused");
}

// from_slice requires EOF after whitespace: a second document or a progress line
// on stdout fails this assertion as well as malformed JSON.
#[test]
fn json_command_failure_matrix() {
    let rows: &[&[&str]] = &[
        &["printers", "--json"],
        &["history", "--json"],
        &["history", "--summary", "--json"],
        &["check", "demo", "--json"],
        &["fingerprint", "demo", "--json"],
        &["print", "part.3mf", "--printer", "demo", "--json"],
        &["status", "missing"],
        &["cancel", "missing", "--yes"],
        &["stop", "demo", "--yes"],
        &["pause", "demo", "--yes"],
        &["resume", "demo", "--yes"],
        &["queue", "add", "part.3mf", "--printer", "demo"],
        &["queue", "list"],
        &["queue", "remove", "missing"],
        &["queue", "move", "missing", "0"],
        &["queue", "proposals"],
        &["queue", "dispatch", "missing", "--printer", "demo", "--yes"],
    ];
    for row in rows {
        for bad_arguments in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let cfg = root.path().join("missing.toml");
            let mut args = row.to_vec();
            // An invalid URL refuses queue operations without contacting a host.
            if args.first() == Some(&"queue") {
                args.splice(1..1, ["--server", "invalid"]);
            }
            if bad_arguments {
                args.push("--invalid-option");
            }
            let out = run(root.path(), &cfg, &args);
            assert_eq!(
                out.status.code(),
                Some(if bad_arguments { 2 } else { 1 }),
                "{args:?}"
            );
            let value: Value = serde_json::from_slice(&out.stdout).unwrap();
            assert!(
                value["error"].as_str().is_some_and(|s| !s.is_empty()),
                "{args:?}: {value}"
            );
            assert!(!out.stderr.is_empty(), "{args:?}");
        }
    }
}

#[test]
fn json_simulated_success_and_offline_matrix() {
    for offline in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let cfg = simulated(root.path(), &format!("{PRINTER}offline = {offline}\n"));
        for (args, field) in [
            (vec!["printers", "--json"], None),
            (vec!["history", "--json"], None),
            (vec!["history", "--summary", "--json"], Some("total")),
            (vec!["check", "demo", "--json"], Some("printer")),
        ] {
            let out = run(root.path(), &cfg, &args);
            assert_eq!(out.status.code(), Some(0), "{args:?}: {}", stderr(&out));
            let value: Value = serde_json::from_slice(&out.stdout).unwrap();
            if let Some(field) = field {
                assert!(value.get(field).is_some(), "{args:?}: {value}");
            } else {
                assert!(value.is_array(), "{args:?}");
            }
        }
    }
}

#[test]
fn json_job_action_success_and_refusal_matrix() {
    for action in ["status", "pause", "resume", "cancel", "stop"] {
        let root = tempfile::tempdir().unwrap();
        let cfg = simulated(root.path(), PRINTER);
        let id = start(root.path(), &cfg);
        if action == "resume" {
            json(run(root.path(), &cfg, &["pause", "demo", "--yes"]));
        }
        let args = match action {
            "status" => vec![action, id.as_str()],
            "cancel" => vec![action, id.as_str(), "--yes"],
            _ => vec![action, "demo", "--yes"],
        };
        let out = run(root.path(), &cfg, &args);
        assert_eq!(out.status.code(), Some(0), "{action}: {}", stderr(&out));
        let value: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert!(value.get("id").is_some(), "{action}: {value}");
        if action != "status" {
            let out = run(root.path(), &cfg, &[action, "missing"]);
            assert_eq!(out.status.code(), Some(1));
            let value: Value = serde_json::from_slice(&out.stdout).unwrap();
            assert!(value["error"].is_string());
            assert!(!out.stderr.is_empty());
        }
    }
}

#[test]
fn json_print_prepare_refusal_and_offline_matrix() {
    for (offline, start_requested, code) in [(false, false, 0), (false, true, 1), (true, false, 1)]
    {
        let root = tempfile::tempdir().unwrap();
        let cfg = simulated(root.path(), &format!("{PRINTER}offline = {offline}\n"));
        let part = root.path().join("part.3mf");
        model(&part);
        let mut args = vec![
            "print",
            part.to_str().unwrap(),
            "--printer",
            "demo",
            "--json",
        ];
        if start_requested {
            args.push("--yes");
        }
        let out = run(root.path(), &cfg, &args);
        assert_eq!(out.status.code(), Some(code), "{}", stderr(&out));
        let value: Value = serde_json::from_slice(&out.stdout).unwrap();
        if code == 0 {
            assert_eq!(value["state"], "ready");
            assert!(value["estimate"].is_object());
        } else {
            assert!(value["error"].is_string());
            assert!(!out.stderr.is_empty());
        }
    }
}

/// The printer already acted, so stdout keeps that result and adds no second document.
#[test]
fn failed_save_after_an_action_keeps_one_json_document() {
    let root = tempfile::tempdir().unwrap();
    let cfg = simulated(root.path(), PRINTER);
    start(root.path(), &cfg);
    let saved = std::fs::read_dir(root.path().join("data"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            name.starts_with("simulation-")
                && name.ends_with(".json")
                && !name.ends_with(".safety.json")
        })
        .unwrap();
    // A folder in the way of the temporary file makes the final save fail.
    std::fs::create_dir(saved.with_extension("new")).unwrap();
    let out = run(root.path(), &cfg, &["stop", "demo", "--yes"]);
    assert_eq!(out.status.code(), Some(1));
    let value: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(value.get("id").is_some(), "{value}");
    assert!(stderr(&out).contains("Cannot save simulated jobs."));
}
