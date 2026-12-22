//! Synthetic loopback peers retain their sockets without completing a response.
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
use dutchman_print::{
    backend::{Error, PrinterState},
    config::Printer,
};
use std::{
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::time::Instant;
#[path = "helpers/frozen_time.rs"]
mod frozen_time;

// Freeze only after the peer has consumed the request (and sent any partial reply).
// Socket I/O uses real time; only the deliberately silent response deadline advances.
async fn expire_after_request<T>(
    request: impl std::future::Future<Output = T>,
    reached: &tokio::sync::Notify,
    elapsed: Duration,
) -> T {
    tokio::pin!(request);
    tokio::select! {
        _ = reached.notified() => {}
        _ = &mut request => panic!("Request completed before the peer stalled"),
    }
    let _clock = frozen_time::FrozenTime::new();
    // Tokio rounds a timer up to its next millisecond tick. Advancing by exactly the
    // deadline can stop just short of it and leave the request to the 60-second watchdog.
    tokio::time::advance(elapsed + Duration::from_millis(2)).await;
    request.await
}

use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    task::JoinSet,
};

fn status_budget() -> Duration {
    Duration::from_secs(if cfg!(windows) { 12 } else { 6 })
}

async fn read(kind: &str, partial: bool) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let reached = Arc::new(AtomicBool::new(false));
    let stalled = Arc::new(tokio::sync::Notify::new());
    let signal = stalled.clone();
    let sent = reached.clone();
    let protocol = kind.to_owned();
    let server = tokio::spawn(async move {
        let mut peers = JoinSet::new();
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            let sent = sent.clone();
            let signal = signal.clone();
            let protocol = protocol.clone();
            peers.spawn(async move {
                let mut request = [0; 4096];
                assert!(socket.read(&mut request).await.unwrap() > 0);
                if partial {
                    let prefix: &[u8] = match protocol.as_str() {
                        // An incomplete TLS handshake record, before MQTT can start.
                        "bambu" => &[0x16, 0x03, 0x03, 0x00, 0x20, 0x02],
                        "snapmaker-j1" => &[0xaa, 0x55],
                        // Incomplete HTTP upgrade response for the WebSocket monitor.
                        "elegoo-sdcp" => b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n",
                        // Complete headers, half of the declared JSON body.
                        _ => b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 4\r\n\r\n{\"",
                    };
                    socket.write_all(prefix).await.unwrap();
                }
                sent.store(true, Ordering::SeqCst);
                signal.notify_one();
                std::future::pending::<()>().await;
                drop(socket);
            });
        }
    });
    // Aborting this owner also drops its JoinSet and every retained socket.
    struct Server(tokio::task::JoinHandle<()>);
    impl Drop for Server {
        fn drop(&mut self) {
            self.0.abort();
        }
    }
    let _server = Server(server);
    let mut p = Printer {
        kind: Some(kind.into()),
        id: "test".into(),
        name: "Test".into(),
        model: "Synthetic".into(),
        ..Default::default()
    };
    if matches!(
        kind,
        "bambu" | "elegoo-sdcp" | "snapmaker-2" | "snapmaker-j1"
    ) {
        p.host = Some("127.0.0.1".into());
        p.port = Some(port);
    } else {
        p.url = Some(format!("http://127.0.0.1:{port}"));
        if !matches!(kind, "duet" | "duet-sbc") {
            p.api_key = Some("synthetic".into());
        }
        if kind == "repetier" {
            p.slug = Some("test".into());
        }
    }
    if kind == "bambu" {
        p.serial = Some("SYNTHETIC".into());
        p.access_code = Some("synthetic".into());
        p.cert_sha256 = Some("0".repeat(64));
    }
    if kind == "elegoo-sdcp" {
        p.profile = Some("centauri".into());
    }
    if matches!(kind, "snapmaker-2" | "snapmaker-j1") {
        use dutchman_print::backend::Backend as _;
        let config = dutchman_print::config::Config {
            backend: dutchman_print::config::Backend {
                kind: "printers".into(),
                slice: false,
            },
            slicer: None,
            slicers: Default::default(),
            printers: vec![p.clone()],
        };
        let backend = dutchman_print::printers::Printers::new(config).unwrap();
        let expected = if kind == "snapmaker-2" {
            dutchman_print::snapmaker::MONITORING_2
        } else {
            dutchman_print::snapmaker::MONITORING_J1
        };
        assert_eq!(
            backend.pause("test").await.unwrap_err().to_string(),
            expected
        );
        assert!(
            !reached.load(Ordering::SeqCst),
            "monitoring control contacted peer"
        );
    }
    let started = Instant::now();
    expire_after_request(
        tokio::time::timeout(status_budget(), async {
            macro_rules! http {
                ($module:ident) => {{
                    let c = dutchman_print::$module::Client::new(p).unwrap();
                    assert!(matches!(c.snapshot().await, Err(Error::Unavailable)));
                }};
            }
            macro_rules! monitor {
                ($c:expr) => {{
                    let c = $c.unwrap();
                    let status = c.snapshot().await;
                    assert_eq!(status.state, PrinterState::Offline);
                    assert!(status.detail.is_some());
                }};
            }
            match kind {
                "prusalink" => http!(prusalink),
                "octoprint" => http!(octoprint),
                "moonraker" | "snapmaker-u1" => http!(moonraker),
                "duet" | "duet-sbc" => http!(duet),
                "repetier" => http!(repetier),
                "bambu" => monitor!(dutchman_print::bambu::Client::new(p, true)),
                "elegoo-sdcp" => monitor!(dutchman_print::elegoo_sdcp::Client::new(p)),
                "snapmaker-2" => monitor!(dutchman_print::snapmaker::http::Client::new(p)),
                "snapmaker-j1" => monitor!(dutchman_print::snapmaker::sacp::Client::new(p)),
                _ => panic!("unknown test kind"),
            }
        }),
        &stalled,
        Duration::from_secs(4),
    )
    .await
    .unwrap();
    assert!(started.elapsed() <= status_budget());
    assert!(
        started.elapsed() >= Duration::from_secs(2),
        "peer did not stall the read: {kind}"
    );
    assert!(
        reached.load(Ordering::SeqCst),
        "mock was not contacted: {kind}"
    );
}

macro_rules! cases {
    ($($silent:ident, $partial:ident, $kind:literal;)*) => {$(
        #[tokio::test] async fn $silent() { read($kind, false).await; }
        #[tokio::test] async fn $partial() { read($kind, true).await; }
    )*};
}
cases! {
    prusalink_stalled, prusalink_partial, "prusalink";
    octoprint_stalled, octoprint_partial, "octoprint";
    moonraker_stalled, moonraker_partial, "moonraker";
    u1_stalled, u1_partial, "snapmaker-u1";
    duet_stalled, duet_partial, "duet";
    duet_sbc_stalled, duet_sbc_partial, "duet-sbc";
    repetier_stalled, repetier_partial, "repetier";
    bambu_stalled, bambu_partial, "bambu";
    elegoo_stalled, elegoo_partial, "elegoo-sdcp";
    snapmaker_http_stalled, snapmaker_http_partial, "snapmaker-2";
    snapmaker_sacp_stalled, snapmaker_sacp_partial, "snapmaker-j1";
}

// Test command transports separately from job reconciliation: the latter translates
// Unavailable into a backend-specific lost-reply refusal and may read status again.
async fn command(kind: &str, partial: bool, disconnect: bool) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let commands = Arc::new(AtomicUsize::new(0));
    let stalled = Arc::new(tokio::sync::Notify::new());
    let signal = stalled.clone();
    let observed = commands.clone();
    let server = tokio::spawn(async move {
        let mut peers = JoinSet::new();
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            let observed = observed.clone();
            let signal = signal.clone();
            peers.spawn(async move {
                let mut request = Vec::new();
                let mut byte = [0];
                while !request.ends_with(b"\r\n\r\n") {
                    assert!(request.len() < 16384);
                    if socket.read(&mut byte).await.unwrap() == 0 {
                        return;
                    }
                    request.extend_from_slice(&byte);
                }
                let headers = String::from_utf8(request).unwrap();
                let length = headers
                    .lines()
                    .find_map(|line| {
                        let (key, value) = line.split_once(':')?;
                        key.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse::<usize>().unwrap())
                    })
                    .unwrap_or(0);
                assert!(length < 16384);
                let mut body = vec![0; length];
                socket.read_exact(&mut body).await.unwrap();
                // Duet must establish a session before sending G-code.
                if headers.contains("/rr_connect?") || headers.contains("/machine/connect?") {
                    let body = br#"{"err":0,"sessionKey":"synthetic","sessionTimeout":8000}"#;
                    socket
                        .write_all(
                            format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len())
                            .as_bytes(),
                        )
                        .await
                        .unwrap();
                    socket.write_all(body).await.unwrap();
                    socket.shutdown().await.unwrap();
                    return;
                }
                if headers.contains("/machine/disconnect") {
                    return;
                }
                observed.fetch_add(1, Ordering::SeqCst);
                if partial {
                    socket
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\n{\"")
                        .await
                        .unwrap();
                }
                signal.notify_one();
                if disconnect {
                    return;
                }
                // Retain and drain the connection until the client closes it. A
                // second request on the same connection is also a repeated command.
                while socket.read(&mut byte).await.unwrap_or(0) != 0 {
                    observed.fetch_add(1, Ordering::SeqCst);
                }
            });
        }
    });
    struct Server(tokio::task::JoinHandle<()>);
    impl Drop for Server {
        fn drop(&mut self) {
            self.0.abort();
        }
    }
    let _server = Server(server);
    let p = Printer {
        kind: Some(kind.into()),
        id: "test".into(),
        name: "Test".into(),
        model: "Synthetic".into(),
        url: Some(format!("http://127.0.0.1:{port}")),
        api_key: (!matches!(kind, "duet" | "duet-sbc")).then(|| "synthetic".into()),
        slug: (kind == "repetier").then(|| "test".into()),
        ..Default::default()
    };
    let seconds = if kind == "prusalink" { 15 } else { 4 };
    let budget = Duration::from_secs(seconds * if cfg!(windows) { 3 } else { 2 });
    let started = Instant::now();
    let request = tokio::time::timeout(budget, async {
        match kind {
            "octoprint" => {
                dutchman_print::octoprint::Client::new(p)
                    .unwrap()
                    .command("/api/job", serde_json::json!({"command":"pause"}))
                    .await
            }
            "moonraker" | "snapmaker-u1" => {
                dutchman_print::moonraker::Client::new(p)
                    .unwrap()
                    .command("/printer/print/pause")
                    .await
            }
            "prusalink" => dutchman_print::prusalink::Client::new(p)
                .unwrap()
                .request(
                    axum::http::Method::PUT,
                    "/api/v1/job/1/pause",
                    Default::default(),
                    false,
                )
                .await
                .map(|_| ()),
            "repetier" => dutchman_print::repetier::Client::new(p)
                .unwrap()
                .command("pauseJob", serde_json::json!({}), true)
                .await
                .map(|_| ()),
            "duet" | "duet-sbc" => {
                dutchman_print::duet::Client::new(p)
                    .unwrap()
                    .gcode("M25")
                    .await
            }
            _ => panic!("unknown command test kind"),
        }
    });
    let result = if disconnect {
        request.await.unwrap()
    } else {
        expire_after_request(request, &stalled, Duration::from_secs(seconds))
            .await
            .unwrap()
    };
    assert!(
        matches!(result, Err(Error::Unavailable)),
        "{kind}: {result:?}"
    );
    assert_uncertain(result.unwrap_err());
    if !disconnect {
        assert!(started.elapsed() >= Duration::from_secs(seconds));
    }
    assert_eq!(commands.load(Ordering::SeqCst), 1, "{kind}: command count");
}

macro_rules! command_cases {
    ($($silent:ident, $partial:ident, $kind:literal;)*) => {$(
        #[tokio::test] async fn $silent() { command($kind, false, false).await; }
        #[tokio::test] async fn $partial() { command($kind, true, false).await; }
    )*};
}
command_cases! {
    octoprint_command_stalled, octoprint_command_partial, "octoprint";
    moonraker_command_stalled, moonraker_command_partial, "moonraker";
    u1_command_stalled, u1_command_partial, "snapmaker-u1";
    prusalink_command_stalled, prusalink_command_partial, "prusalink";
    repetier_command_stalled, repetier_command_partial, "repetier";
    duet_command_stalled, duet_command_partial, "duet";
    duet_sbc_command_stalled, duet_sbc_command_partial, "duet-sbc";
}

// A delivery failure must stay uncertain through CLI/API error serialization.
fn assert_uncertain(error: Error) {
    assert!(!matches!(error, Error::NotSent(_)), "{error:?}");
    let document = dutchman_print::error_reply::CliError::from(error).document();
    assert_ne!(document.get("sent"), Some(&serde_json::json!(false)));
}

macro_rules! disconnected_cases {
    ($($name:ident, $kind:literal;)*) => {$(
        #[tokio::test]
        async fn $name() { command($kind, false, true).await; }
    )*};
}
disconnected_cases! {
    prusalink_command_disconnected, "prusalink";
    octoprint_command_disconnected, "octoprint";
    moonraker_command_disconnected, "moonraker";
    duet_command_disconnected, "duet";
    dsf_command_disconnected, "duet-sbc";
    repetier_command_disconnected, "repetier";
}

#[allow(dead_code, clippy::panic)]
#[path = "helpers/bambu.rs"]
mod mqtt;
#[path = "helpers/elegoo_sdcp.rs"]
mod sdcp;

async fn mqtt_command(partial: bool) {
    let fake = mqtt::Fake::new().await;
    *fake.stall_reply.lock().await = Some(partial);
    let p = Printer {
        kind: Some("bambu".into()),
        id: "test".into(),
        host: Some("127.0.0.1".into()),
        port: Some(fake.port),
        serial: Some("TESTSERIAL".into()),
        access_code: Some("test-access".into()),
        cert_sha256: Some(dutchman_print::safety::hash(fake.cert.as_ref())),
        lan_control: true,
        ..Default::default()
    };
    let c = dutchman_print::bambu::Client::new(p, false).unwrap();
    assert_ne!(c.snapshot().await.state, PrinterState::Offline);
    // Pause waits until this connection has seen the job's start report.
    fake.reports
        .send(serde_json::json!({"print":{"gcode_state":"RUNNING","subtask_name":"Test cube","gcode_start_time":123}}))
        .unwrap();
    tokio::time::timeout(Duration::from_secs(30), async {
        while c.snapshot().await.state != PrinterState::Printing {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let started = Instant::now();
    let result = tokio::time::timeout(
        Duration::from_secs(30),
        c.command(
            serde_json::json!({"print":{"command":"pause"}}),
            "Test cube",
            "PAUSE",
            None,
            &mut None,
        ),
    )
    .await
    .unwrap();
    let error = result.unwrap_err();
    assert_eq!(error.to_string(), "Command is not confirmed. Check authorization and read status to reconcile the job. Start will not be repeated.");
    assert_uncertain(error);
    assert!(started.elapsed() >= Duration::from_secs(10));
    assert_eq!(fake.commands.lock().await.len(), 1);
    c.shutdown().await;
}

async fn sdcp_command(partial: bool) {
    let fake = sdcp::Fake::new(sdcp::resin(&[1], 3, "task", "part.ctb", 0)).await;
    let c = dutchman_print::elegoo_sdcp::Client::new(fake.printer("resin")).unwrap();
    let live = c.snapshot().await;
    assert_eq!(live.state, PrinterState::Printing);
    fake.machine.lock().await.stall_reply = Some(partial);
    let result = tokio::time::timeout(Duration::from_secs(45), c.stop("task", "part.ctb"))
        .await
        .unwrap();
    let error = result.unwrap_err();
    assert_eq!(error.to_string(), "Stop reply was lost. It was sent once and will not be resent; read fresh status before another action.");
    assert_uncertain(error);
    assert_eq!(fake.commands(130).await.len(), 1);
    c.shutdown().await;
}

#[tokio::test]
async fn bambu_command_stalled() {
    mqtt_command(false).await;
}
#[tokio::test]
async fn bambu_command_partial() {
    mqtt_command(true).await;
}
#[tokio::test]
async fn elegoo_command_stalled() {
    sdcp_command(false).await;
}
#[tokio::test]
async fn elegoo_command_partial() {
    sdcp_command(true).await;
}
