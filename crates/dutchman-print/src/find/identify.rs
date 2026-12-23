//! `find --identify`: asks devices that announced a web page whether they are a PrusaLink or
//! Duet printer. Only a person's request starts it. Each device gets at most one plain GET per
//! kind, without a key, and only at an address on the local network that it announced itself.

use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::body::Bytes;
use axum::http::{header, HeaderMap, Request, StatusCode};
use futures_util::StreamExt as _;
use http_body_util::{BodyExt as _, Empty, Limited};
use hyper_util::rt::TokioIo;
use serde_json::Value;

use super::{Announced, Known, Search, Service};

/// The kind of an announced web page until something says what it belongs to. Never listed.
pub(super) const WEB: &str = "web";
pub(super) const WEB_SERVICE: Service = Service {
    kind: WEB,
    title: "Web page",
    label: "_http",
};

/// How long one device has for its whole answer.
const LIMIT: Duration = Duration::from_secs(2);
const AT_ONCE: usize = 8;
pub(super) const MAX_REQUESTS: usize = 32;
/// The largest header block, and the largest body, that is read.
const MAX_ANSWER: usize = 16 * 1024;

/// A kind that one GET can tell apart.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Probe {
    PrusaLink,
    Duet,
}

impl Probe {
    pub(super) const ALL: [Self; 2] = [Self::PrusaLink, Self::Duet];

    pub(super) fn of(kind: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|probe| probe.kind() == kind)
    }

    fn kind(self) -> &'static str {
        match self {
            Self::PrusaLink => "prusalink",
            Self::Duet => "duet",
        }
    }

    pub(super) fn title(self) -> &'static str {
        match self {
            Self::PrusaLink => "PrusaLink",
            Self::Duet => "Duet",
        }
    }

    /// The only address that is asked for this kind.
    pub(super) fn target(self) -> &'static str {
        match self {
            Self::PrusaLink => "/api/version",
            Self::Duet => "/rr_model?key=state&flags=d99v",
        }
    }
}

/// What the requests did.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Outcome {
    pub sent: usize,
    /// Devices that the request limit left unasked, or half asked.
    pub unasked: usize,
}

/// Drops web pages that belong to a printer already in the list, and recognizes the ones the
/// config knows. Contacts nothing.
pub(super) fn settle(search: &mut Search, known: &Known) {
    let (mut web, printers): (Vec<_>, Vec<_>) = std::mem::take(&mut search.found)
        .into_iter()
        .partition(|printer| printer.kind == WEB);
    search.found = printers;
    // A device's own announcement wins over what another device says about its address.
    web.sort_by_key(|printer| printer.address() != Some(printer.source));
    for mut printer in web {
        let place = place(&printer);
        if place.is_some() && search.found.iter().any(|other| self::place(other) == place) {
            continue;
        }
        if let Some(kind) = known.kind(&printer) {
            printer.kind = kind;
        }
        search.found.push(printer);
    }
}

fn place(printer: &Announced) -> Option<(IpAddr, u16)> {
    let (port, _) = printer.service.as_ref()?;
    Some((printer.address()?, *port))
}

/// Where a device may be asked: an address on the local network that the device itself answered
/// the search from.
fn askable(printer: &Announced) -> Option<SocketAddr> {
    let (ip, port) = place(printer)?;
    let local = match ip {
        IpAddr::V4(ip) => ip.is_private() || ip.is_link_local(),
        // A link-local one needs the name of a network interface, so it cannot be asked.
        IpAddr::V6(ip) => ip.is_unique_local(),
    };
    // Port 443 would need a certificate check, and neither kind serves HTTPS by itself.
    (local && ip == printer.source && port != 443).then(|| SocketAddr::new(ip, port))
}

/// Asks the web pages that are left after `settle`, and gives the recognized ones their kind.
/// `route` is where the connection for an address goes: the address itself, except in tests.
pub(super) async fn identify(
    search: &mut Search,
    probes: &[Probe],
    route: &(dyn Fn(SocketAddr) -> SocketAddr + Sync),
) {
    let mut devices: Vec<(usize, SocketAddr)> = search
        .found
        .iter()
        .enumerate()
        .filter(|(_, printer)| printer.kind == WEB)
        .filter_map(|(index, printer)| Some((index, askable(printer)?)))
        .collect();
    // On a network with many web pages, likely names go first. The name decides nothing else.
    devices.sort_by_key(|(index, _)| {
        !search.found.get(*index).is_some_and(|printer| {
            let title = printer.title().to_ascii_lowercase();
            title.contains("prusa") || title.contains("duet")
        })
    });

    let sent = AtomicUsize::new(0);
    let asked = devices.into_iter().map(|(index, address)| {
        let sent = &sent;
        async move { (index, ask(address, route(address), probes, sent).await) }
    });
    let answers: Vec<_> = futures_util::stream::iter(asked.collect::<Vec<_>>())
        .buffered(AT_ONCE)
        .collect()
        .await;

    let mut outcome = Outcome {
        sent: sent.load(Ordering::Relaxed),
        unasked: 0,
    };
    for (index, answer) in answers {
        match (answer, search.found.get_mut(index)) {
            (Answer::Is(probe), Some(printer)) => {
                printer.kind = probe.kind();
                // The request went to the root of the web server, so that is what is known.
                printer.path.clear();
            }
            (Answer::Unasked, _) => outcome.unasked += 1,
            _ => {}
        }
    }
    search.identified = Some(outcome);
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Answer {
    Is(Probe),
    /// An answer that does not clearly name a kind.
    Unclear,
    /// No complete HTTP answer in time. The device is left alone from then on.
    Silent,
    /// The request limit was reached first.
    Unasked,
}

async fn ask(
    address: SocketAddr,
    connect: SocketAddr,
    probes: &[Probe],
    sent: &AtomicUsize,
) -> Answer {
    for probe in probes {
        let allowed = sent.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |sent| {
            (sent < MAX_REQUESTS).then_some(sent + 1)
        });
        if allowed.is_err() {
            return Answer::Unasked;
        }
        match tokio::time::timeout(LIMIT, exchange(address, connect, *probe)).await {
            Ok(Some(true)) => return Answer::Is(*probe),
            Ok(Some(false)) => {}
            Ok(None) | Err(_) => return Answer::Silent,
        }
    }
    Answer::Unclear
}

/// Sends one GET and says whether the answer is this kind's; `None` without a usable answer.
/// Redirects are answers like any other and are never followed.
async fn exchange(address: SocketAddr, connect: SocketAddr, probe: Probe) -> Option<bool> {
    struct Driver(tokio::task::JoinHandle<()>);
    impl Drop for Driver {
        fn drop(&mut self) {
            self.0.abort();
        }
    }
    let socket = tokio::net::TcpStream::connect(connect).await.ok()?;
    let (mut sender, connection) = hyper::client::conn::http1::Builder::new()
        .max_buf_size(MAX_ANSWER)
        .handshake(TokioIo::new(socket))
        .await
        .ok()?;
    let _driver = Driver(tokio::spawn(async move {
        let _ = connection.await;
    }));
    let host = match (address.ip(), address.port()) {
        (IpAddr::V4(ip), 80) => ip.to_string(),
        (IpAddr::V6(ip), 80) => format!("[{ip}]"),
        _ => address.to_string(),
    };
    let request = Request::get(probe.target())
        .header(header::HOST, host)
        .header(header::ACCEPT, "application/json")
        .header(header::CONNECTION, "close")
        .body(Empty::<Bytes>::new())
        .ok()?;
    let response = sender.send_request(request).await.ok()?;
    match probe {
        // The status and headers are enough; the body is not read.
        Probe::PrusaLink => {
            Some(response.status() == StatusCode::UNAUTHORIZED && prusalink(response.headers()))
        }
        Probe::Duet if response.status() == StatusCode::OK => {
            let body = Limited::new(response.into_body(), MAX_ANSWER)
                .collect()
                .await
                .ok()?
                .to_bytes();
            Some(duet(&body))
        }
        Probe::Duet => Some(false),
    }
}

/// Whether a 401 asks for the Digest login of PrusaLink. Many other devices use Digest too, so
/// the realm has to name it.
fn prusalink(headers: &HeaderMap) -> bool {
    headers
        .get_all(header::WWW_AUTHENTICATE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .filter_map(realm)
        .any(|realm| {
            let realm = realm.to_ascii_lowercase();
            realm == "printer api" || realm.contains("prusa")
        })
}

/// The realm of a Digest challenge that also has a nonce.
fn realm(challenge: &str) -> Option<&str> {
    let text = challenge.strip_prefix("Digest ")?;
    let mut quoted = false;
    let mut escaped = false;
    let fields = text.split(|c: char| {
        let quote = c == '"' && !escaped;
        escaped = quoted && c == '\\' && !escaped;
        quoted ^= quote;
        c == ',' && !quoted
    });
    let mut realm = None;
    let mut nonce = false;
    for (key, value) in fields.filter_map(|field| field.split_once('=')) {
        let value = value.trim();
        let value = value
            .strip_prefix('"')
            .and_then(|value| value.strip_suffix('"'))
            .unwrap_or(value);
        match key.trim().to_ascii_lowercase().as_str() {
            "realm" if realm.is_none() => realm = Some(value),
            "nonce" => nonce |= !value.is_empty(),
            _ => {}
        }
    }
    realm.filter(|_| nonce)
}

/// Whether a body is the object model reply that the Duet backend reads.
fn duet(body: &[u8]) -> bool {
    serde_json::from_slice::<Value>(body).is_ok_and(|reply| {
        reply.get("key").and_then(Value::as_str) == Some("state")
            && reply
                .pointer("/result/status")
                .and_then(Value::as_str)
                .is_some_and(crate::duet::known_status)
    })
}

/// What the report says about web pages and requests.
pub(super) fn notes(search: &Search, known: &Known) -> Vec<String> {
    let mut notes = Vec::new();
    let web = search.found.iter().filter(|p| p.kind == WEB).count();
    let devices = |count: usize| match count {
        1 => "1 other device with a web page".to_owned(),
        count => format!("{count} other devices with a web page"),
    };
    match &search.identified {
        None if web > 0 => notes.push(format!(
            "{} answered. To check for PrusaLink and Duet printers, run dutchman-print{} find \
             --identify. It sends each device at most two plain GET requests, without a key.",
            devices(web),
            known.argument
        )),
        None => {}
        Some(outcome) => {
            if outcome.sent > 0 {
                notes.push(format!(
                    "Plain GET requests sent, without a key: {}. They asked for {} (PrusaLink) \
                     and {} (Duet).",
                    outcome.sent,
                    Probe::PrusaLink.target(),
                    Probe::Duet.target()
                ));
            }
            if web > 0 {
                notes.push(format!(
                    "{} did not clearly answer as a PrusaLink or Duet printer. If your printer is \
                     missing, use the address on its screen.",
                    devices(web)
                ));
            }
            if outcome.unasked > 0 {
                notes.push(format!(
                    "The limit of {MAX_REQUESTS} requests was reached, so {} of them could not be \
                     fully checked.",
                    outcome.unasked
                ));
            }
        }
    }
    if search.more_web {
        notes.push(format!(
            "More than {} devices with a web page answered; the rest were left out.",
            super::MAX_FOUND
        ));
    }
    notes
}
