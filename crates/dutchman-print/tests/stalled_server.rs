//! Synthetic loopback peers retain their sockets without completing a response.
#![allow(clippy::unwrap_used, clippy::panic)]
use dutchman_print::{
    backend::{Error, PrinterState},
    config::Printer,
};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    task::JoinSet,
};

async fn read(kind: &str, partial: bool) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let reached = Arc::new(AtomicBool::new(false));
    let sent = reached.clone();
    let protocol = kind.to_owned();
    let server = tokio::spawn(async move {
        let mut peers = JoinSet::new();
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            let sent = sent.clone();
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
    let started = Instant::now();
    // Real time is intentional: paused Tokio time can expire before OS socket I/O runs.
    tokio::time::timeout(Duration::from_secs(30), async {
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
    })
    .await
    .unwrap();
    assert!(started.elapsed() <= Duration::from_secs(30));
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
