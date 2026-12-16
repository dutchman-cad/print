//! Offline printer settings must not prevent the real service from becoming healthy.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::{
    io::{BufRead as _, Read as _, Write as _},
    net::{TcpListener, TcpStream},
    process::{Child, Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};

struct Service(Child);
impl Drop for Service {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn starts(kind: &str) {
    let dir = tempfile::tempdir().unwrap();
    // Choose an unused loopback port, then close it before launching the service.
    let reserved = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = reserved.local_addr().unwrap().port();
    drop(reserved);
    let url = format!("url='http://127.0.0.1:{port}'\n");
    let settings = match kind {
        "simulated" => String::new(),
        "bambu" => format!(
            "host='127.0.0.1'\nport={port}\nftps_port={port}\nserial='Synthetic'\naccess_code='synthetic'\ncert_sha256='{}'\n",
            "a".repeat(64)
        ),
        "elegoo-sdcp" => format!("host='127.0.0.1'\nport={port}\nprofile='resin'\n"),
        "snapmaker-2" | "snapmaker-j1" => format!("host='127.0.0.1'\nport={port}\n"),
        "prusalink" | "octoprint" => format!("{url}api_key='synthetic'\n"),
        "repetier" => format!("{url}api_key='synthetic'\nslug='demo'\n"),
        _ => url,
    };
    let backend = if kind == "simulated" {
        "simulated"
    } else {
        "printers"
    };
    let printer_kind = if kind == "simulated" {
        String::new()
    } else {
        format!("kind='{kind}'\n")
    };
    let monitoring = matches!(kind, "elegoo-sdcp" | "snapmaker-2" | "snapmaker-j1");
    let (slicer, profiles) = if monitoring {
        (String::new(), "")
    } else {
        (
            format!(
                "[slicer]\nkind='{}'\n",
                if kind == "bambu" {
                    "orcaslicer"
                } else {
                    "prusaslicer"
                }
            ),
            "printer_profile='Printer'\nprint_profile='Print'\nfilament_profile='Filament'\n",
        )
    };
    let text = format!(
        "[backend]\nkind='{backend}'\n{slicer}[[printers]]\nid='demo'\nname='Demo'\nmodel='Synthetic'\n{printer_kind}{settings}{profiles}"
    );
    dutchman_print::config::Config::from_text(&text, None).unwrap();
    let config = dir.path().join("config.toml");
    std::fs::write(&config, text).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let mut child = Service(
        Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
            .arg("--config")
            .arg(config)
            .args(["serve", "--listen", "127.0.0.1:0", "--data-dir"])
            .arg(dir.path().join("data"))
            .env("DUTCHMAN_PRINT_USER", "test")
            .env("DUTCHMAN_PRINT_PASSWORD", "synthetic-password")
            .env_remove("DUTCHMAN_PRINT_PUBLIC_ORIGIN")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let stderr = child.0.stderr.take().unwrap();
    let (tx, rx) = mpsc::channel();
    let reader = std::thread::spawn(move || {
        for line in std::io::BufReader::new(stderr).lines() {
            let Ok(line) = line else { break };
            // Keep draining even after the receiver goes away.
            let _ = tx.send(line);
        }
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut messages = Vec::new();
    let address = loop {
        let line = rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap_or_else(|error| {
                panic!("{kind}: no listening line within 10 seconds: {error}; {messages:?}")
            });
        if let Some(address) = line.strip_prefix("dutchman-print: listening on http://") {
            break address.to_owned();
        }
        messages.push(line);
    };
    let address: std::net::SocketAddr = address.parse().unwrap();
    assert_eq!(address.ip(), std::net::Ipv4Addr::LOCALHOST, "{kind}");
    let mut stream = TcpStream::connect_timeout(&address, Duration::from_secs(10)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    stream
        .set_write_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    write!(
        stream,
        "GET /healthz HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    assert!(
        response.starts_with("HTTP/1.1 200 OK\r\n"),
        "{kind}: {response}"
    );
    assert!(
        response.contains(r#""service":"dutchman-print""#),
        "{kind}: {response}"
    );
    assert!(
        child.0.try_wait().unwrap().is_none(),
        "{kind}: service exited"
    );
    #[cfg(unix)]
    assert!(Command::new("kill")
        .args(["-TERM", &child.0.id().to_string()])
        .status()
        .unwrap()
        .success());
    // Windows Child::kill is the portable process cleanup mechanism; Unix also
    // exercises the service's graceful SIGTERM shutdown and successful exit.
    #[cfg(not(unix))]
    child.0.kill().unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if let Some(status) = child.0.try_wait().unwrap() {
            #[cfg(unix)]
            assert!(status.success(), "{kind}: {status}");
            #[cfg(not(unix))]
            let _ = status;
            break;
        }
        assert!(Instant::now() < deadline, "{kind}: shutdown timed out");
        std::thread::sleep(Duration::from_millis(20));
    }
    reader.join().unwrap();
}

macro_rules! service_tests {
    ($($name:ident => $kind:literal),+ $(,)?) => { $(
        #[test]
        fn $name() { starts($kind); }
    )+ };
}
service_tests! {
    simulated => "simulated",
    moonraker => "moonraker",
    octoprint => "octoprint",
    prusalink => "prusalink",
    bambu => "bambu",
    duet => "duet",
    duet_sbc => "duet-sbc",
    repetier => "repetier",
    elegoo_sdcp => "elegoo-sdcp",
    snapmaker_2 => "snapmaker-2",
    snapmaker_j1 => "snapmaker-j1",
    snapmaker_u1 => "snapmaker-u1",
}
