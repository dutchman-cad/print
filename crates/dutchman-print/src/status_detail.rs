//! Diagnostics live only for one read-only status operation, never in command errors.
use crate::backend::{Error, Printer, PrinterState};
use std::cell::Cell;

tokio::task_local! {
    static CAUSE: Cell<Option<(&'static str, bool)>>;
}

pub(crate) fn record(message: &'static str) {
    let _ = CAUSE.try_with(|cause| cause.set(Some((message, false))));
}

/// A fixed proxy refusal may replace the general offline detail, just like TLS.
pub(crate) fn proxy(message: &'static str) {
    let _ = CAUSE.try_with(|cause| cause.set(Some((message, true))));
}

pub(crate) fn invalid_json() -> Error {
    record("Printer returned invalid JSON. Check the API URL; an HTML login page is not a printer API.");
    Error::Unavailable
}

pub(crate) fn timed_out() -> Error {
    record("Printer reply timed out. Check connectivity and the printer API.");
    Error::Unavailable
}

pub(crate) fn host_not_found() -> Error {
    record("Printer host was not found. Check the configured hostname and name resolution.");
    Error::Unavailable
}

pub(crate) fn connection(error: &std::io::Error) {
    match error.kind() {
        std::io::ErrorKind::ConnectionRefused => {
            record("Printer connection was refused. Check its port and enable the printer API.")
        }
        std::io::ErrorKind::TimedOut => {
            let _ = timed_out();
        }
        _ => {}
    }
}

const CERTIFICATE_DETAIL: &str = "Printer HTTPS certificate could not be verified; install a trusted, current certificate for the configured hostname.";

pub(crate) fn certificate(error: &std::io::Error) {
    if matches!(
        error
            .get_ref()
            .and_then(|source| source.downcast_ref::<rustls::Error>()),
        Some(rustls::Error::InvalidCertificate(_))
    ) {
        record(CERTIFICATE_DETAIL);
    }
}

/// Reads one printer's status. The recorded cause only replaces the general "telemetry
/// unavailable" text, or a general refusal when a proxy or certificate is
/// the cause: a rejected login or another exact refusal keeps its own words.
pub(crate) async fn read<S>(
    snapshot: impl std::future::Future<Output = Result<S, Error>>,
    online: impl FnOnce(S) -> Printer,
    offline: impl FnOnce(&Error) -> Printer,
) -> Printer {
    CAUSE
        .scope(Cell::new(None), async {
            let error = match snapshot.await {
                Ok(snapshot) => return online(snapshot),
                Err(error) => error,
            };
            let mut printer = offline(&error);
            let exact_cause = CAUSE
                .with(Cell::get)
                .is_some_and(|(message, proxy)| proxy || message == CERTIFICATE_DETAIL);
            if (exact_cause || matches!(error, Error::Unavailable))
                && printer.state == PrinterState::Offline
            {
                if let Some((message, _)) = CAUSE.with(Cell::get) {
                    printer.detail = Some(message.into());
                }
            }
            printer
        })
        .await
}

pub(crate) fn json(bytes: &[u8]) -> Result<serde_json::Value, Error> {
    let value: serde_json::Value = serde_json::from_slice(bytes).map_err(|_| invalid_json())?;
    // A readable reply ends any earlier problem in this status read.
    let _ = CAUSE.try_with(|cause| cause.set(None));
    if value.as_object().is_some_and(|object| object.is_empty()) {
        record("Reply is missing required printer telemetry. Check the configured printer kind and API URL.");
    }
    Ok(value)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    #[tokio::test]
    async fn http_clients_report_proxy_causes_without_changing_errors() {
        // Only the stalled replies wait, and each owns its peer, so those overlap at the
        // end. Cases that free a port finish first, before another case can reuse it.
        let case = |kind: &'static str, reply: Option<&'static str>, expected: &'static str| async move {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let peer = if let Some(reply) = reply {
                Some(tokio::spawn(async move {
                    let (mut socket, _) = listener.accept().await.unwrap();
                    let mut header = Vec::new();
                    while !header.ends_with(b"\r\n\r\n") {
                        assert!(header.len() < 8192);
                        header.push(socket.read_u8().await.unwrap());
                    }
                    if reply != "stall" {
                        socket
                            .write_all(format!("HTTP/1.1 {reply} Result\r\n\r\n").as_bytes())
                            .await
                            .unwrap();
                    }
                    let mut rest = Vec::new();
                    let _ = tokio::time::timeout(
                        std::time::Duration::from_secs(30),
                        socket.read_to_end(&mut rest),
                    )
                    .await;
                }))
            } else {
                drop(listener);
                None
            };
            let config = crate::config::Printer {
                url: Some("https://127.0.0.1:443".into()),
                proxy: Some(format!(
                    "http://synthetic-user:synthetic-password@{address}"
                )),
                api_key: (kind != "duet").then(|| "synthetic-key".into()),
                slug: Some("bench".into()),
                ..Default::default()
            };
            macro_rules! check {
                ($module:ident) => {{
                    let client = crate::$module::Client::new(config).unwrap();
                    let printer = read(
                        client.snapshot(),
                        |s| s.printer,
                        |error| {
                            assert!(matches!(error, Error::Refused(_)));
                            client.offline(error)
                        },
                    )
                    .await;
                    assert_eq!(printer.state, PrinterState::Offline);
                    assert_eq!(printer.detail.as_deref(), Some(expected), "{kind}");
                }};
            }
            match kind {
                "octoprint" => check!(octoprint),
                "moonraker" => check!(moonraker),
                "prusalink" => check!(prusalink),
                "repetier" => check!(repetier),
                "duet" => check!(duet),
                _ => {}
            }
            if let Some(peer) = peer {
                peer.await.unwrap();
            }
        };
        let kinds = ["octoprint", "moonraker", "prusalink", "repetier", "duet"];
        for kind in kinds {
            for (reply, expected) in [
                (
                    None,
                    "Cannot connect to proxy. Check proxy availability and configuration.",
                ),
                (
                    Some("407"),
                    "Proxy requires authentication. Check proxy credentials.",
                ),
                (
                    Some("403"),
                    "Proxy refused the tunnel. Check proxy access rules.",
                ),
                (
                    Some("502"),
                    "Proxy cannot reach the printer. Check printer availability.",
                ),
            ] {
                case(kind, reply, expected).await;
            }
        }
        futures_util::future::join_all(kinds.map(|kind| {
            case(
                kind,
                Some("stall"),
                "Proxy connection timed out. Check proxy availability.",
            )
        }))
        .await;
    }

    #[tokio::test]
    async fn http_clients_report_causes_without_changing_errors() {
        // Only the stalled replies wait, and each owns its peer, so those overlap at the
        // end. Cases that free a port finish first, before another case can reuse it.
        let case = |kind: &'static str, body: Option<&'static str>, expected: &'static str| async move {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let peer = body.map(|body| tokio::spawn(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                let mut byte = [0];
                while !request.ends_with(b"\r\n\r\n") {
                    assert!(request.len() < 16384);
                    if socket.read(&mut byte).await.unwrap() == 0 { return; }
                    request.push(byte[0]);
                }
                if body == "stall" {
                    let mut rest = Vec::new();
                    let _ = socket.read_to_end(&mut rest).await;
                    return;
                }
                socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
                let mut rest = Vec::new();
                let _ = socket.read_to_end(&mut rest).await;
            }));
            let config = crate::config::Printer {
                url: Some(format!("http://{address}")),
                api_key: (kind != "duet").then(|| "synthetic-key".into()),
                slug: Some("bench".into()),
                ..Default::default()
            };
            macro_rules! check {
                ($module:ident) => {{
                    let client = crate::$module::Client::new(config).unwrap();
                    let printer = read(
                        client.snapshot(),
                        |s| s.printer,
                        |error| {
                            assert!(matches!(error, Error::Unavailable));
                            client.offline(error)
                        },
                    )
                    .await;
                    assert_eq!(printer.detail.as_deref(), Some(expected), "{kind}");
                }};
            }
            match kind {
                "octoprint" => check!(octoprint),
                "moonraker" => check!(moonraker),
                "prusalink" => check!(prusalink),
                "repetier" => check!(repetier),
                "duet" => check!(duet),
                _ => {}
            }
            if let Some(peer) = peer {
                peer.await.unwrap();
            }
        };
        let kinds = ["octoprint", "moonraker", "prusalink", "repetier", "duet"];
        for kind in kinds {
            for (body, expected) in [
                (Some("<html>private-reply</html>"), "Printer returned invalid JSON. Check the API URL; an HTML login page is not a printer API."),
                (Some("{}"), "Reply is missing required printer telemetry. Check the configured printer kind and API URL."),
                (None, "Printer connection was refused. Check its port and enable the printer API."),
            ] {
                case(kind, body, expected).await;
            }
        }
        futures_util::future::join_all(kinds.map(|kind| {
            case(
                kind,
                Some("stall"),
                "Printer reply timed out. Check connectivity and the printer API.",
            )
        }))
        .await;
    }

    #[tokio::test]
    async fn hostname_failure_is_redacted_and_keeps_unavailable() {
        CAUSE.scope(Cell::new(None), async {
            assert!(matches!(host_not_found(), Error::Unavailable));
            assert_eq!(CAUSE.with(Cell::get), Some(("Printer host was not found. Check the configured hostname and name resolution.", false)));
        }).await;
    }

    #[tokio::test]
    async fn exact_refusals_and_later_good_replies_drop_an_earlier_cause() {
        let offline = |error: &Error| {
            let mut printer = crate::backend::coverage_tests::printer();
            printer.state = PrinterState::Offline;
            printer.detail = Some(error.to_string());
            printer
        };
        let login = read(
            async {
                let _ = timed_out();
                Err::<Printer, _>(Error::Authentication)
            },
            |printer| printer,
            offline,
        )
        .await;
        assert_eq!(login.detail, Some(Error::Authentication.to_string()));
        let recovered = read(
            async {
                let _ = timed_out();
                json(b"{\"state\":\"idle\"}")?;
                Err::<Printer, _>(Error::Unavailable)
            },
            |printer| printer,
            offline,
        )
        .await;
        assert_eq!(recovered.detail, Some(Error::Unavailable.to_string()));
    }
}
