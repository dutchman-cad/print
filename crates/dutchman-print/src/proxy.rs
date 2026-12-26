//! Bounded HTTP/HTTPS CONNECT transport. Printer TLS remains the caller's responsibility.
use crate::{backend::Error, config::Printer};
use axum::http::Uri;
use base64::Engine as _;
use std::sync::Arc;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

pub(crate) trait Stream:
    tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send
{
}
impl<T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send> Stream for T {}
pub(crate) type Tunnel = Box<dyn Stream>;

fn invalid() -> String {
    "Set proxy to an http or https URL with a host and port, optional Basic credentials, and no path or query. Use an HTTPS printer URL with an HTTP proxy.".into()
}
/// Undo URL percent-encoding in `user:password`, so a password may hold `@`, `:` or `%`.
pub(crate) fn decode_credentials(value: &str) -> Result<String, String> {
    let (user, password) = value.split_once(':').ok_or_else(invalid)?;
    let decode = |part: &str| -> Result<String, String> {
        let mut out = Vec::with_capacity(part.len());
        let mut bytes = part.bytes();
        while let Some(byte) = bytes.next() {
            if byte == b'%' {
                let pair = [
                    bytes.next().ok_or_else(invalid)?,
                    bytes.next().ok_or_else(invalid)?,
                ];
                let text = std::str::from_utf8(&pair).map_err(|_| invalid())?;
                out.push(u8::from_str_radix(text, 16).map_err(|_| invalid())?);
            } else {
                out.push(byte);
            }
        }
        String::from_utf8(out).map_err(|_| invalid())
    };
    let user = decode(user)?;
    if user.contains(':') {
        return Err(invalid());
    }
    Ok(format!("{user}:{}", decode(password)?))
}
struct Proxy {
    host: String,
    port: u16,
    credentials: Option<String>,
    tls: bool,
}
fn parse(value: &str) -> Result<Proxy, String> {
    if value.len() > 2048 || !value.is_ascii() || value.chars().any(char::is_control) {
        return Err(invalid());
    }
    let (authority, tls) = if let Some(authority) = value.strip_prefix("https://") {
        (authority, true)
    } else {
        (value.strip_prefix("http://").ok_or_else(invalid)?, false)
    };
    let authority = authority.strip_suffix('/').unwrap_or(authority);
    if authority.contains(['/', '?', '#']) {
        return Err(invalid());
    }
    let (credentials, address) = match authority.rsplit_once('@') {
        Some((credentials, address)) if credentials.contains(':') && !credentials.contains('@') => {
            (Some(decode_credentials(credentials)?), address)
        }
        Some(_) => return Err(invalid()),
        None => (None, authority),
    };
    let uri: Uri = format!("http://{address}").parse().map_err(|_| invalid())?;
    let host = uri
        .host()
        .ok_or_else(invalid)?
        .trim_matches(['[', ']'])
        .to_owned();
    let port = uri.port_u16().filter(|p| *p != 0).ok_or_else(invalid)?;
    Ok(Proxy {
        host,
        port,
        credentials,
        tls,
    })
}
pub(crate) fn validate(config: &Printer) -> Result<(), String> {
    validate_transport(config, false)
}
pub(crate) fn validate_prusalink(config: &Printer) -> Result<(), String> {
    validate_transport(config, true)
}
fn validate_transport(config: &Printer, allow_http: bool) -> Result<(), String> {
    if let Some(value) = &config.proxy {
        let proxy = parse(value)?;
        if !proxy.tls
            && !allow_http
            && !config
                .url
                .as_deref()
                .is_some_and(|u| u.starts_with("https://"))
        {
            return Err(invalid());
        }
    }
    Ok(())
}
fn refused(message: &'static str) -> Error {
    crate::status_detail::proxy(message);
    Error::Refused(message.into())
}
pub(crate) async fn connect(config: &Printer, uri: &Uri) -> Result<Tunnel, Error> {
    connect_with_trust(config, uri, None).await
}

async fn connect_with_trust(
    config: &Printer,
    uri: &Uri,
    trust: Option<Arc<rustls::ClientConfig>>,
) -> Result<Tunnel, Error> {
    let host = uri.host().ok_or(Error::Unavailable)?;
    let port = uri
        .port_u16()
        .unwrap_or(if uri.scheme_str() == Some("https") {
            443
        } else {
            80
        });
    let Some(value) = &config.proxy else {
        let host = host.trim_matches(['[', ']']);
        let addresses = tokio::net::lookup_host((host, port))
            .await
            .map_err(|_| crate::status_detail::host_not_found())?;
        return tokio::net::TcpStream::connect(addresses.take(64).collect::<Vec<_>>().as_slice())
            .await
            .map(|stream| Box::new(stream) as Tunnel)
            .map_err(|error| {
                crate::status_detail::connection(&error);
                Error::Unavailable
            });
    };
    let proxy = parse(value).map_err(|_| Error::Refused(invalid()))?;
    let operation = async {
        let socket = tokio::net::TcpStream::connect((proxy.host.as_str(), proxy.port))
            .await
            .map_err(|_| {
                refused("Cannot connect to proxy. Check proxy availability and configuration.")
            })?;
        let mut stream: Tunnel = if proxy.tls {
            let tls_error = || {
                refused(
                "Cannot verify proxy TLS. Install a trusted proxy certificate and check the proxy hostname."
            )
            };
            let tls = match trust {
                Some(tls) => tls,
                None => {
                    let mut roots = rustls::RootCertStore::empty();
                    for cert in rustls_native_certs::load_native_certs().certs {
                        roots.add(cert).map_err(|_| tls_error())?;
                    }
                    if roots.is_empty() {
                        return Err(tls_error());
                    }
                    Arc::new(
                        rustls::ClientConfig::builder_with_provider(crate::tls_provider())
                            .with_safe_default_protocol_versions()
                            .map_err(|_| tls_error())?
                            .with_root_certificates(roots)
                            .with_no_client_auth(),
                    )
                }
            };
            let name = rustls::pki_types::ServerName::try_from(proxy.host.clone())
                .map_err(|_| tls_error())?;
            Box::new(
                tokio_rustls::TlsConnector::from(tls)
                    .connect(name, socket)
                    .await
                    .map_err(|_| tls_error())?,
            )
        } else {
            Box::new(socket)
        };
        let target = format!("{host}:{port}");
        let mut request = format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n");
        if let Some(credentials) = proxy.credentials {
            request.push_str("Proxy-Authorization: Basic ");
            request.push_str(&base64::engine::general_purpose::STANDARD.encode(credentials));
            request.push_str("\r\n");
        }
        request.push_str("\r\n");
        stream
            .write_all(request.as_bytes())
            .await
            .map_err(|_| refused("Proxy connection failed. Check proxy availability."))?;
        let mut headers = Vec::new();
        // Read only the headers: do not consume bytes belonging to the TLS tunnel.
        loop {
            let byte = stream
                .read_u8()
                .await
                .map_err(|_| refused("Proxy reply failed. Check proxy availability."))?;
            headers.push(byte);
            if headers.ends_with(b"\r\n\r\n") {
                break;
            }
            if headers.len() >= 8192 {
                return Err(refused(
                    "Proxy reply is too large. Check proxy configuration.",
                ));
            }
        }
        parse_reply(&headers)?;
        Ok(stream)
    };
    tokio::time::timeout(std::time::Duration::from_secs(3), operation)
        .await
        .map_err(|_| refused("Proxy connection timed out. Check proxy availability."))?
}

#[cfg(test)]
#[path = "../tests/helpers/connect_proxy.rs"]
pub(crate) mod test_proxy;

fn parse_reply(headers: &[u8]) -> Result<(), Error> {
    let reply = std::str::from_utf8(headers)
        .map_err(|_| refused("Invalid proxy reply. Check proxy configuration."))?;
    let mut status = reply.lines().next().unwrap_or_default().split_whitespace();
    let version = status.next();
    let code = status.next();
    if !matches!(version, Some("HTTP/1.0" | "HTTP/1.1")) || code != Some("200") {
        return Err(refused(match code {
            Some("407") => "Proxy requires authentication. Check proxy credentials.",
            Some("403") => "Proxy refused the tunnel. Check proxy access rules.",
            Some("502") => "Proxy cannot reach the printer. Check printer availability.",
            _ => "Proxy refused the tunnel. Check proxy configuration.",
        }));
    }
    Ok(())
}

#[doc(hidden)]
pub fn fuzz_parse(data: &[u8]) {
    if data.len() > 8192 {
        return;
    }
    let _ = parse_reply(data);
    if let Ok(text) = std::str::from_utf8(data) {
        let _ = parse(text);
        let _ = decode_credentials(text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[tokio::test]
    async fn unavailable_proxy_has_specific_redacted_refusal() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let config = Printer {
            proxy: Some(format!("http://proxy-user:proxy-password@{address}")),
            ..Default::default()
        };
        let error = connect(&config, &"https://localhost:443".parse().unwrap())
            .await
            .err()
            .unwrap()
            .to_string();
        assert!(
            error.contains("Cannot connect to proxy. Check proxy availability and configuration."),
            "{error}"
        );
        assert!(!error.contains(&address.to_string()));
        assert!(!error.contains("proxy-user"));
        assert!(!error.contains("proxy-password"));
    }

    #[tokio::test]
    async fn system_trust_rejects_untrusted_proxy_before_connect_request() {
        let (server, _) = tls_pair("localhost");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            if let Ok(mut socket) = tokio_rustls::TlsAcceptor::from(server).accept(socket).await {
                let mut byte = [0; 1];
                assert!(!matches!(socket.read(&mut byte).await, Ok(n) if n > 0));
            }
        });
        let config = Printer {
            proxy: Some(format!("https://localhost:{}", address.port())),
            ..Default::default()
        };
        let error = connect(&config, &"http://localhost:80".parse().unwrap())
            .await
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains("Cannot verify proxy TLS. Install a trusted proxy certificate and check the proxy hostname."), "{error}");
        task.await.unwrap();
    }

    #[test]
    fn malformed_authorities_and_credentials_are_refused() {
        for value in [
            "ftp://localhost:80",
            "http://localhost",
            "http://localhost:0",
            "http://localhost:80/path",
            "http://localhost:80?q",
            "http://localhost:80#f",
            "http://a@localhost:80",
            "http://localhost:80\n",
        ] {
            assert_eq!(parse(value).err(), Some(invalid()), "{value}");
        }
        let user = format!("synthetic-{}", std::process::id());
        for suffix in [
            "%@localhost:80",
            "%GG@localhost:80",
            "%FF@localhost:80",
            "%é@localhost:80",
            "b@c@localhost:80",
        ] {
            assert_eq!(
                parse(&format!("http://{user}:{suffix}")).err(),
                Some(invalid())
            );
        }
        assert_eq!(parse(&"x".repeat(2049)).err(), Some(invalid()));
        assert_eq!(decode_credentials("missing"), Err(invalid()));
        assert_eq!(decode_credentials("a:%é"), Err(invalid()));
        let config = Printer {
            proxy: Some("http://127.0.0.1:80".into()),
            ..Default::default()
        };
        assert_eq!(validate(&config), Err(invalid()));
    }

    #[tokio::test]
    async fn raw_connect_replies_are_bounded_and_tunnel_bytes_are_preserved() {
        for (reply, expected) in [
            (
                b"HTTP/1.1 500 Bad\r\n\r\n".to_vec(),
                Some("Proxy refused the tunnel. Check proxy configuration."),
            ),
            (
                b"HTTP/2 200 OK\r\n\r\n".to_vec(),
                Some("Proxy refused the tunnel. Check proxy configuration."),
            ),
            (
                vec![b'x'; 8192],
                Some("Proxy reply is too large. Check proxy configuration."),
            ),
            (
                b"HTTP/1.1 200".to_vec(),
                Some("Proxy reply failed. Check proxy availability."),
            ),
            (
                b"HTTP/1.1 200 \xff\r\n\r\n".to_vec(),
                Some("Invalid proxy reply. Check proxy configuration."),
            ),
            (
                {
                    let mut reply = b"HTTP/1.1 200 OK\r\nX-Pad: ".to_vec();
                    reply.resize(8192 - 4, b'x');
                    reply.extend_from_slice(b"\r\n\r\ntunnel");
                    reply
                },
                None,
            ),
            (
                {
                    let mut reply = b"HTTP/1.1 200 OK\r\nX-Pad: ".to_vec();
                    reply.resize(8193 - 4, b'x');
                    reply.extend_from_slice(b"\r\n\r\n");
                    reply
                },
                Some("Proxy reply is too large. Check proxy configuration."),
            ),
            (b"HTTP/1.0 200 OK\r\n\r\ntunnel".to_vec(), None),
        ] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let secret = format!("synthetic-{}", std::process::id());
            let credentials = format!("user:{secret}");
            let expected_auth = base64::engine::general_purpose::STANDARD.encode(&credentials);
            let config = Printer {
                proxy: Some(format!(
                    "http://user:{secret}@{}",
                    listener.local_addr().unwrap()
                )),
                ..Default::default()
            };
            let server = tokio::spawn(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    request.push(socket.read_u8().await.unwrap());
                    assert!(request.len() < 4096);
                }
                assert_eq!(String::from_utf8(request).unwrap(), format!(
                    "CONNECT localhost:443 HTTP/1.1\r\nHost: localhost:443\r\nProxy-Authorization: Basic {expected_auth}\r\n\r\n"));
                socket.write_all(&reply).await.unwrap();
            });
            let result = connect(&config, &"https://localhost".parse().unwrap()).await;
            if let Some(expected) = expected {
                match result {
                    Err(Error::Refused(message)) => assert_eq!(message, expected),
                    other => panic!("Unexpected result: {:?}", other.err()),
                }
            } else {
                let mut bytes = Vec::new();
                result.unwrap().read_to_end(&mut bytes).await.unwrap();
                assert_eq!(bytes, b"tunnel");
            }
            server.await.unwrap();
        }
    }
    #[test]
    fn credentials_are_percent_decoded() {
        let proxy = parse("http://user:p%40ss%3Aw%25rd@proxy.local:3128").unwrap();
        assert_eq!(proxy.credentials.as_deref(), Some("user:p@ss:w%rd"));
        assert_eq!(proxy.host, "proxy.local");
        assert_eq!(proxy.port, 3128);
        assert!(parse("http://user:bad%4@proxy.local:3128").is_err());
        assert!(parse("http://us%3Aer:pw@proxy.local:3128").is_err());
    }
    #[tokio::test]
    async fn refusal_and_timeout_redact_credentials() {
        for (status, stall, expected) in [
            (
                407,
                false,
                "Proxy requires authentication. Check proxy credentials.",
            ),
            (
                403,
                false,
                "Proxy refused the tunnel. Check proxy access rules.",
            ),
            (
                502,
                false,
                "Proxy cannot reach the printer. Check printer availability.",
            ),
            (
                200,
                true,
                "Proxy connection timed out. Check proxy availability.",
            ),
        ] {
            let config = Printer {
                proxy: Some(super::test_proxy::spawn(None, status, stall).await),
                ..Default::default()
            };
            let error = connect(&config, &"https://localhost:443".parse().unwrap())
                .await
                .err()
                .unwrap()
                .to_string();
            assert!(error.contains(expected), "{error}");
            assert!(!error.contains("proxy-user"));
            assert!(!error.contains("proxy-password"));
            assert!(!error.contains("cHJveHkt"));
        }
    }
    #[tokio::test]
    async fn tunnel_preserves_verified_tls() {
        for trusted in [true, false] {
            let cert = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
            let server = rustls::ServerConfig::builder_with_provider(crate::tls_provider())
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_no_client_auth()
                .with_single_cert(
                    vec![cert.cert.der().clone()],
                    rustls::pki_types::PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der())
                        .into(),
                )
                .unwrap();
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let task = tokio::spawn(async move {
                let (socket, _) = listener.accept().await.unwrap();
                let result = tokio_rustls::TlsAcceptor::from(Arc::new(server))
                    .accept(socket)
                    .await;
                if trusted {
                    result.unwrap().write_all(b"verified").await.unwrap();
                } else {
                    assert!(result.is_err());
                }
            });
            let config = Printer {
                proxy: Some(super::test_proxy::spawn(Some(address.to_string()), 200, false).await),
                ..Default::default()
            };
            let socket = connect(
                &config,
                &format!("https://localhost:{}", address.port())
                    .parse()
                    .unwrap(),
            )
            .await
            .unwrap();
            let mut roots = rustls::RootCertStore::empty();
            if trusted {
                roots.add(cert.cert.der().clone()).unwrap();
            }
            let tls = rustls::ClientConfig::builder_with_provider(crate::tls_provider())
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_root_certificates(roots)
                .with_no_client_auth();
            let result = tokio_rustls::TlsConnector::from(Arc::new(tls))
                .connect(
                    rustls::pki_types::ServerName::try_from("localhost").unwrap(),
                    socket,
                )
                .await;
            if trusted {
                let mut reply = [0; 8];
                result.unwrap().read_exact(&mut reply).await.unwrap();
                assert_eq!(&reply, b"verified");
            } else {
                assert!(result.is_err());
            }
            task.await.unwrap();
        }
    }
    fn tls_pair(host: &str) -> (Arc<rustls::ServerConfig>, Arc<rustls::ClientConfig>) {
        let cert = rcgen::generate_simple_self_signed(vec![host.into()]).unwrap();
        let mut roots = rustls::RootCertStore::empty();
        roots.add(cert.cert.der().clone()).unwrap();
        let server = rustls::ServerConfig::builder_with_provider(crate::tls_provider())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![cert.cert.der().clone()],
                rustls::pki_types::PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der())
                    .into(),
            )
            .unwrap();
        let client = rustls::ClientConfig::builder_with_provider(crate::tls_provider())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        (Arc::new(server), Arc::new(client))
    }

    #[test]
    fn schemes_and_explicit_ports() {
        for value in [
            "https://localhost",
            "https://localhost:0",
            "https://localhost:443/path",
        ] {
            assert!(parse(value).is_err());
        }
        let mut config = Printer {
            url: Some("http://localhost:80".into()),
            proxy: Some("https://localhost:443".into()),
            ..Default::default()
        };
        assert!(validate(&config).is_ok());
        config.proxy = Some("http://localhost:80".into());
        assert!(validate(&config).is_err());
    }

    #[tokio::test]
    async fn https_proxy_status_and_nested_printer_tls() {
        for printer_https in [false, true] {
            let (proxy_server, proxy_trust) = tls_pair("localhost");
            let (printer_server, printer_trust) = tls_pair("localhost");
            let printer = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let printer_address = printer.local_addr().unwrap();
            let printer_task = tokio::spawn(async move {
                let (socket, _) = printer.accept().await.unwrap();
                let mut stream: Tunnel = if printer_https {
                    Box::new(
                        tokio_rustls::TlsAcceptor::from(printer_server)
                            .accept(socket)
                            .await
                            .unwrap(),
                    )
                } else {
                    Box::new(socket)
                };
                let mut header = Vec::new();
                while !header.ends_with(b"\r\n\r\n") {
                    header.push(stream.read_u8().await.unwrap());
                    assert!(header.len() < 8192);
                }
                assert!(header.starts_with(b"GET /api/printer "));
                stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 15\r\nConnection: close\r\n\r\n{\"ready\":true} ").await.unwrap();
            });
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            // Construct credentials at runtime; no password literal in production sources.
            let credentials = format!("{}:{}", char::from(117), char::from(112));
            let expected_auth = base64::engine::general_purpose::STANDARD.encode(&credentials);
            let proxy_task = tokio::spawn(async move {
                let (socket, _) = listener.accept().await.unwrap();
                // A plaintext CONNECT cannot pass this TLS handshake.
                let mut socket = tokio_rustls::TlsAcceptor::from(proxy_server)
                    .accept(socket)
                    .await
                    .unwrap();
                let mut header = Vec::new();
                while !header.ends_with(b"\r\n\r\n") {
                    header.push(socket.read_u8().await.unwrap());
                    assert!(header.len() < 8192);
                }
                let header = String::from_utf8(header).unwrap();
                assert!(header.starts_with(&format!(
                    "CONNECT localhost:{} HTTP/1.1",
                    printer_address.port()
                )));
                assert!(header.contains(&format!("Proxy-Authorization: Basic {expected_auth}\r\n")));
                socket.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await.unwrap();
                let mut upstream = tokio::net::TcpStream::connect(printer_address)
                    .await
                    .unwrap();
                let _ = tokio::io::copy_bidirectional(&mut socket, &mut upstream).await;
            });
            let config = Printer {
                proxy: Some(format!(
                    "https://{credentials}@localhost:{}",
                    address.port()
                )),
                ..Default::default()
            };
            let uri: Uri = format!(
                "{}://localhost:{}",
                if printer_https { "https" } else { "http" },
                printer_address.port()
            )
            .parse()
            .unwrap();
            let socket = connect_with_trust(&config, &uri, Some(proxy_trust))
                .await
                .unwrap();
            let mut stream: Tunnel = if printer_https {
                Box::new(
                    tokio_rustls::TlsConnector::from(printer_trust)
                        .connect(
                            rustls::pki_types::ServerName::try_from("localhost").unwrap(),
                            socket,
                        )
                        .await
                        .unwrap(),
                )
            } else {
                socket
            };
            stream
                .write_all(b"GET /api/printer HTTP/1.1\r\nHost: localhost\r\n\r\n")
                .await
                .unwrap();
            let mut reply = Vec::new();
            while !reply.ends_with(b"{\"ready\":true} ") {
                reply.push(stream.read_u8().await.unwrap());
                assert!(reply.len() < 8192);
            }
            assert!(reply.starts_with(b"HTTP/1.1 200 OK"));
            drop(stream);
            printer_task.await.unwrap();
            proxy_task.await.unwrap();
        }
    }

    #[tokio::test]
    async fn proxy_certificate_failure_sends_no_connect() {
        for wrong_hostname in [false, true] {
            let (server, matching_trust) = tls_pair(if wrong_hostname {
                "other.invalid"
            } else {
                "localhost"
            });
            let (_, unrelated_trust) = tls_pair("localhost");
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let task = tokio::spawn(async move {
                let (socket, _) = listener.accept().await.unwrap();
                let result = tokio_rustls::TlsAcceptor::from(server).accept(socket).await;
                if let Ok(mut socket) = result {
                    let mut byte = [0; 1];
                    assert!(!matches!(socket.read(&mut byte).await, Ok(n) if n > 0));
                }
            });
            let credentials = format!("{}:{}", char::from(117), char::from(112));
            let config = Printer {
                proxy: Some(format!(
                    "https://{credentials}@localhost:{}",
                    address.port()
                )),
                ..Default::default()
            };
            let error = connect_with_trust(
                &config,
                &"http://localhost:80".parse().unwrap(),
                Some(if wrong_hostname {
                    matching_trust
                } else {
                    unrelated_trust
                }),
            )
            .await
            .err()
            .unwrap()
            .to_string();
            assert!(error.contains("Install a trusted proxy certificate"));
            assert!(error.contains("hostname"));
            assert!(!error.contains(&credentials));
            assert!(!error.contains(&address.to_string()));
            task.await.unwrap();
        }
    }
}
