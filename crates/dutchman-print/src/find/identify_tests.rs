//! `--identify` against HTTP servers on loopback. `route` sends each announced address to one of
//! them, so nothing here connects to a real device.
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};

use super::*;
use identify::{identify, settle, Outcome, MAX_REQUESTS};

const HTTP: &str = "_http._tcp.local";
const PRUSALINK: &str = "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Digest \
    realm=\"Printer API\", nonce=\"synthetic\", stale=\"false\"\r\nContent-Length: 0\r\n\r\n";
const NOT_FOUND: &str = "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n";
const PAGE: &str =
    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 13\r\n\r\n<html></html>";

/// Every request a server got, in lower case.
type Seen = Arc<Mutex<Vec<String>>>;

async fn request(socket: &mut TcpStream) -> String {
    let mut bytes = Vec::new();
    while !bytes.ends_with(b"\r\n\r\n") {
        match socket.read_u8().await {
            Ok(byte) => bytes.push(byte),
            Err(_) => break,
        }
    }
    String::from_utf8(bytes).unwrap().to_ascii_lowercase()
}

/// A device that answers each request with `reply`, then with `endless` until it is cut off.
/// An empty reply never answers.
async fn device(
    reply: impl Fn(&str) -> String + Send + Sync + 'static,
    endless: &'static [u8],
) -> (SocketAddr, Seen) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let seen = Seen::default();
    let requests = seen.clone();
    let reply = Arc::new(reply);
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let (requests, reply) = (requests.clone(), reply.clone());
            tokio::spawn(async move {
                let text = request(&mut socket).await;
                let answer = reply(&text);
                requests.lock().unwrap().push(text);
                if answer.is_empty() {
                    let _ = socket.read_u8().await;
                    return;
                }
                let _ = socket.write_all(answer.as_bytes()).await;
                while !endless.is_empty() && socket.write_all(endless).await.is_ok() {}
            });
        }
    });
    (address, seen)
}

fn duet_reply(status: &str) -> String {
    let body = format!(r#"{{"key":"state","flags":"d99v","result":{{"status":"{status}"}}}}"#);
    format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
}

fn duet(request: &str) -> String {
    if request.starts_with("get /rr_model?key=state&flags=d99v http/1.1\r\n") {
        duet_reply("idle")
    } else {
        NOT_FOUND.into()
    }
}

fn prusalink(request: &str) -> String {
    if request.starts_with("get /api/version http/1.1\r\n") {
        PRUSALINK.into()
    } else {
        NOT_FOUND.into()
    }
}

/// Adds a web page announced by the device at `ip` itself.
fn announce(search: &mut Search, title: &str, ip: &str, port: u16) {
    let host = format!("{}.local", title.replace(' ', "-"));
    let records = printer(title.as_bytes(), HTTP, port, &host, ip);
    search.take(parse(&packet(&records)).unwrap(), ip.parse().unwrap());
}

/// Settles and asks, with every address in `routes` answered by a loopback server. Asking any
/// other address fails the test.
async fn ask(search: &mut Search, known: &Known, routes: &[(&str, SocketAddr)]) {
    let routes: HashMap<SocketAddr, SocketAddr> = routes
        .iter()
        .map(|(from, to)| (from.parse().unwrap(), *to))
        .collect();
    settle(search, known);
    identify(search, &Probe::ALL, &|address| {
        *routes.get(&address).unwrap()
    })
    .await;
}

fn sent(search: &Search) -> usize {
    search.identified.as_ref().unwrap().sent
}

#[tokio::test]
async fn a_prusalink_and_a_duet_are_listed_and_a_router_is_not() {
    let (mini, mini_seen) = device(prusalink, b"").await;
    let (board, board_seen) = device(duet, b"").await;
    let (router, router_seen) = device(|_| PAGE.into(), b"").await;
    let mut search = Search::default();
    announce(&mut search, "MINI", "192.168.7.10", 80);
    announce(&mut search, "Railcore", "10.0.0.11", 8080);
    announce(&mut search, "Router", "192.168.7.1", 80);

    // Without --identify nothing is asked, and the list says how to go on.
    settle(&mut search, &Known::default());
    let plain = report(&search, &Known::default());
    assert!(plain.printers.is_empty());
    let text = plain.text();
    assert!(text.contains("3 other devices with a web page answered."));
    assert!(text.contains("run dutchman-print find --identify."));
    assert!(mini_seen.lock().unwrap().is_empty());

    let routes = [
        ("192.168.7.10:80", mini),
        ("10.0.0.11:8080", board),
        ("192.168.7.1:80", router),
    ];
    ask(&mut search, &Known::default(), &routes).await;
    let report = report(&search, &Known::default());
    let text = report.text();
    assert!(
        text.starts_with(
            "MINI: prusalink at 192.168.7.10\n  dutchman-print init --kind prusalink --url \
             http://192.168.7.10\nRailcore: duet at 10.0.0.11\n  dutchman-print init --kind duet \
             --url http://10.0.0.11:8080\nAny device can announce any name."
        ),
        "{text}"
    );
    assert!(!text.contains("Router"), "{text}");
    assert!(text.contains("sent, without a key: 5."), "{text}");
    assert!(text.contains("1 other device with a web page did not clearly answer"));

    assert_eq!(mini_seen.lock().unwrap().len(), 1, "one GET is enough");
    assert_eq!(board_seen.lock().unwrap().len(), 2);
    assert_eq!(router_seen.lock().unwrap().len(), 2);
    assert!(mini_seen.lock().unwrap()[0].contains("\r\nhost: 192.168.7.10\r\n"));
    assert!(board_seen.lock().unwrap()[0].contains("\r\nhost: 10.0.0.11:8080\r\n"));
    for seen in [mini_seen, board_seen, router_seen] {
        for request in seen.lock().unwrap().iter() {
            assert!(request.starts_with("get /"), "{request}");
            for part in ["authorization", "api-key", "session", "cookie", "password"] {
                assert!(!request.contains(part), "{request}");
            }
        }
    }
}

#[tokio::test]
async fn unclear_answers_are_not_listed() {
    let digest = |realm: &str| {
        format!(
            "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: {realm}\r\nContent-Length: 0\r\n\r\n"
        )
    };
    let replies = [
        digest("Digest realm=\"Camera\", nonce=\"n\""),
        digest("Digest realm=\"Printer API\""),
        digest("Basic realm=\"Printer API\""),
        digest("Digest x=\"realm=Printer API\", realm=\"a\\\", realm=Printer API\", nonce=\"n\""),
        "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\n\r\n".into(),
        // The right challenge with another status.
        PRUSALINK.replace("401 Unauthorized", "200 OK"),
        duet_reply("synthetic-unknown"),
        duet_reply("idle").replace("\"state\"", "\"other\""),
        duet_reply("idle").replace("200 OK", "403 Forbidden"),
        "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n[]".into(),
        "not http at all\r\n\r\n".into(),
    ];
    for reply in replies {
        let shown = reply.clone();
        let (at, seen) = device(move |_| reply.clone(), b"").await;
        let mut search = Search::default();
        announce(&mut search, "PrusaLink Duet", "192.168.7.10", 80);
        ask(&mut search, &Known::default(), &[("192.168.7.10:80", at)]).await;
        let report = report(&search, &Known::default());
        assert!(report.printers.is_empty(), "{shown}");
        assert!(seen.lock().unwrap().len() <= 2);
    }
}

#[tokio::test]
async fn a_redirect_is_not_followed() {
    let (mini, mini_seen) = device(prusalink, b"").await;
    let (redirect, seen) = device(
        move |_| {
            format!(
                "HTTP/1.1 302 Found\r\nLocation: http://{mini}/api/version\r\n\
                 Content-Length: 0\r\n\r\n"
            )
        },
        b"",
    )
    .await;
    let mut search = Search::default();
    announce(&mut search, "Moved", "192.168.7.10", 80);
    let routes = [("192.168.7.10:80", redirect)];
    ask(&mut search, &Known::default(), &routes).await;
    assert!(report(&search, &Known::default()).printers.is_empty());
    assert_eq!(seen.lock().unwrap().len(), 2);
    assert!(mini_seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn silent_and_endless_answers_end_in_time() {
    let (silent, silent_seen) = device(|_| String::new(), b"").await;
    let (header, _) = device(|_| "HTTP/1.1 200 OK\r\nX: ".into(), &[b'a'; 4096]).await;
    let endless_body = "HTTP/1.1 200 OK\r\n\r\n{\"key\":\"";
    let (body, body_seen) = device(move |_| endless_body.into(), &[b'a'; 4096]).await;
    let (mini, _) = device(prusalink, b"").await;
    let mut search = Search::default();
    let mut routes = Vec::new();
    for (ip, title, to) in [
        ("192.168.7.1", "Silent", silent),
        ("192.168.7.2", "Header", header),
        ("192.168.7.3", "Body", body),
        ("192.168.7.4", "MINI", mini),
    ] {
        announce(&mut search, title, ip, 80);
        routes.push((format!("{ip}:80"), to));
    }
    let routes: Vec<_> = routes.iter().map(|(ip, to)| (ip.as_str(), *to)).collect();
    let start = Instant::now();
    ask(&mut search, &Known::default(), &routes).await;
    assert!(start.elapsed() < Duration::from_secs(8));
    let report = report(&search, &Known::default());
    assert_eq!(report.printers.len(), 1, "{report:?}");
    assert_eq!(report.printers[0].name, "MINI");
    // A device that does not answer is not asked a second time.
    assert_eq!(silent_seen.lock().unwrap().len(), 1);
    assert_eq!(body_seen.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn only_a_devices_own_local_address_is_asked() {
    let mut search = Search::default();
    for (index, ip) in [
        "203.0.113.5",
        "100.64.0.1",
        "172.32.0.1",
        "2001:db8::1",
        "fe80::1",
    ]
    .iter()
    .enumerate()
    {
        announce(&mut search, &format!("Public {index}"), ip, 80);
    }
    // HTTPS is not asked.
    announce(&mut search, "Secure", "192.168.7.20", 443);
    // One device names the address of another.
    let records = printer(b"Pointing", HTTP, 80, "victim.local", "192.168.7.30");
    let source = "192.168.7.66".parse().unwrap();
    search.take(parse(&packet(&records)).unwrap(), source);
    // No routes: any request would fail the test.
    ask(&mut search, &Known::default(), &[]).await;
    assert_eq!(sent(&search), 0);
    let report = report(&search, &Known::default());
    assert!(report.printers.is_empty());
    assert!(!report.text().contains("GET requests sent"));

    // The device's own announcement of that address still counts, although it came later.
    let (mini, _) = device(prusalink, b"").await;
    announce(&mut search, "Victim", "192.168.7.30", 80);
    let routes = [("192.168.7.30:80", mini)];
    ask(&mut search, &Known::default(), &routes).await;
    let report = super::report(&search, &Known::default());
    assert_eq!(report.printers.len(), 1);
    assert_eq!(report.printers[0].name, "Victim");
}

#[tokio::test]
async fn one_printer_announced_twice_is_asked_and_listed_once() {
    let (mini, seen) = device(prusalink, b"").await;
    let mut search = Search::default();
    announce(&mut search, "MINI", "192.168.7.10", 80);
    announce(&mut search, "MINI", "192.168.7.10", 80);
    announce(&mut search, "MINI again", "192.168.7.10", 80);
    // The web page of a printer that announced its kind is that printer.
    let octoprint = printer(b"Octo", OCTOPRINT, 5000, "octo.local", "192.168.7.12");
    let source = "192.168.7.12".parse().unwrap();
    search.take(parse(&packet(&octoprint)).unwrap(), source);
    announce(&mut search, "Octo web", "192.168.7.12", 5000);
    ask(&mut search, &Known::default(), &[("192.168.7.10:80", mini)]).await;
    let report = report(&search, &Known::default());
    let kinds: Vec<_> = report.printers.iter().map(|p| p.kind).collect();
    assert_eq!(kinds, ["prusalink", "octoprint"], "{report:?}");
    assert_eq!(seen.lock().unwrap().len(), 1);
    assert!(!report.text().contains("other device"));
}

#[tokio::test]
async fn configured_printers_are_marked_without_being_asked() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("farm.toml");
    let text = "[backend]\nkind = \"printers\"\n[slicer]\nkind = \"prusaslicer\"\n\
        [[printers]]\nid = \"mini\"\nname = \"Mini\"\nmodel = \"Synthetic\"\n\
        kind = \"prusalink\"\nurl = \"http://192.168.7.10\"\napi_key = \"SyntheticKey99\"\n\
        printer_profile = \"P\"\nprint_profile = \"Q\"\nfilament_profile = \"F\"\n";
    crate::init::write(&path, text, false).unwrap();
    Config::load(&path).unwrap();
    let known = Known::read(Some(path));
    let (mini, seen) = device(prusalink, b"").await;
    let mut search = Search::default();
    announce(&mut search, "Known", "192.168.7.10", 80);
    announce(&mut search, "New", "192.168.7.11", 80);
    // Only the new one has a route.
    ask(&mut search, &known, &[("192.168.7.11:80", mini)]).await;
    let report = report(&search, &known);
    let text = report.text();
    assert!(
        text.starts_with(
            "Known: prusalink at 192.168.7.10 (already in the config as mini)\nNew: prusalink"
        ),
        "{text}"
    );
    assert_eq!(text.matches(" init --add --kind prusalink").count(), 1);
    assert!(!text.contains("SyntheticKey99"));
    assert_eq!(seen.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn requests_are_limited_at_once_and_in_total() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = listener.local_addr().unwrap();
    let total = Arc::new(AtomicUsize::new(0));
    let most = Arc::new(AtomicUsize::new(0));
    let (all, peak) = (total.clone(), most.clone());
    tokio::spawn(async move {
        let open = Arc::new(AtomicUsize::new(0));
        while let Ok((mut socket, _)) = listener.accept().await {
            let (all, open, peak) = (all.clone(), open.clone(), peak.clone());
            tokio::spawn(async move {
                // Another program can connect to this port too; count only this search's requests.
                if !request(&mut socket).await.contains("host: 192.168.7.") {
                    return;
                }
                all.fetch_add(1, Ordering::SeqCst);
                let now = open.fetch_add(1, Ordering::SeqCst) + 1;
                peak.fetch_max(now, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(30)).await;
                open.fetch_sub(1, Ordering::SeqCst);
                let _ = socket.write_all(NOT_FOUND.as_bytes()).await;
            });
        }
    });
    let mut search = Search::default();
    for index in 1..=40 {
        announce(
            &mut search,
            &format!("D{index}"),
            &format!("192.168.7.{index}"),
            80,
        );
    }
    settle(&mut search, &Known::default());
    identify(&mut search, &Probe::ALL, &|_| at).await;
    let Outcome { sent, unasked } = search.identified.as_ref().unwrap();
    assert_eq!(*sent, MAX_REQUESTS);
    assert_eq!(total.load(Ordering::SeqCst), MAX_REQUESTS);
    assert!(*unasked >= 24, "{unasked}");
    let most = most.load(Ordering::SeqCst);
    assert!((2..=8).contains(&most), "{most}");
    let text = report(&search, &Known::default()).text();
    assert!(
        text.contains("The limit of 32 requests was reached"),
        "{text}"
    );
}

#[test]
fn web_pages_do_not_push_printers_out() {
    let mut search = Search::default();
    for index in 0..70 {
        announce(&mut search, &format!("Web{index}"), "192.168.7.9", 80);
    }
    assert_eq!(search.found.len(), MAX_FOUND);
    assert!(search.more_web && !search.more);
    let octoprint = printer(b"Octo", OCTOPRINT, 80, "octo.local", "192.168.7.12");
    search.take(parse(&packet(&octoprint)).unwrap(), SOURCE);
    let report = report(&search, &Known::default());
    assert_eq!(report.printers.len(), 1);
    assert!(!report.more);
}

/// The whole way from the multicast DNS answer to the list, all on loopback.
#[tokio::test]
async fn a_web_page_found_by_the_search_is_identified() {
    let responder = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let target = responder.local_addr().unwrap();
    let answering = tokio::spawn(async move {
        let mut buffer = [0; 600];
        loop {
            let (length, from) = responder.recv_from(&mut buffer).await.unwrap();
            let (name, _) = super::name(&buffer[..length], 12).unwrap();
            if same(&name, &labels(HTTP)) {
                let records = printer(b"MINI", HTTP, 80, "mini.local", "192.168.7.10");
                responder.send_to(&packet(&records), from).await.unwrap();
            }
        }
    });
    let mut found = search(target, Duration::from_millis(500)).await.unwrap();
    answering.abort();
    assert_eq!(found.found.len(), 1);
    // The answer came from another address than the announced one, so nothing is sent.
    ask(&mut found, &Known::default(), &[]).await;
    assert_eq!(sent(&found), 0);
    // As if the device at that address had answered.
    found.found[0].source = "192.168.7.10".parse().unwrap();
    let (mini, _) = device(prusalink, b"").await;
    ask(&mut found, &Known::default(), &[("192.168.7.10:80", mini)]).await;
    let report = report(&found, &Known::default());
    assert_eq!(report.printers[0].kind, "prusalink");
    assert_eq!(
        report.printers[0].url.as_deref(),
        Some("http://192.168.7.10")
    );
}
