//! Bounded HTTP CONNECT transport. Printer TLS remains the caller's responsibility.
use crate::{backend::Error, config::Printer};
use axum::http::Uri;
use base64::Engine as _;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

fn invalid() -> String {
    "Set proxy to an http URL with a host and port, optional Basic credentials, and no path or query. Use an HTTPS printer URL.".into()
}
/// Undo URL percent-encoding in `user:password`, so a password may hold `@`, `:` or `%`.
fn decode_credentials(value: &str) -> Result<String, String> {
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
}
fn parse(value: &str) -> Result<Proxy, String> {
    if value.len() > 2048 || !value.is_ascii() || value.chars().any(char::is_control) {
        return Err(invalid());
    }
    let authority = value.strip_prefix("http://").ok_or_else(invalid)?;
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
        parse(value)?;
        if !allow_http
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
fn refused(message: &str) -> Error {
    Error::Refused(message.into())
}
pub(crate) async fn connect(config: &Printer, uri: &Uri) -> Result<tokio::net::TcpStream, Error> {
    let host = uri.host().ok_or(Error::Unavailable)?;
    let port = uri
        .port_u16()
        .unwrap_or(if uri.scheme_str() == Some("https") {
            443
        } else {
            80
        });
    let Some(value) = &config.proxy else {
        return tokio::net::TcpStream::connect((host.trim_matches(['[', ']']), port))
            .await
            .map_err(|_| Error::Unavailable);
    };
    let proxy = parse(value).map_err(|_| refused(&invalid()))?;
    let operation = async {
        let mut stream = tokio::net::TcpStream::connect((proxy.host.as_str(), proxy.port))
            .await
            .map_err(|_| {
                refused("Cannot connect to proxy. Check proxy availability and configuration.")
            })?;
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
        let reply = std::str::from_utf8(&headers)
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
        Ok(stream)
    };
    tokio::time::timeout(std::time::Duration::from_secs(3), operation)
        .await
        .map_err(|_| refused("Proxy connection timed out. Check proxy availability."))?
}

#[cfg(test)]
#[path = "../tests/helpers/connect_proxy.rs"]
pub(crate) mod test_proxy;

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn malformed_authorities_and_credentials_are_refused() {
        for value in [
            "https://localhost:80",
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
                    other => panic!("Unexpected result: {other:?}"),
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
            (407, false, "authentication"),
            (403, false, "refused"),
            (502, false, "cannot reach"),
            (200, true, "timed out"),
        ] {
            let config = Printer {
                proxy: Some(super::test_proxy::spawn(None, status, stall).await),
                ..Default::default()
            };
            let error = connect(&config, &"https://localhost:443".parse().unwrap())
                .await
                .unwrap_err()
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
}
