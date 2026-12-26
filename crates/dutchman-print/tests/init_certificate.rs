//! `init --read-certificate` against a synthetic TLS printer on loopback. The printer records
//! every byte it receives after the handshake; reading a certificate must send none.
#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

use std::io::Read as _;
use std::net::TcpListener;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use dutchman_print::config::Config;

const SECRET: &str = "init-certificate-secret-91c4";

/// Shows one certificate per connection, repeating the last one.
struct Printer {
    port: String,
    /// SHA-256 of each certificate, in the order shown.
    hashes: Vec<String>,
    connections: Arc<AtomicUsize>,
    finished: Arc<AtomicUsize>,
    heard: Arc<Mutex<Vec<u8>>>,
}

impl Printer {
    fn new(certificates: usize) -> Self {
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let mut hashes = Vec::new();
        let mut configs = Vec::new();
        for _ in 0..certificates {
            let key = rcgen::generate_simple_self_signed(vec!["TESTSERIAL".into()]).unwrap();
            let der = key.cert.der().clone();
            hashes.push(sha256(der.as_ref()));
            let config = rustls::ServerConfig::builder_with_provider(provider.clone())
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_no_client_auth()
                .with_single_cert(
                    vec![der],
                    rustls::pki_types::PrivatePkcs8KeyDer::from(key.signing_key.serialize_der())
                        .into(),
                )
                .unwrap();
            configs.push(Arc::new(config));
        }
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let printer = Self {
            port: listener.local_addr().unwrap().port().to_string(),
            hashes,
            connections: Arc::default(),
            finished: Arc::default(),
            heard: Arc::default(),
        };
        let (connections, finished, heard) = (
            printer.connections.clone(),
            printer.finished.clone(),
            printer.heard.clone(),
        );
        // Ends with the test process.
        std::thread::spawn(move || {
            for socket in listener.incoming() {
                let n = connections.fetch_add(1, Ordering::SeqCst);
                let config = configs[n.min(configs.len() - 1)].clone();
                let session = rustls::ServerConnection::new(config).unwrap();
                let socket = socket.unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(20)))
                    .unwrap();
                let mut bytes = Vec::new();
                // A client that closes early is an error here; what it sent is kept.
                let _ = rustls::StreamOwned::new(session, socket).read_to_end(&mut bytes);
                heard.lock().unwrap().extend(bytes);
                finished.fetch_add(1, Ordering::SeqCst);
            }
        });
        printer
    }

    /// Checks the number of connections, and that nothing followed any handshake.
    fn assert_only_read(&self, connections: usize) {
        assert_eq!(self.connections.load(Ordering::SeqCst), connections);
        let deadline = Instant::now() + Duration::from_secs(30);
        while self.finished.load(Ordering::SeqCst) < connections {
            assert!(Instant::now() < deadline, "a connection stayed open");
            std::thread::sleep(Duration::from_millis(5));
        }
        let heard = self.heard.lock().unwrap();
        assert!(heard.is_empty(), "{} bytes sent", heard.len());
    }
}

fn sha256(bytes: &[u8]) -> String {
    use sha2::Digest as _;
    sha2::Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn bambu<'a>(port: &'a str, path: &'a Path) -> Vec<&'a str> {
    vec![
        "--kind",
        "bambu",
        "--host",
        "127.0.0.1",
        "--port",
        port,
        "--serial",
        "TESTSERIAL",
        "--access-code",
        SECRET,
        "--id",
        "a1",
        "--output",
        path.to_str().unwrap(),
    ]
}

fn isolate(command: &mut Command, dir: &Path) {
    let home = dir.join("home");
    command
        .env_remove("DUTCHMAN_PRINT_CONFIG")
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", home.join("xdg"))
        .env("APPDATA", home.join("appdata"));
}

/// Runs `init` without a terminal, and checks that the access code is never shown.
fn init(dir: &Path, args: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_dutchman-print"));
    isolate(&mut command, dir);
    let out = command
        .arg("init")
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!text(&out.stdout).contains(SECRET));
    assert!(!text(&out.stderr).contains(SECRET));
    out
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn private_file(path: &Path, contents: &str) {
    std::fs::write(path, contents).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
}

const TWO_PRINTERS: &str = "# my farm\n[backend]\nkind = \"printers\"\n\n[slicers.orca]\nkind = \"orcaslicer\"\n\n\
    [[printers]]\nkind = \"elegoo-sdcp\"\nprofile = \"centauri\"\nid = \"one\"\nname = \"One\"\nmodel = \"m\"\nhost = \"127.0.0.1\"\n\n\
    [[printers]]\nkind = \"snapmaker-2\"\nid = \"two\"\nname = \"Two\"\nmodel = \"m\"\nhost = \"127.0.0.1\" # last";

#[test]
fn a_matching_certificate_is_written_and_nothing_else_is_sent() {
    let printer = Printer::new(1);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let accepted = printer.hashes[0].to_uppercase();
    let mut args = bambu(&printer.port, &path);
    args.extend(["--read-certificate", "--accept-certificate", &accepted]);
    let out = init(dir.path(), &args);
    assert!(out.status.success(), "{}", text(&out.stderr));
    let stdout = text(&out.stdout);
    assert!(stdout.contains("only read the printer's certificate"));
    assert!(!stdout.contains("fingerprint a1"), "{stdout}");
    let config = Config::load(&path).unwrap();
    assert_eq!(
        config.printers[0].cert_sha256.as_ref(),
        Some(&printer.hashes[0])
    );
    assert!(!config.printers[0].lan_control);
    printer.assert_only_read(2);
}

#[test]
fn a_missing_or_wrong_accepted_fingerprint_writes_nothing_and_shows_the_real_one() {
    let wrong = "0".repeat(64);
    for (accept, message) in [
        (None, "also needs --accept-certificate"),
        (Some(&wrong), "does not match --accept-certificate"),
    ] {
        let printer = Printer::new(1);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let mut args = bambu(&printer.port, &path);
        args.push("--read-certificate");
        if let Some(accept) = accept {
            args.extend(["--accept-certificate", accept]);
        }
        let out = init(dir.path(), &args);
        let error = text(&out.stderr);
        assert!(!out.status.success());
        for part in [
            message,
            "Nothing was written.",
            &format!("SHA-256: {}", printer.hashes[0]),
            "Subject: ",
            "Issuer: ",
            "Valid from: ",
            "Valid until: ",
            "Compare this fingerprint",
            "trusts whatever answered",
        ] {
            assert!(error.contains(part), "{part}: {error}");
        }
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        printer.assert_only_read(1);
    }
}

#[test]
fn a_certificate_that_changes_before_writing_is_refused() {
    let printer = Printer::new(2);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let mut args = bambu(&printer.port, &path);
    args.extend([
        "--read-certificate",
        "--accept-certificate",
        &printer.hashes[0],
    ]);
    let out = init(dir.path(), &args);
    let error = text(&out.stderr);
    assert!(!out.status.success());
    assert!(error.contains("certificate changed"), "{error}");
    assert!(error.contains(&printer.hashes[1]), "{error}");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    printer.assert_only_read(2);
}

#[test]
fn a_printer_that_is_off_leaves_no_file_and_names_the_later_command() {
    let port = {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port().to_string()
    };
    let hash = "0".repeat(64);
    let read = ["--read-certificate", "--accept-certificate", &hash];
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let mut args = bambu(&port, &path);
    args.extend(read);
    let out = init(dir.path(), &args);
    let error = text(&out.stderr);
    assert!(!out.status.success());
    for part in [
        "Cannot connect",
        "Nothing was written.",
        "printer is on",
        "dutchman-print fingerprint <id>",
    ] {
        assert!(error.contains(part), "{part}: {error}");
    }
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);

    private_file(&path, TWO_PRINTERS);
    args.push("--add");
    let out = init(dir.path(), &args);
    let error = text(&out.stderr);
    assert!(!out.status.success());
    assert!(
        error.contains("run init --add --read-certificate again"),
        "{error}"
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), TWO_PRINTERS);
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn add_puts_the_accepted_certificate_in_a_file_with_two_printers() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    private_file(&path, TWO_PRINTERS);

    let changing = Printer::new(2);
    let mut args = bambu(&changing.port, &path);
    args.extend(["--add", "--read-certificate", "--accept-certificate"]);
    args.push(&changing.hashes[0]);
    let out = init(dir.path(), &args);
    assert!(!out.status.success());
    assert!(text(&out.stderr).contains("certificate changed"));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), TWO_PRINTERS);
    changing.assert_only_read(2);

    let printer = Printer::new(1);
    let mut args = bambu(&printer.port, &path);
    args.extend(["--add", "--read-certificate", "--accept-certificate"]);
    args.push(&printer.hashes[0]);
    let out = init(dir.path(), &args);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(std::fs::read_to_string(&path)
        .unwrap()
        .starts_with(TWO_PRINTERS));
    let config = Config::load(&path).unwrap();
    let ids: Vec<_> = config.printers.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(ids, ["one", "two", "a1"]);
    assert_eq!(
        config.printers[2].cert_sha256.as_ref(),
        Some(&printer.hashes[0])
    );
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    printer.assert_only_read(2);
}

#[test]
fn flags_that_cannot_be_used_are_refused_without_contacting_anything() {
    let printer = Printer::new(1);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let hash = printer.hashes[0].as_str();
    let url = format!("http://127.0.0.1:{}", printer.port);
    let output = path.to_str().unwrap();
    let mut cases = vec![];
    for (kind, address) in [
        ("simulated", None),
        ("prusalink", Some(("--url", url.as_str()))),
        ("moonraker", Some(("--url", url.as_str()))),
        ("elegoo-sdcp", Some(("--host", "127.0.0.1"))),
        ("snapmaker-2", Some(("--host", "127.0.0.1"))),
    ] {
        for (flags, message) in [
            (
                vec!["--read-certificate"],
                "--read-certificate does not apply",
            ),
            (
                vec!["--accept-certificate", hash],
                "--accept-certificate does not apply",
            ),
        ] {
            let mut args = vec!["--kind", kind, "--output", output];
            args.extend(address.iter().flat_map(|(flag, value)| [*flag, *value]));
            args.extend(flags);
            cases.push((args, message));
        }
    }
    for (flags, message) in [
        (
            vec!["--read-certificate", "--cert-sha256", hash],
            "Use only one of",
        ),
        (
            vec!["--read-certificate", "--ca-file", "ca.pem"],
            "Use only one of",
        ),
        (
            vec!["--accept-certificate", hash],
            "together with --read-certificate",
        ),
        (
            vec!["--read-certificate", "--accept-certificate", "abc"],
            "64 hexadecimal",
        ),
    ] {
        let mut args = bambu(&printer.port, &path);
        args.extend(flags);
        cases.push((args, message));
    }
    for (args, message) in cases {
        let out = init(dir.path(), &args);
        let error = text(&out.stderr);
        assert!(!out.status.success(), "{message}");
        assert!(error.contains(message), "{message}: {error}");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }
    printer.assert_only_read(0);
}

#[cfg(unix)]
mod terminal {
    use super::*;

    const HAVE: &str = "leave empty if not): ";
    const READ: &str = "Read the certificate now? (yes or no) [no]: ";
    const TRUST: &str = "Trust this certificate? (yes or no) [no]: ";

    /// Types the access code and then `steps` into `init`; every other answer is a flag.
    fn run(dir: &Path, port: &str, path: &Path, steps: &[(&str, Option<&str>)]) -> Output {
        let mut all = vec![("LAN access code", Some(SECRET))];
        all.extend_from_slice(steps);
        let mut command = Command::new("python3");
        isolate(&mut command, dir);
        let mut args = bambu(port, path);
        let code = args.iter().position(|a| *a == "--access-code").unwrap();
        args.drain(code..code + 2);
        let out = command
            .args(["-I", "-c", include_str!("helpers/init_terminal.py")])
            .arg(serde_json::to_string(&all).unwrap())
            .args([env!("CARGO_BIN_EXE_dutchman-print"), "init"])
            .args(args)
            .args(["--name", "A1", "--model", "A1", "--printer-profile", "P"])
            .args(["--print-profile", "Q", "--filament-profile", "F"])
            .output()
            .unwrap();
        assert!(!text(&out.stdout).contains(SECRET));
        out
    }

    #[test]
    fn accepting_declining_and_waiting_until_later() {
        for (steps, accepted, connections) in [
            (
                vec![(HAVE, Some("")), (READ, Some("yes")), (TRUST, Some("yes"))],
                true,
                2,
            ),
            (
                vec![(HAVE, Some("")), (READ, Some("yes")), (TRUST, Some("no"))],
                false,
                1,
            ),
            (vec![(HAVE, Some("")), (READ, Some(""))], false, 0),
        ] {
            let printer = Printer::new(1);
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("config.toml");
            let out = run(dir.path(), &printer.port, &path, &steps);
            let shown = text(&out.stdout);
            assert!(out.status.success(), "{shown}\n{}", text(&out.stderr));
            assert_eq!(shown.contains(&printer.hashes[0]), connections > 0);
            assert_eq!(shown.contains("fingerprint a1"), !accepted, "{shown}");
            assert_eq!(
                shown.contains("only read the printer's certificate"),
                connections > 0,
                "{shown}"
            );
            let config = Config::load_for_fingerprint(&path, "a1").unwrap();
            assert_eq!(
                config.printers[0].cert_sha256,
                accepted.then(|| printer.hashes[0].clone())
            );
            printer.assert_only_read(connections);
        }
    }

    // The helper itself checks that the terminal's settings, echo included, are back.
    #[test]
    fn an_interrupt_before_accepting_leaves_no_file() {
        let printer = Printer::new(1);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let steps = [(HAVE, Some("")), (READ, Some("yes")), (TRUST, None)];
        let out = run(dir.path(), &printer.port, &path, &steps);
        let shown = text(&out.stdout);
        assert_eq!(
            out.status.code(),
            Some(130),
            "{shown}\n{}",
            text(&out.stderr)
        );
        assert!(shown.contains("Stopped. No file was written."), "{shown}");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        printer.assert_only_read(1);
    }
}
