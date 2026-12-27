//! Service formats have not been tried with the real services yet. Redirects are never followed.
use super::{io, Config};
use axum::{
    body::Bytes,
    http::{Request, Uri},
};
use http_body_util::{BodyExt as _, Full, Limited};
use hyper_util::rt::TokioIo;
use std::{sync::Arc, time::Duration};
use tokio::io::{AsyncRead, AsyncWrite};
pub(super) const FAILED: &str =
    "Message delivery failed. Check the destination and credentials; printing is not affected.";
trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Stream for T {}
struct Driver(tokio::task::JoinHandle<()>);
impl Drop for Driver {
    fn drop(&mut self) {
        self.0.abort();
    }
}

struct Wire {
    uri: Uri,
    body: Vec<u8>,
    content_type: String,
    message: Option<String>,
    token: String,
    telegram: bool,
}
/// Header values must be plain ASCII on one line, so any other text is sent as an encoded word.
fn header_text(text: &str) -> String {
    use base64::Engine as _;
    if text.bytes().all(|b| (b' '..=b'~').contains(&b)) {
        return text.to_owned();
    }
    let encoded = base64::engine::general_purpose::STANDARD.encode(text);
    format!("=?UTF-8?B?{encoded}?=")
}
fn wire(config: &Config, text: &str, picture: Option<&[u8]>) -> Result<Wire, &'static str> {
    if text.len() > 2048
        || picture.is_some_and(|p| {
            p.len() > crate::thumbnail::MAX_BYTES || !p.starts_with(crate::thumbnail::PNG)
        })
    {
        return Err(FAILED);
    }
    let token = config.token.clone().unwrap_or_default();
    let telegram = config.kind == "telegram";
    let picture = picture.filter(|_| config.preview && super::preview::supports(&config.kind));
    let address = if telegram {
        if token.is_empty()
            || !token
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_:".contains(c))
        {
            return Err(FAILED);
        }
        format!(
            "https://api.telegram.org/bot{token}/{}",
            if picture.is_some() {
                "sendPhoto"
            } else {
                "sendMessage"
            }
        )
    } else {
        config.address.clone()
    };
    let uri: Uri = address.parse().map_err(|_| FAILED)?;
    let value = match config.kind.as_str() {
        "discord" => serde_json::json!({"content":text, "allowed_mentions":{"parse":[]}}),
        "telegram" => serde_json::json!({"chat_id":config.address,"text":text}),
        _ => serde_json::json!({"text":text}),
    };
    let mut body = if config.kind == "ntfy" {
        text.as_bytes().to_vec()
    } else {
        serde_json::to_vec(&value).map_err(|_| FAILED)?
    };
    let mut content_type = if config.kind == "ntfy" {
        "text/plain; charset=utf-8"
    } else {
        "application/json"
    }
    .to_owned();
    let mut message = None;
    if let Some(png) = picture {
        if config.kind == "ntfy" {
            body = png.to_vec();
            content_type = "image/png".into();
            message = Some(header_text(text));
        } else {
            let boundary = format!("print-{}", crate::new_job_id().map_err(|_| FAILED)?);
            body.clear();
            let fields = if telegram {
                vec![("chat_id", config.address.as_str()), ("caption", text)]
            } else {
                vec![("payload_json", "")]
            };
            for (name, field) in fields {
                body.extend_from_slice(
                    format!(
                        "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n"
                    )
                    .as_bytes(),
                );
                if name == "payload_json" {
                    body.extend(serde_json::to_vec(&value).map_err(|_| FAILED)?);
                } else {
                    body.extend_from_slice(field.as_bytes());
                }
                body.extend_from_slice(b"\r\n");
            }
            let name = if telegram { "photo" } else { "files[0]" };
            body.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"; filename=\"preview.png\"\r\nContent-Type: image/png\r\n\r\n").as_bytes());
            body.extend_from_slice(png);
            body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
            content_type = format!("multipart/form-data; boundary={boundary}");
        }
    }
    Ok(Wire {
        uri,
        body,
        content_type,
        message,
        token,
        telegram,
    })
}

pub(super) async fn send(config: &Config, text: &str) -> Result<(), &'static str> {
    send_picture(config, text, None).await
}
pub(super) async fn send_picture(
    config: &Config,
    text: &str,
    picture: Option<&[u8]>,
) -> Result<(), &'static str> {
    let config = config.resolved().await?;
    deliver(&wire(&config, text, picture)?).await
}
async fn deliver(wire: &Wire) -> Result<(), &'static str> {
    for attempt in 0..3u64 {
        let result = tokio::time::timeout(Duration::from_secs(10), request(wire)).await;
        let wait = match result {
            Ok(Ok((status, _))) if (200..300).contains(&status) => return Ok(()),
            Ok(Ok((status, retry))) if status == 429 || status >= 500 => {
                retry.unwrap_or(1 << attempt)
            }
            Ok(Ok(_)) => return Err(FAILED),
            _ => 1 << attempt,
        };
        // Do not retry earlier than requested. An excessive wait ends this event instead.
        if wait > 86400 {
            return Err(FAILED);
        }
        if attempt < 2 {
            tokio::time::sleep(Duration::from_secs(wait.max(1))).await;
        }
    }
    Err(FAILED)
}
fn retry_after(value: &str, now: time::OffsetDateTime) -> Option<u64> {
    if let Ok(seconds) = value.parse() {
        return Some(seconds);
    }
    let format = time::format_description::parse_borrowed::<1>(
        "[weekday repr:short], [day] [month repr:short] [year] [hour]:[minute]:[second] GMT",
    )
    .ok()?;
    let date = time::PrimitiveDateTime::parse(value, &format)
        .ok()?
        .assume_utc();
    Some(
        u64::try_from((date - now).whole_seconds().max(0))
            .ok()?
            .saturating_add(1),
    )
}
fn private(address: std::net::IpAddr) -> bool {
    match address {
        std::net::IpAddr::V4(ip) => ip.is_loopback() || ip.is_private(),
        std::net::IpAddr::V6(ip) => ip.is_loopback() || ip.is_unique_local(),
    }
}
async fn request(wire: &Wire) -> Result<(u16, Option<u64>), &'static str> {
    let uri = &wire.uri;
    if !matches!(uri.scheme_str(), Some("http" | "https"))
        || uri.authority().is_some_and(|a| a.as_str().contains('@'))
    {
        return Err(FAILED);
    }
    let host = uri.host().ok_or(FAILED)?.trim_matches(['[', ']']);
    let https = uri.scheme_str() == Some("https");
    let port = uri.port_u16().unwrap_or(if https { 443 } else { 80 });
    let dns_host = host.to_owned();
    let addresses = io::run(move || {
        use std::net::ToSocketAddrs as _;
        let addresses: Vec<_> = (dns_host.as_str(), port)
            .to_socket_addrs()?
            .take(17)
            .collect();
        Ok(addresses)
    })
    .await
    .map_err(|_| FAILED)?;
    if addresses.is_empty()
        || addresses.len() > 16
        || (!https && addresses.iter().any(|a| !private(a.ip())))
    {
        return Err(FAILED);
    }
    let address = addresses.first().ok_or(FAILED)?;
    let socket = tokio::net::TcpStream::connect(address)
        .await
        .map_err(|_| FAILED)?;
    let stream: Box<dyn Stream> = if https {
        let tls = io::run(|| {
            let mut roots = rustls::RootCertStore::empty();
            for cert in rustls_native_certs::load_native_certs().certs {
                roots.add(cert).map_err(std::io::Error::other)?;
            }
            rustls::ClientConfig::builder_with_provider(crate::tls_provider())
                .with_safe_default_protocol_versions()
                .map_err(std::io::Error::other)
                .map(|builder| builder.with_root_certificates(roots).with_no_client_auth())
        })
        .await
        .map_err(|_| FAILED)?;
        let name = rustls::pki_types::ServerName::try_from(host.to_owned()).map_err(|_| FAILED)?;
        Box::new(
            tokio_rustls::TlsConnector::from(Arc::new(tls))
                .connect(name, socket)
                .await
                .map_err(|_| FAILED)?,
        )
    } else {
        Box::new(socket)
    };
    let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(|_| FAILED)?;
    let _driver = Driver(tokio::spawn(async move {
        let _ = connection.await;
    }));
    let mut request = Request::post(uri.path_and_query().map_or("/", |p| p.as_str()))
        .header("host", uri.authority().ok_or(FAILED)?.as_str())
        .header("content-type", &wire.content_type);
    if !wire.token.is_empty() && !wire.telegram {
        request = request.header("authorization", format!("Bearer {}", wire.token));
    }
    if let Some(message) = &wire.message {
        request = request
            .header("message", message)
            .header("filename", "preview.png");
    }
    let response = sender
        .send_request(
            request
                .body(Full::new(Bytes::copy_from_slice(&wire.body)))
                .map_err(|_| FAILED)?,
        )
        .await
        .map_err(|_| FAILED)?;
    let retry = response
        .headers()
        .get("retry-after")
        .and_then(|s| s.to_str().ok())
        .and_then(|s| retry_after(s, time::OffsetDateTime::now_utc()));
    let status = response.status().as_u16();
    let body = Limited::new(response.into_body(), 65536)
        .collect()
        .await
        .map_err(|_| FAILED)?
        .to_bytes();
    if wire.telegram
        && (200..300).contains(&status)
        && serde_json::from_slice::<serde_json::Value>(&body)
            .ok()
            .and_then(|v| v.get("ok").and_then(serde_json::Value::as_bool))
            != Some(true)
    {
        return Err(FAILED);
    }
    Ok((status, retry))
}

#[cfg(test)]
pub(super) async fn send_to(
    config: &Config,
    text: &str,
    picture: Option<&[u8]>,
    endpoint: Uri,
) -> Result<(), &'static str> {
    let config = config.resolved().await?;
    let mut wire = wire(&config, text, picture)?;
    wire.uri = endpoint;
    deliver(&wire).await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn header_text_is_always_a_valid_header() {
        assert_eq!(header_text("Done: bracket"), "Done: bracket");
        assert_eq!(header_text("é\nb"), "=?UTF-8?B?w6kKYg==?=");
        for text in ["Käsebrett fertig", "two\r\nlines: x", "done \u{1F600}"] {
            assert!(axum::http::HeaderValue::from_str(&header_text(text)).is_ok());
        }
    }
    #[test]
    fn retry_dates_and_private_networks() {
        let now = time::OffsetDateTime::from_unix_timestamp(0).unwrap();
        assert_eq!(retry_after("12", now), Some(12));
        assert_eq!(retry_after("Thu, 01 Jan 1970 00:00:10 GMT", now), Some(11));
        assert_eq!(retry_after("broken", now), None);
        assert!(private("127.0.0.1".parse().unwrap()));
        assert!(private("10.0.0.1".parse().unwrap()));
        assert!(!private("192.0.2.1".parse().unwrap()));
        assert!(!private("::ffff:192.0.2.1".parse().unwrap()));
    }
}
