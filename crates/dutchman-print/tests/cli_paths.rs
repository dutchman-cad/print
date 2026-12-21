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
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    if !out.stdout.is_empty() {
        let value: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(value["error"], message);
    }
    let not_sent = serde_json::from_slice::<Value>(&out.stdout)
        .ok()
        .is_some_and(|value| value["sent"] == false);
    let suffix = if not_sent
        && !["nothing was sent", "not sent", "was not sent"]
            .iter()
            .any(|phrase| message.to_ascii_lowercase().contains(phrase))
    {
        "\nNothing was sent to the printer."
    } else {
        ""
    };
    assert_eq!(
        stderr(&out).trim(),
        format!("dutchman-print: {message}{suffix}")
    );
}
fn json(out: Output) -> Value {
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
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
fn a_held_simulation_lock_asks_to_wait() {
    let root = tempfile::tempdir().unwrap();
    let cfg = simulated(root.path(), PRINTER);
    let initial = run(root.path(), &cfg, &["history"]);
    assert!(initial.status.success(), "{}", stderr(&initial));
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
        "Another CLI command is using simulated jobs. Wait for it to finish.",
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
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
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
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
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
        .set_read_timeout(Some(std::time::Duration::from_secs(30)))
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
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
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
    with_slicer(
        root,
        &format!(
            "#!/bin/sh\nfor a in \"$@\"; do case \"$a\" in --output=*) out=${{a#--output=}};; esac; done\nprintf '%s\\n' '{comment}' 'G1 X0' > \"$out\"\n"
        ),
    )
}

#[cfg(unix)]
fn with_slicer(root: &Path, text: &str) -> PathBuf {
    let script = root.join("slicer.sh");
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
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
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
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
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
        assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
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

// Runtime errors deliberately share code 1; clap reserves 2 for syntax errors.
#[test]
fn exit_codes_for_every_top_level_command() {
    let root = tempfile::tempdir().unwrap();
    let cfg = root.path().join("missing.toml");
    let commands: &[&[&str]] = &[
        &["check", "demo"],
        &["history"],
        &["printers"],
        &["fingerprint", "demo"],
        &["print", "part.3mf", "--printer", "demo"],
        &["status", "missing"],
        &["cancel", "missing"],
        &["stop", "demo"],
        &["clear", "demo"],
        &["pause", "demo"],
        &["resume", "demo"],
        &["serve"],
        &["init"],
        &["queue", "--server", "invalid", "list"],
    ];
    for args in commands {
        let help = run(root.path(), &cfg, &[args[0], "--help"]);
        assert_eq!(help.status.code(), Some(0), "{args:?}: {}", stderr(&help));
        let mut invalid = args.to_vec();
        invalid.push("--no-such-option");
        let usage = run(root.path(), &cfg, &invalid);
        assert_eq!(usage.status.code(), Some(2), "{args:?}: {}", stderr(&usage));
        let failure = run(root.path(), &cfg, args);
        assert_eq!(
            failure.status.code(),
            Some(1),
            "{args:?}: {}",
            stderr(&failure)
        );
        assert!(!failure.stderr.is_empty(), "{args:?}");
    }
}

#[test]
fn exit_codes_for_every_queue_operation() {
    let root = tempfile::tempdir().unwrap();
    let cfg = root.path().join("unused.toml");
    let operations: &[&[&str]] = &[
        &["add", "missing.3mf", "--printer", "demo"],
        &["list"],
        &["remove", "entry"],
        &["move", "entry", "0"],
        &["proposals"],
        &["dispatch", "entry", "--printer", "demo"],
    ];
    for args in operations {
        let mut command = vec!["queue", "--server", "invalid"];
        command.extend_from_slice(args);
        let failure = run(root.path(), &cfg, &command);
        assert_eq!(
            failure.status.code(),
            Some(1),
            "{args:?}: {}",
            stderr(&failure)
        );
        command.push("--no-such-option");
        assert_eq!(
            run(root.path(), &cfg, &command).status.code(),
            Some(2),
            "{args:?}"
        );
        let help = run(root.path(), &cfg, &["queue", args[0], "--help"]);
        assert_eq!(help.status.code(), Some(0), "{args:?}: {}", stderr(&help));
    }
}

#[test]
fn exit_code_one_for_storage_errors_across_commands() {
    let commands: &[&[&str]] = &[
        &["history"],
        &["printers"],
        &["print", "part.3mf", "--printer", "demo"],
        &["status", "missing"],
        &["cancel", "missing"],
        &["stop", "demo"],
        &["clear", "demo"],
        &["pause", "demo"],
        &["resume", "demo"],
        &["serve"],
    ];
    for backend in ["simulated", "printers"] {
        let root = tempfile::tempdir().unwrap();
        let cfg = config(root.path(), &format!("[backend]\nkind = \"{backend}\"\n"));
        std::fs::write(root.path().join("data"), b"keep").unwrap();
        for args in commands {
            // Stop on a real printer needs no saved files, so it goes on to look for the printer.
            let message = if backend == "printers" && args.first() == Some(&"stop") {
                "Printer or job not found. Check its id."
            } else {
                "Cannot use the private data folder."
            };
            refused(run(root.path(), &cfg, args), message);
        }
    }
}

#[test]
fn exit_codes_for_refusals_and_offline_reports() {
    let root = tempfile::tempdir().unwrap();
    let cfg = simulated(root.path(), &format!("{PRINTER}offline = true\n"));
    // Listing an offline printer is a successful observation, not a failed action.
    let listing = run(root.path(), &cfg, &["printers", "--json"]);
    assert_eq!(listing.status.code(), Some(0), "{}", stderr(&listing));
    for args in [
        vec!["check", "missing"],
        vec!["status", "missing"],
        vec!["cancel", "missing", "--yes"],
        vec!["stop", "demo", "--yes"],
        vec!["clear", "demo"],
        vec!["pause", "demo", "--yes"],
        vec!["resume", "demo", "--yes"],
        vec!["print", "part.stl", "--printer", "demo"],
        vec!["fingerprint", "demo"],
        vec!["history", "--summary", "--limit", "1"],
    ] {
        let failure = run(root.path(), &cfg, &args);
        assert_eq!(
            failure.status.code(),
            Some(1),
            "{args:?}: {}",
            stderr(&failure)
        );
    }
}

/// Each refusal happens before backend construction, including when a valid
/// printer precedes the broken entry.
#[test]
fn config_mistakes_name_printer_field_and_fix() {
    let root = tempfile::tempdir().unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap();
    let secret = "synthetic-private-credential";
    let base = format!(
        "[backend]\nkind='printers'\n[[printers]]\nid='watch'\nname='Watch'\nmodel='Synthetic'\nkind='elegoo-sdcp'\nprofile='resin'\nhost='127.0.0.1'\nport={}\n[[printers]]\nid='demo'\nname='Demo'\nmodel='Synthetic'\napi_key='{secret}'\n",
        address.port()
    );
    let kinds = "prusalink, octoprint, moonraker, snapmaker-u1, snapmaker-2, snapmaker-j1, duet, duet-sbc, repetier, bambu, elegoo-sdcp";
    let cases = [
        ("missing_required", base.replace("name='Demo'\n", ""), "Printer demo: missing name. Add name as a string.".to_string()),
        ("wrong_type", base.replace("name='Demo'", "name=42"), "Printer demo: name has the wrong type. Use a string.".into()),
        ("unknown_field", format!("{base}mistyped=true\n"), "Printer demo: unknown field mistyped. Remove this setting; see docs/print.md.".into()),
        ("unknown_kind", format!("{base}kind='{secret}'\n"), format!("Printer demo: kind is missing or not supported yet. Set kind to one of: {kinds}.")),
        ("duplicate_id", base.replace("id='demo'", "id='watch'"), "Printer watch: duplicate id. Give each printer a unique id.".into()),
        ("bad_address", format!("{base}kind='elegoo-sdcp'\nhost='http://{secret}/'\n"), "Printer demo: host is not a hostname or IP address. Set it without a scheme, path, or port.".into()),
        ("bad_port", format!("{base}kind='elegoo-sdcp'\nport=0\n"), "Printer demo: port cannot be 0. Use an integer between 1 and 65535.".into()),
        ("port_out_of_range", format!("{base}port=65536\n"), "Printer demo: port has the wrong type. Use an integer between 1 and 65535.".into()),
        ("two_mistakes", base.replace("name='Demo'\n", "").replace("model='Synthetic'\napi_key", "model=42\napi_key"), "Printer demo: missing name. Add name as a string.".into()),
    ];
    for (name, text, message) in cases {
        let path = config(root.path(), &text);
        let out = run(root.path(), &path, &["printers"]);
        assert_eq!(out.status.code(), Some(1), "{name}");
        assert!(!stderr(&out).contains(secret), "{name}");
        refused(out, &message);
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock,
            "{name}"
        );
    }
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
            assert!(value.get("sent").is_none(), "{args:?}: {value}");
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
                && name.len() == "simulation-".len() + 16 + ".json".len()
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

#[cfg(unix)]
#[test]
fn interrupting_print_ends_everything_the_slicer_started() {
    let root = tempfile::tempdir().unwrap();
    let (ready, leaked) = (root.path().join("ready"), root.path().join("leaked"));
    let cfg = with_slicer(
        root.path(),
        &format!(
            "#!/bin/sh\n(sleep 3; : > '{}') &\n: > '{}'\nwait\n",
            leaked.display(),
            ready.display()
        ),
    );
    let part = root.path().join("part.3mf");
    model(&part);
    let child = cli(root.path(), &cfg)
        .args(["print", part.to_str().unwrap(), "--printer", "demo"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let begun = std::time::Instant::now();
    while !ready.exists() {
        assert!(begun.elapsed() < std::time::Duration::from_secs(30));
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    // Only Print gets the signal: the slicer is in a process group of its own.
    let pid = rustix::process::Pid::from_raw(i32::try_from(child.id()).unwrap()).unwrap();
    rustix::process::kill_process(pid, rustix::process::Signal::INT).unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(stderr(&out).contains("Preparation stopped. Prepare and review a new job."));
    assert!(!stderr(&out)
        .lines()
        .any(|line| line == "Nothing was sent to the printer."));
    // The shell grandchild uses its own three-second clock. Wait past that
    // boundary to detect a leaked process; Tokio time cannot drive another process.
    std::thread::sleep(std::time::Duration::from_secs(4));
    assert!(!leaked.exists());
}

#[test]
fn a_lock_file_left_by_a_killed_process_keeps_nobody_out() {
    let root = tempfile::tempdir().unwrap();
    let cfg = simulated(root.path(), PRINTER);
    let initial = run(root.path(), &cfg, &["history"]);
    assert!(initial.status.success(), "{}", stderr(&initial));
    let data = root.path().join("data");
    let state = std::fs::read_dir(&data)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.to_string_lossy().ends_with(".safety.json"))
        .unwrap();
    let lock = PathBuf::from(state.to_string_lossy().replace(".safety.json", ".lock"));
    for path in [&lock, &data.join("serve.lock")] {
        std::fs::write(path, b"").unwrap();
    }
    let out = run(root.path(), &cfg, &["history"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(!lock.exists());
    // The service gets past its own leftover lock too, and then finds the port taken.
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = taken.local_addr().unwrap().to_string();
    let out = run(root.path(), &cfg, &["serve", "--listen", &address]);
    assert!(
        stderr(&out).contains(&format!("Cannot listen on {address}")),
        "{}",
        stderr(&out)
    );
}

// /dev/full returns ENOSPC without filling a filesystem or needing privileges.
#[cfg(target_os = "linux")]
#[test]
fn full_disk_after_stop_returns_one_and_preserves_the_action_result() {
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
                && name.len() == "simulation-".len() + 16 + ".json".len()
        })
        .unwrap();
    let before = std::fs::read(&saved).unwrap();
    std::os::unix::fs::symlink("/dev/full", saved.with_extension("new")).unwrap();
    let out = run(root.path(), &cfg, &["stop", "demo", "--yes"]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let value: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(value["state"], "idle");
    assert!(stderr(&out).contains("Cannot save simulated jobs."));
    assert_eq!(std::fs::read(saved).unwrap(), before);
}

#[test]
fn version_exits_zero_without_loading_config() {
    let root = tempfile::tempdir().unwrap();
    let out = run(
        root.path(),
        &root.path().join("missing.toml"),
        &["--version"],
    );
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(String::from_utf8_lossy(&out.stdout).starts_with("dutchman-print "));
}

#[test]
fn clear_healthy_simulated_printer_exits_zero() {
    let root = tempfile::tempdir().unwrap();
    let cfg = simulated(root.path(), PRINTER);
    let out = run(root.path(), &cfg, &["clear", "demo"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(String::from_utf8_lossy(&out.stdout)
        .contains("Clearance is only kept by a running server."));
}

/// Exercise the real CLI and slicer boundary, rather than the estimate formatter alone.
#[cfg(unix)]
#[test]
fn estimate_text_matches_json_for_prepare_print_and_status() {
    for (case, comments, expected, line) in [
        (
            "missing",
            "; no estimates",
            serde_json::json!({}),
            "Estimate: unavailable seconds, unavailable mm filament, unavailable g, unavailable layers.",
        ),
        (
            "zero",
            "; TIME:0\n; filament used [mm] = 0\n; filament used [g] = 0\n; total layers count = 0",
            serde_json::json!({"seconds": 0, "filament_mm": 0.0, "filament_g": 0.0, "layers": 0}),
            "Estimate: 0 seconds, 0 mm filament, 0 g, 0 layers.",
        ),
        (
            "large",
            "; TIME:18446744073709551615\n; filament used [mm] = 1000000000000\n; filament used [g] = 1000000000\n; total layers count = 4294967295",
            serde_json::json!({"seconds": u64::MAX, "filament_mm": 1e12, "filament_g": 1e9, "layers": u32::MAX}),
            "Estimate: 18446744073709551615 seconds, 1000000000000 mm filament, 1000000000 g, 4294967295 layers.",
        ),
        (
            "normal fractional",
            "; estimated printing time (normal mode) = 1h 2m 3s\n; filament used [mm] = 1234.567\n; filament used [g] = 4.125\n; total layers count = 42",
            serde_json::json!({"seconds": 3723, "filament_mm": 1234.567, "filament_g": 4.125, "layers": 42}),
            "Estimate: 3723 seconds, 1234.567 mm filament, 4.125 g, 42 layers.",
        ),
    ] {
        let root = tempfile::tempdir().unwrap();
        let cfg = sliced(root.path(), comments);
        let part = root.path().join("part.3mf");
        model(&part);
        let file = part.to_str().unwrap();
        let preparation = json(run(root.path(), &cfg, &["check", "demo", "--prepare", file, "--json"]));
        assert_eq!(preparation["estimate"], expected, "{case}");
        let out = run(root.path(), &cfg, &["check", "demo", "--prepare", file]);
        assert!(out.status.success(), "{case}: {}", stderr(&out));
        let text = String::from_utf8(out.stdout).unwrap();
        assert!(text.contains(&format!("Preparation only; estimate present: {}. Nothing uploaded or started.", case != "missing")), "{case}: {text}");
        for bad in ["null", "NaN"] {
            assert!(!text.contains(bad), "{case}: {text}");
        }
        let machine = json(run(root.path(), &cfg, &["print", file, "--printer", "demo", "--json"]));
        assert_eq!(machine["estimate"], expected, "{case}");
        assert_eq!(machine["state"], "ready", "{case}");
        let status = json(run(root.path(), &cfg, &["status", machine["id"].as_str().unwrap()]));
        assert_eq!(status["estimate"], expected, "{case}");
        assert_eq!(status["state"], "ready", "{case}");
        // Explicit acknowledgements start only the synthetic printer.
        let out = run(root.path(), &cfg, &["print", file, "--printer", "demo", "--bed-clear", "--yes"]);
        assert_eq!(stderr(&out).lines().filter(|s| s.starts_with("Estimate:")).collect::<Vec<_>>(), [line], "{case}");
        let started = json(out);
        assert_eq!(started["estimate"], expected, "{case}");
        let status = json(run(root.path(), &cfg, &["status", started["id"].as_str().unwrap()]));
        assert_eq!(status["estimate"], expected, "{case}");
    }
}

#[test]
fn terminal_history_labels_are_escaped_without_changing_json() {
    let root = tempfile::tempdir().unwrap();
    let cfg = simulated(root.path(), PRINTER);
    let data = root.path().join("data");
    std::fs::create_dir(&data).unwrap();
    let hostile = "job\u{1b}]0;title\u{7}\r\nforged\t\u{85}";
    let record = serde_json::json!({
        "printer":"demo", "printer_kind":"simulated", "job_name":hostile,
        "file_name":hostile, "outcome":"done", "ended_at":"2026-01-01T00:00:00Z"
    });
    std::fs::write(data.join("history.jsonl"), format!("{record}\n")).unwrap();
    let out = run(root.path(), &cfg, &["history"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let text = String::from_utf8(out.stdout).unwrap();
    assert_eq!(text.lines().count(), 1, "{text:?}");
    assert!(text.chars().all(|c| !c.is_control() || c == '\n'));
    let out = run(root.path(), &cfg, &["history", "--json"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let value: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(value[0]["job_name"], hostile);
    assert_eq!(value[0]["file_name"], hostile);
}

#[test]
fn terminal_slicer_diagnostics_keep_only_line_breaks() {
    let root = tempfile::tempdir().unwrap();
    let cfg = config(root.path(), &format!(
        "[backend]\nkind = \"simulated\"\nslice = true\n[slicer]\nkind = \"prusaslicer\"\npath = '{}'\n{PRINTER}",
        env!("CARGO_BIN_EXE_dutchman-fake-slicer").replace('\\', "/")
    ));
    let part = root.path().join("part.3mf");
    model(&part);
    let out = cli(root.path(), &cfg)
        .args(["check", "demo", "--prepare"])
        .arg(&part)
        .env(
            "DUTCHMAN_FAKE_TERMINAL_DIAGNOSTIC",
            "slicer\u{1b}[31m\nforged\tline\r\u{85}",
        )
        .output()
        .unwrap();
    assert!(!out.status.success());
    let text = stderr(&out);
    assert!(text.contains("slicer"), "{text:?}");
    assert!(
        text.contains("forged"),
        "Slicer must actually run: {text:?}"
    );
    assert!(text.chars().all(|c| !c.is_control() || c == '\n'));
}

// Windows forbids control characters in filenames; exercise those on Unix only.
#[cfg(unix)]
#[test]
fn terminal_status_of_synthetic_3mf_job_keeps_json_valid() {
    let root = tempfile::tempdir().unwrap();
    let cfg = simulated(root.path(), PRINTER);
    let part = root.path().join("part\u{1b}[31m\nforged\t.3mf");
    model(&part);
    let out = cli(root.path(), &cfg)
        .arg("print")
        .arg(&part)
        .args(["--printer", "demo", "--bed-clear", "--yes", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let job: Value = serde_json::from_slice(&out.stdout).unwrap();
    let id = job["id"].as_str().unwrap();
    let status = run(root.path(), &cfg, &["status", id]);
    assert!(status.status.success(), "{}", stderr(&status));
    let value: Value = serde_json::from_slice(&status.stdout).unwrap();
    assert_eq!(value["id"], id);
    for bytes in [&out.stdout, &out.stderr, &status.stdout, &status.stderr] {
        let text = String::from_utf8_lossy(bytes);
        assert!(
            text.chars().all(|c| !c.is_control() || c == '\n'),
            "{text:?}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminal_check_handles_hostile_synthetic_printer_detail() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let hostile = "fault\u{1b}[2J\r\nforged\t\u{85}";
    let app = axum::Router::new().fallback(move || async move {
        axum::Json(serde_json::json!({"result": {
            "klippy_connected": false, "klippy_state": hostile,
            "state_message": hostile
        }}))
    });
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let root = tempfile::tempdir().unwrap();
    let cfg = config(root.path(), &format!(
        "[backend]\nkind = \"printers\"\n[slicer]\nkind = \"prusaslicer\"\n[[printers]]\nprinter_profile = \"Machine\"\nprint_profile = \"Draft\"\nfilament_profile = \"PLA\"\nid = \"demo\"\nname = \"Synthetic\"\nmodel = \"Synthetic\"\nkind = \"moonraker\"\nurl = \"http://{address}\"\n"
    ));
    for json in [false, true] {
        let mut command = cli(root.path(), &cfg);
        command.args(["check", "demo"]);
        if json {
            command.arg("--json");
        }
        let out = tokio::task::spawn_blocking(move || command.output().unwrap())
            .await
            .unwrap();
        assert!(out.status.success(), "{}", stderr(&out));
        if json {
            let _: Value = serde_json::from_slice(&out.stdout).unwrap();
        }
        for bytes in [&out.stdout, &out.stderr] {
            assert!(String::from_utf8_lossy(bytes)
                .chars()
                .all(|c| !c.is_control() || c == '\n'));
        }
    }
    server.abort();
}

#[test]
fn printer_text_explains_bed_check_after_restart() {
    let root = tempfile::tempdir().unwrap();
    let cfg = simulated(root.path(), PRINTER);
    prepared(root.path(), &cfg);
    let out = run(root.path(), &cfg, &["printers"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(String::from_utf8_lossy(&out.stdout).contains(
        "Bed check needed: The service restarted. Check the bed, then confirm it is clear."
    ));
    let reports = json(run(root.path(), &cfg, &["printers", "--json"]));
    assert_eq!(
        reports[0]["needs_clearing_reason"],
        "The service restarted. Check the bed, then confirm it is clear."
    );
}

#[cfg(unix)]
#[path = "helpers/controls.rs"]
mod controls;
#[cfg(unix)]
#[path = "helpers/ipv6.rs"]
mod ipv6;
#[cfg(unix)]
#[path = "helpers/moonraker.rs"]
mod stop_printer;

/// A busy CLI state lock must select the live fallback without losing the send budget.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_with_held_cli_lock_keeps_deadline_and_success_receipt() {
    use std::hash::{Hash as _, Hasher as _};
    use std::time::{Duration, Instant};
    for slow in [true, false] {
        let fake = stop_printer::Fake::new().await;
        {
            let mut machine = fake.shared.machine.lock().await;
            machine.state = "printing".into();
            machine.name = "external.gcode".into();
            machine.id = Some("syntheticjob".into());
            // Issue and consume each read status; the next read belongs to Stop.
            machine.slow_after_status_reads = slow.then_some(2);
        }
        let root = tempfile::tempdir().unwrap();
        let cfg = config(root.path(), &format!(
            "[backend]\nkind='printers'\n[slicer]\nkind='prusaslicer'\n[[printers]]\nid='demo'\nname='Synthetic'\nmodel='Synthetic'\nkind='moonraker'\napi_key='secret'\nurl='{}'\nprinter_profile='Machine'\nprint_profile='Draft'\nfilament_profile='PLA'\n", fake.url
        ));
        let data = root.path().join("data");
        dutchman_serve::prepare_data_dir(&data).unwrap();
        let mut hash = std::collections::hash_map::DefaultHasher::new();
        std::fs::canonicalize(&cfg).unwrap().hash(&mut hash);
        let lock_path = data.join(format!("simulation-{:016x}.printers.lock", hash.finish()));
        let held = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&lock_path)
            .unwrap();
        rustix::fs::flock(&held, rustix::fs::FlockOperation::NonBlockingLockExclusive).unwrap();
        let mut command = cli(root.path(), &cfg);
        command.args(["stop", "demo", "--yes"]);
        let began = Instant::now();
        let out = tokio::time::timeout(
            Duration::from_secs(30),
            tokio::task::spawn_blocking(move || command.output().unwrap()),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(began.elapsed() < Duration::from_secs(20));
        let receipts: Vec<_> = std::fs::read_dir(&data)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("stop-")
                    && path.extension().is_some_and(|ext| ext == "json")
            })
            .collect();
        let machine = fake.shared.machine.lock().await;
        let sends = machine
            .records
            .iter()
            .filter(|(method, path, _)| method == "POST" && path == "/printer/print/cancel")
            .count();
        // This deadline belongs to the CLI subprocess and cannot use paused time.
        if slow {
            assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
            assert!(stderr(&out).contains("Nothing was sent because the printer could not take it within four seconds. Read fresh status and confirm again."), "{}", stderr(&out));
            assert!(began.elapsed() >= Duration::from_secs(4));
            assert_eq!(sends, 0);
            assert!(receipts.is_empty());
        } else {
            assert!(out.status.success(), "{}", stderr(&out));
            assert_eq!(sends, 1);
            assert_eq!(receipts.len(), 1);
            let receipt: Value =
                serde_json::from_slice(&std::fs::read(&receipts[0]).unwrap()).unwrap();
            assert_eq!(receipt["name"], "external.gcode");
        }
        assert!(lock_path.exists());
        drop(held);
    }
}

// These cases exercise OS process locks, rather than a mutex held by the test.
#[cfg(unix)]
async fn competing_cli_fixture() -> (
    tempfile::TempDir,
    PathBuf,
    stop_printer::Fake,
    tokio::process::Child,
) {
    let fake = stop_printer::Fake::new().await;
    {
        let mut machine = fake.shared.machine.lock().await;
        machine.state = "printing".into();
        machine.name = "external.gcode".into();
        machine.id = Some("syntheticjob".into());
        machine.block = Some("/server/info".into());
    }
    let root = tempfile::tempdir().unwrap();
    let cfg = config(root.path(), &format!(
        "[backend]\nkind='printers'\n[slicer]\nkind='prusaslicer'\n[[printers]]\nid='demo'\nname='Synthetic'\nmodel='Synthetic'\nkind='moonraker'\napi_key='secret'\nurl='{}'\nprinter_profile='Machine'\nprint_profile='Draft'\nfilament_profile='PLA'\n", fake.url
    ));
    let mut command = cli(root.path(), &cfg);
    command
        .args(["pause", "demo", "--yes"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut command = tokio::process::Command::from(command);
    command.kill_on_drop(true);
    let child = command.spawn().unwrap();
    tokio::time::timeout(
        std::time::Duration::from_secs(30),
        fake.shared.entered.notified(),
    )
    .await
    .unwrap();
    (root, cfg, fake, child)
}

// A command-line process that waits on a printer gives up after its own four-second read
// limit, so a process could not be counted on to still hold the printer when Stop's four
// seconds end. The operating system's lock on the CLI state file is the same lock such a
// process holds, and the test keeps it for as long as it needs.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn binary_stop_and_cancel_refuse_while_another_process_holds_the_printer() {
    use std::hash::{Hash as _, Hasher as _};
    use std::time::{Duration, Instant};
    const DEADLINE: &str = "Nothing was sent because the printer could not take it within four seconds. Read fresh status and confirm again.";
    let fake = stop_printer::Fake::new().await;
    {
        let mut machine = fake.shared.machine.lock().await;
        machine.state = "printing".into();
        machine.name = "external.gcode".into();
        machine.id = Some("syntheticjob".into());
        // Stop's confirmation reads two statuses; the next read belongs to Stop's send,
        // which must give up within four seconds.
        machine.slow_after_status_reads = Some(2);
    }
    let root = tempfile::tempdir().unwrap();
    let cfg = config(root.path(), &format!(
        "[backend]\nkind='printers'\n[slicer]\nkind='prusaslicer'\n[[printers]]\nid='demo'\nname='Synthetic'\nmodel='Synthetic'\nkind='moonraker'\napi_key='secret'\nurl='{}'\nprinter_profile='Machine'\nprint_profile='Draft'\nfilament_profile='PLA'\n", fake.url
    ));
    let data = root.path().join("data");
    dutchman_serve::prepare_data_dir(&data).unwrap();
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    std::fs::canonicalize(&cfg).unwrap().hash(&mut hash);
    let held = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(data.join(format!("simulation-{:016x}.printers.lock", hash.finish())))
        .unwrap();
    rustix::fs::flock(&held, rustix::fs::FlockOperation::NonBlockingLockExclusive).unwrap();
    for (action, target, message) in [
        ("stop", "demo", DEADLINE),
        (
            "cancel",
            "syntheticjob",
            "Another CLI command is using these printers. Wait for it to finish.",
        ),
    ] {
        let mut command = tokio::process::Command::from(cli(root.path(), &cfg));
        command.args([action, target, "--yes"]).kill_on_drop(true);
        let began = Instant::now();
        let out = tokio::time::timeout(Duration::from_secs(30), command.output())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
        let value: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(value["error"], message);
        let suffix = if value["sent"] == false && message != DEADLINE {
            "\nNothing was sent to the printer."
        } else {
            ""
        };
        assert!(
            stderr(&out)
                .trim_end()
                .ends_with(&format!("dutchman-print: {message}{suffix}")),
            "{}",
            stderr(&out)
        );
        // The competing CLI owns this four-second deadline on its real clock.
        if action == "stop" {
            assert!(began.elapsed() >= Duration::from_secs(4));
        }
    }
    // Ask for history only after the owner is gone.
    drop(held);
    fake.shared.machine.lock().await.slow_after_status_reads = None;
    let mut command = tokio::process::Command::from(cli(root.path(), &cfg));
    command.args(["history", "--json"]).kill_on_drop(true);
    let out = tokio::time::timeout(Duration::from_secs(30), command.output())
        .await
        .unwrap()
        .unwrap();
    assert!(json(out).as_array().unwrap().is_empty());
    let machine = fake.shared.machine.lock().await;
    assert!(machine.records.iter().all(|(method, _, _)| method == "GET"));
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn binary_stop_sends_once_when_the_other_process_releases_within_the_budget() {
    use std::time::{Duration, Instant};
    let (root, cfg, fake, mut holder) = competing_cli_fixture().await;
    // Hold Stop's first read separately from the original process's read.
    fake.shared.machine.lock().await.block_info_read = Some(2);
    let mut command = tokio::process::Command::from(cli(root.path(), &cfg));
    command.args(["stop", "demo", "--yes"]).kill_on_drop(true);
    let began = Instant::now();
    let output = tokio::spawn(async move { command.output().await.unwrap() });
    tokio::time::timeout(Duration::from_secs(30), fake.shared.entered.notified())
        .await
        .unwrap();
    holder.kill().await.unwrap();
    holder.wait().await.unwrap();
    assert!(began.elapsed() < Duration::from_secs(4));
    // Both held handlers drain their requests before entering the wait; release both.
    fake.shared.release.notify_waiters();
    let out = tokio::time::timeout(Duration::from_secs(30), output)
        .await
        .unwrap()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let value: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(value.get("id").is_some(), "{value}");
    let machine = fake.shared.machine.lock().await;
    assert_eq!(
        machine
            .records
            .iter()
            .filter(|(method, path, _)| method == "POST" && path == "/printer/print/cancel")
            .count(),
        1
    );
    assert_eq!(
        machine
            .records
            .iter()
            .filter(|(method, _, _)| method != "GET")
            .count(),
        1
    );
}

fn documented_cli_errors() -> Vec<Value> {
    let guide = include_str!("../../../docs/print.md");
    let section = guide
        .split("JSON output has exactly one document")
        .nth(1)
        .unwrap()
        .split("`print` accepts")
        .next()
        .unwrap();
    section
        .split("```json\n")
        .skip(1)
        .map(|block| serde_json::from_str(block.split("```").next().unwrap()).unwrap())
        .collect()
}

// Unsupported Stop is refused before telemetry; no listener or printer is needed.
#[test]
fn json_not_sent_is_typed_and_keeps_message_and_exit_code() {
    let root = tempfile::tempdir().unwrap();
    let cfg = config(
        root.path(),
        "[backend]\nkind='printers'\n[[printers]]\nid='demo'\nname='Demo'\nmodel='Synthetic'\nkind='snapmaker-j1'\nhost='127.0.0.1'\n",
    );
    let message = "Snapmaker J1 and Artisan control is not supported yet. Use the touchscreen or Snapmaker Luban.";
    // Exercise both normal persistence and Stop's bypass of unusable storage.
    for blocked_storage in [false, true] {
        let data = root
            .path()
            .join(if blocked_storage { "blocked" } else { "normal" });
        if blocked_storage {
            std::fs::write(&data, b"keep").unwrap();
        }
        let out = Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
            .arg("--config")
            .arg(&cfg)
            .env_remove("DUTCHMAN_PRINT_PASSWORD")
            .stdin(Stdio::null())
            .arg("--data-dir")
            .arg(&data)
            .args(["stop", "demo", "--yes"])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
        assert_eq!(
            serde_json::from_slice::<Value>(&out.stdout).unwrap(),
            documented_cli_errors()[0],
        );
        assert_eq!(
            stderr(&out).trim(),
            format!("dutchman-print: {message}\nNothing was sent to the printer.")
        );
    }
}

#[test]
fn ordinary_backend_refusal_does_not_claim_nothing_was_sent() {
    let root = tempfile::tempdir().unwrap();
    let cfg = simulated(root.path(), &format!("{PRINTER}offline = true\n"));
    let out = run(root.path(), &cfg, &["stop", "demo", "--yes"]);
    assert_eq!(out.status.code(), Some(1));
    let value: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(value["error"].is_string());
    assert!(value.get("sent").is_none());
}

#[test]
fn not_sent_cli_controls_leave_no_history_receipt_or_queue() {
    for action in ["pause", "resume"] {
        let root = tempfile::tempdir().unwrap();
        let cfg = simulated(root.path(), PRINTER);
        let out = run(root.path(), &cfg, &[action, "demo", "--yes"]);
        assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
        let reply: Value = serde_json::from_slice(&out.stdout).unwrap();
        // An idle printer refuses the confirmation itself; the refusal never claims a send.
        assert!(reply["error"].is_string(), "{action}: {reply}");
        assert_ne!(reply["sent"], true, "{action}: {reply}");
        let data = root.path().join("data");
        assert!(!data.join("history.jsonl").exists(), "{action}");
        assert!(!data.join("queue.json").exists(), "{action}");
        if data.is_dir() {
            assert!(
                !std::fs::read_dir(&data).unwrap().any(|entry| entry
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with("stop-")),
                "{action}"
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminal_service_errors_and_summaries_are_bounded() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let hostile = format!("fault\u{1b}\t\r\u{85}\né{}", "é".repeat(40_000));
    let expected = dutchman_print::terminal_text(&hostile);
    let app = axum::Router::new().fallback(move |uri: axum::http::Uri| {
        let message = hostile.clone();
        async move {
            if uri.path().ends_with("/confirmations") {
                (
                    axum::http::StatusCode::OK,
                    axum::Json(serde_json::json!({
                        "id": "synthetic", "summary": message
                    })),
                )
            } else {
                (
                    axum::http::StatusCode::BAD_REQUEST,
                    axum::Json(serde_json::json!({"error": message})),
                )
            }
        }
    });
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let root = tempfile::tempdir().unwrap();
    let cfg = simulated(root.path(), PRINTER);
    let mut command = cli(root.path(), &cfg);
    command.args([
        "queue",
        "--server",
        &format!("http://{address}"),
        "dispatch",
        "synthetic",
        "--printer",
        "demo",
        "--bed-clear",
        "--yes",
    ]);
    let out = tokio::time::timeout(
        std::time::Duration::from_secs(60),
        tokio::task::spawn_blocking(move || command.output().unwrap()),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        stderr(&out),
        format!("{expected}\ndutchman-print: {expected}\n")
    );
    assert!(expected.len() <= dutchman_print::error_reply::MAX_BYTES - 64);
    assert!(expected.len() > 60_000);
    assert!(expected.chars().all(|ch| !ch.is_control() || ch == '\n'));
    server.abort();
}

#[test]
fn simulated_plain_control_refusals_identify_not_sent() {
    for action in ["pause", "resume"] {
        let root = tempfile::tempdir().unwrap();
        let cfg = simulated(root.path(), PRINTER);
        // An idle printer refuses the confirmation itself, which makes no delivery claim.
        let out = run(root.path(), &cfg, &[action, "demo", "--yes"]);
        assert_eq!(out.status.code(), Some(1));
        assert!(!stderr(&out).contains("Nothing was sent to the printer."));
        if action == "pause" {
            // A job Print did not start passes the confirmation, then the backend
            // refuses before anything is written.
            let external = simulated(root.path(), &format!("{PRINTER}external_job = 'Part'\n"));
            let out = run(root.path(), &external, &[action, "demo", "--yes"]);
            assert_eq!(out.status.code(), Some(1));
            assert!(stderr(&out)
                .lines()
                .any(|line| line == "Nothing was sent to the printer."));
        }
        let cfg = simulated(root.path(), &format!("{PRINTER}offline = true\n"));
        let out = run(root.path(), &cfg, &[action, "demo", "--yes"]);
        assert_eq!(out.status.code(), Some(1));
        assert!(!stderr(&out).contains("Nothing was sent to the printer."));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn documented_uncertain_cli_error_and_escaped_size_cap() {
    let examples = documented_cli_errors();
    assert_eq!(examples.len(), 2);
    assert!(examples[1]["error"].is_string());
    assert!(examples[1].get("sent").is_none());
    // Forward a synthetic uncertain backend reply, then an oversized reply with
    // escaping and multibyte characters, through the real queue CLI.
    for reply in [
        examples[1].clone(),
        serde_json::json!({"error": "\"\\\n\u{1f}é".repeat(20_000), "sent": false}),
    ] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let response = reply.clone();
        let app = axum::Router::new().fallback(move || {
            let response = response.clone();
            async move { (axum::http::StatusCode::BAD_REQUEST, axum::Json(response)) }
        });
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let root = tempfile::tempdir().unwrap();
        let cfg = simulated(root.path(), PRINTER);
        let mut command = cli(root.path(), &cfg);
        command.args(["queue", "--server", &format!("http://{address}"), "list"]);
        let out = tokio::time::timeout(
            std::time::Duration::from_secs(60),
            tokio::task::spawn_blocking(move || command.output().unwrap()),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
        let actual: Value = serde_json::from_slice(&out.stdout).unwrap();
        if reply.get("sent").is_none() {
            assert_eq!(actual, examples[1]);
        } else {
            assert_eq!(actual.as_object().unwrap().len(), 2);
            assert_eq!(actual["sent"], false);
            let prefix = actual["error"].as_str().unwrap();
            assert!(reply["error"].as_str().unwrap().starts_with(prefix));
            let encoded = serde_json::to_vec(&actual).unwrap();
            assert!(encoded.len() <= 65_536);
            assert!(encoded.len() > 65_400);
        }
        server.abort();
    }
}

#[test]
fn plain_cancel_distinguishes_ended_job_from_unavailable_backend() {
    let root = tempfile::tempdir().unwrap();
    let cfg = simulated(root.path(), PRINTER);
    let id = start(root.path(), &cfg);
    assert!(run(root.path(), &cfg, &["cancel", &id, "--yes"])
        .status
        .success());
    // An ended job is refused at the confirmation, before any backend call.
    let out = run(root.path(), &cfg, &["cancel", &id, "--yes"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out)
        .contains("This action is not possible now. Read fresh status and check bed clearance."));
    assert_ne!(
        serde_json::from_slice::<Value>(&out.stdout).unwrap()["sent"],
        true
    );
    let cfg = simulated(root.path(), &format!("{PRINTER}offline = true\n"));
    let out = run(root.path(), &cfg, &["cancel", &id, "--yes"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(!stderr(&out).contains("Nothing was sent to the printer."));
}

#[test]
fn plain_start_refusal_does_not_claim_known_delivery() {
    let root = tempfile::tempdir().unwrap();
    let cfg = simulated(root.path(), &format!("{PRINTER}fault = 'error'\n"));
    let part = root.path().join("part.3mf");
    model(&part);
    let out = cli(root.path(), &cfg)
        .arg("print")
        .arg(&part)
        .args(["--printer", "demo", "--bed-clear", "--yes"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(!stderr(&out).contains("Nothing was sent to the printer."));
}

#[test]
fn documented_argument_error_matches_binary() {
    let root = tempfile::tempdir().unwrap();
    let cfg = simulated(root.path(), PRINTER);
    let out = run(root.path(), &cfg, &["status"]);
    assert_eq!(out.status.code(), Some(2));
    let guide = include_str!("../../../docs/print.md");
    let example = guide
        .split("Invalid arguments return `")
        .nth(1)
        .unwrap()
        .split('`')
        .next()
        .unwrap();
    let expected: Value = serde_json::from_str(example).unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stdout).unwrap(),
        expected
    );
}

#[test]
fn simulated_external_control_scenario_reports_nothing_sent() {
    let root = tempfile::tempdir().unwrap();
    let cfg = simulated(root.path(), &format!("{PRINTER}external_job = 'Part'\n"));
    // A running job Print did not start can be paused only on the printer: the backend
    // refuses before writing. Resume needs a paused job, so its confirmation refuses.
    let out = run(root.path(), &cfg, &["pause", "demo", "--yes"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("Nothing was sent to the printer."));
    let value: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(value["sent"], false);
    let out = run(root.path(), &cfg, &["resume", "demo", "--yes"]);
    assert_eq!(out.status.code(), Some(1));
    let value: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(value["error"].is_string(), "{value}");
    assert_ne!(value["sent"], true, "{value}");
}

#[test]
fn simulated_external_stop_scenario_requires_confirmation_and_reports_idle() {
    let root = tempfile::tempdir().unwrap();
    let cfg = simulated(root.path(), &format!("{PRINTER}external_job = 'Part'\n"));
    let out = run(root.path(), &cfg, &["stop", "demo", "--yes"]);
    assert!(stderr(&out).contains("Stop printing 'Part' on Demo"));
    assert_eq!(json(out)["state"], "idle");
}

// Pin process codes independently of error wording and the success-only JSON helper.
#[test]
fn control_delivery_outcomes_share_failure_code() {
    let root = tempfile::tempdir().unwrap();
    let cfg = simulated(root.path(), &format!("{PRINTER}pause_uncertain = true\n"));
    let id = start(root.path(), &cfg);
    let uncertain = run(root.path(), &cfg, &["pause", "demo", "--yes"]);
    assert_eq!(uncertain.status.code(), Some(1), "{}", stderr(&uncertain));
    let reply: Value = serde_json::from_slice(&uncertain.stdout).unwrap();
    assert_eq!(
        reply["error"],
        "The simulated pause outcome is uncertain. Read fresh status before another action."
    );
    assert!(reply.get("sent").is_none());

    let success = run(root.path(), &cfg, &["cancel", &id, "--yes"]);
    assert_eq!(success.status.code(), Some(0), "{}", stderr(&success));
    assert_eq!(
        serde_json::from_slice::<Value>(&success.stdout).unwrap()["state"],
        "cancelled"
    );

    let not_sent = run(root.path(), &cfg, &["pause", "demo", "--yes"]);
    assert_eq!(not_sent.status.code(), Some(1), "{}", stderr(&not_sent));
    // The ended job's printer is idle, so the confirmation refuses; that never claims a send.
    let reply: Value = serde_json::from_slice(&not_sent.stdout).unwrap();
    assert!(reply["error"].is_string(), "{reply}");
    assert_ne!(reply["sent"], true, "{reply}");
}

#[test]
fn simulated_uncertain_pause_scenario_keeps_stop_and_cancel_available() {
    for action in ["stop", "cancel"] {
        let root = tempfile::tempdir().unwrap();
        let cfg = simulated(root.path(), &format!("{PRINTER}pause_uncertain = true\n"));
        let id = start(root.path(), &cfg);
        let out = run(root.path(), &cfg, &["pause", "demo", "--yes"]);
        assert_eq!(out.status.code(), Some(1));
        assert!(!stderr(&out).contains("Nothing was sent to the printer."));
        let value: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(
            value["error"],
            "The simulated pause outcome is uncertain. Read fresh status before another action."
        );
        assert!(value.get("sent").is_none());
        assert_eq!(state(root.path(), &cfg, &id), "printing");
        let target = if action == "stop" { "demo" } else { &id };
        let outcome = json(run(root.path(), &cfg, &[action, target, "--yes"]));
        assert_eq!(
            outcome["state"],
            if action == "stop" {
                "idle"
            } else {
                "cancelled"
            }
        );
        assert_eq!(state(root.path(), &cfg, &id), "cancelled");
    }
}

#[test]
fn snapmaker_plain_controls_report_not_sent_without_connecting() {
    for kind in ["snapmaker-2", "snapmaker-j1"] {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let root = tempfile::tempdir().unwrap();
        let cfg = config(root.path(), &format!(
            "[backend]\nkind='printers'\nslice=false\n{PRINTER}kind='{kind}'\nhost='127.0.0.1'\nport={}\n",
            listener.local_addr().unwrap().port()
        ));
        for action in ["stop", "pause", "resume"] {
            let out = run(root.path(), &cfg, &[action, "demo", "--yes"]);
            assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
            assert!(
                stderr(&out).contains("control is not supported yet"),
                "{}",
                stderr(&out)
            );
            assert!(
                stderr(&out)
                    .lines()
                    .any(|line| line == "Nothing was sent to the printer."),
                "{}",
                stderr(&out)
            );
            assert_eq!(
                listener.accept().unwrap_err().kind(),
                std::io::ErrorKind::WouldBlock
            );
        }
    }
}

#[test]
fn tracked_job_report_uses_glossary_labels_and_preserves_json_codes() {
    let root = tempfile::tempdir().unwrap();
    let cfg = simulated(root.path(), PRINTER);
    let id = prepared(root.path(), &cfg);
    let saved = std::fs::read_dir(root.path().join("data"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("simulation-")
                && path.extension().is_some_and(|ext| ext == "json")
                // The safety state sits beside the job state; only the jobs file holds the id.
                && std::fs::read(path)
                    .ok()
                    .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                    .is_some_and(|value| value.get(&id).and_then(|v| v.get("job")).is_some())
        })
        .unwrap();
    let original: Value = serde_json::from_slice(&std::fs::read(&saved).unwrap()).unwrap();
    for (code, label) in [
        ("ready", "ready"),
        ("printing", "printing"),
        ("paused", "paused"),
        ("done", "done"),
        ("cancelled", "cancelled"),
        ("failed", "failed"),
        ("ended", "unresolved"),
    ] {
        let mut stored = original.clone();
        stored[&id]["job"]["state"] = code.into();
        stored[&id]["job"]["estimate"]["seconds"] = 86400.into();
        stored[&id]["since"] = Value::Null;
        private(&saved, &serde_json::to_string(&stored).unwrap());
        let text = json(run(root.path(), &cfg, &["status", &id]));
        let machine = json(run(root.path(), &cfg, &["status", &id, "--json"]));
        assert_eq!(text["state"], label, "text {code}");
        assert_eq!(machine["state"], code, "machine {code}");
        let persisted: Value = serde_json::from_slice(&std::fs::read(&saved).unwrap()).unwrap();
        assert_eq!(persisted[&id]["job"]["state"], code, "persisted {code}");
    }
}

#[test]
fn farm_stop_script_command_and_json_match_binary() {
    let guide = include_str!("../../../docs/farm.md");
    let command = guide
        .split("reply=$(dutchman-print ")
        .nth(1)
        .unwrap()
        .split(')')
        .next()
        .unwrap();
    assert!(guide.contains("[ \"$code\" -eq 1 ]"));
    assert!(guide.contains("[ \"$code\" -eq 2 ]"));
    assert!(guide.contains("type == \"object\" and .sent == false"));
    assert!(guide.contains("Errors use `error`"));
    let args: Vec<_> = command.split_whitespace().collect();
    assert_eq!(args, ["--config", "config.toml", "stop", "mini", "--yes"]);
    for scenario in ["not_sent", "unknown", "success"] {
        let root = tempfile::tempdir().unwrap();
        let cfg = match scenario {
            "not_sent" => config(
                root.path(),
                "[backend]\nkind='printers'\n[[printers]]\nid='demo'\nname='Demo'\nmodel='Synthetic'\nkind='snapmaker-j1'\nhost='127.0.0.1'\n",
            ),
            "unknown" => simulated(root.path(), &format!("{PRINTER}offline = true\n")),
            _ => simulated(root.path(), &format!("{PRINTER}external_job = 'Part'\n")),
        };
        let out = Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
            .args(args.iter().map(|arg| match *arg {
                "config.toml" => cfg.as_os_str(),
                "mini" => std::ffi::OsStr::new("demo"),
                other => std::ffi::OsStr::new(other),
            }))
            .arg("--data-dir")
            .arg(root.path().join("data"))
            .env_remove("DUTCHMAN_PRINT_PASSWORD")
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let value: Value = serde_json::from_slice(&out.stdout).unwrap();
        if scenario == "success" {
            assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
            assert_eq!(value["state"], "idle");
        } else {
            assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
            assert!(value["error"].is_string());
            if scenario == "not_sent" {
                assert_eq!(value["sent"], false);
            } else {
                assert!(value.get("sent").is_none());
            }
        }
    }
}

#[test]
fn argument_errors_exit_two_before_loading_config() {
    let root = tempfile::tempdir().unwrap();
    let cfg = root.path().join("missing.toml");
    let cases: &[&[&str]] = &[
        &["no-such-command"],
        &["--no-such-option"],
        &["print"],
        &["serve", "--confirmation-seconds", "not-a-number"],
    ];
    for args in cases {
        let out = run(root.path(), &cfg, args);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {}", stderr(&out));
        assert!(!out.stderr.is_empty(), "{args:?}");
        // Commands whose output is always JSON also give the documented error document.
        if args == &["print"] {
            let value: Value = serde_json::from_slice(&out.stdout).unwrap();
            assert_eq!(
                value,
                serde_json::json!({"error": "Invalid command arguments. Read stderr for usage."}),
                "{args:?}"
            );
        } else {
            assert!(out.stdout.is_empty(), "{args:?}");
        }
    }
}
