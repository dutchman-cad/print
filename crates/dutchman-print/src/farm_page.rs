//! The read-only farm page. Its files are compiled in; the page itself reads the job API.
//!
//! Nothing here reads a printer or the saved files, so the page opens while either is broken.

use axum::extract::Request;
use axum::http::{header, uri::Authority, HeaderMap, HeaderValue, StatusCode, Uri};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

const HTML: &str = include_str!("farm_page/farm.html");
const SCRIPT: &str = include_str!("farm_page/farm.js");
const STYLE: &str = include_str!("farm_page/farm.css");

/// Marks the page's own files, which need a different policy from the API's replies.
#[derive(Clone)]
struct OwnFile;

fn file(kind: &'static str, text: &'static str) -> Response {
    let mut response = ([(header::CONTENT_TYPE, kind)], text).into_response();
    response.extensions_mut().insert(OwnFile);
    response
}
pub(crate) async fn page() -> Response {
    file("text/html; charset=utf-8", HTML)
}
pub(crate) async fn script() -> Response {
    file("text/javascript; charset=utf-8", SCRIPT)
}
pub(crate) async fn style() -> Response {
    file("text/css; charset=utf-8", STYLE)
}

/// Runs outside the shared security headers, which would otherwise block the page's files.
pub(crate) async fn policy(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    if response.extensions().get::<OwnFile>().is_some() {
        // Only files and answers from this service: nothing inline, nothing from elsewhere, no forms.
        response.headers_mut().insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static(
                "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; connect-src 'self'; form-action 'none'; frame-ancestors 'none'; base-uri 'none'",
            ),
        );
    }
    response
}

/// Whether this path belongs to the page. Keep in step with the routes in server.rs.
pub(crate) fn owns(path: &str) -> bool {
    matches!(path, "/" | "/farm" | "/farm.js" | "/farm.css")
}

/// Why the page is not shown for this request, after the login check.
pub(crate) fn blocked(headers: &HeaderMap, config: &crate::ServerConfig) -> Option<Response> {
    if !config.farm_page {
        // The same reply as for a path that does not exist.
        return Some(StatusCode::NOT_FOUND.into_response());
    }
    // A password already keeps other sites out: a browser sends it to this address only.
    if config.login.is_none() && !known_host(headers, &config.public_origin) {
        return Some(
            (
                StatusCode::FORBIDDEN,
                "Open the farm page by this computer's IP address or local name, or start the service with --public-origin for this address.",
            )
                .into_response(),
        );
    }
    None
}

/// Whether the address in the browser is one that only the local network can point here.
/// A public name could belong to another site that resolves it to this computer.
fn known_host(headers: &HeaderMap, public_origin: &[String]) -> bool {
    // Browsers always send Host. Like the API, allow clients that do not.
    let Some(value) = headers.get(header::HOST) else {
        return true;
    };
    let Some(authority) = value
        .to_str()
        .ok()
        .filter(|text| !text.contains('@'))
        .and_then(|text| text.parse::<Authority>().ok())
    else {
        return false;
    };
    let host = authority.host().trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty() {
        return false;
    }
    let bare = host
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(&host);
    if bare.parse::<std::net::IpAddr>().is_ok() {
        return true;
    }
    // Names without a dot, and these endings, cannot be registered on the internet.
    let local = !host.contains(['.', ':'])
        || [".local", ".localhost", ".lan", ".internal", ".home.arpa"]
            .iter()
            .any(|ending| host.ends_with(ending));
    local
        || public_origin.iter().any(|origin| {
            origin
                .parse::<Uri>()
                .ok()
                .and_then(|uri| uri.host().map(|name| name.eq_ignore_ascii_case(&host)))
                .unwrap_or(false)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn known(host: &str) -> bool {
        let mut headers = HeaderMap::new();
        headers.insert(header::HOST, host.parse().unwrap());
        known_host(&headers, &["https://cad.example.org".into()])
    }

    #[test]
    fn local_addresses_and_public_origins_are_known() {
        for host in [
            "127.0.0.1:8730",
            "192.168.1.20:8730",
            "[::1]:8730",
            "[fd00::12]",
            "localhost:8730",
            "farmbox:8730",
            "FarmBox.local:8730",
            "farmbox.local.:8730",
            "farmbox.lan",
            "farmbox.home.arpa",
            "cad.example.org",
            "CAD.example.org:443",
        ] {
            assert!(known(host), "{host}");
        }
        assert!(known_host(&HeaderMap::new(), &[]));
    }

    #[test]
    fn public_names_are_not_known() {
        for host in [
            "evil.example:8730",
            "127.0.0.1.evil.example",
            "localhost.evil.example",
            "cad.example.org.evil.example",
            "user@127.0.0.1",
        ] {
            assert!(!known(host), "{host}");
        }
    }

    #[test]
    fn only_the_pages_own_paths_are_claimed() {
        for path in ["/", "/farm", "/farm.js", "/farm.css"] {
            assert!(owns(path));
        }
        for path in ["", "/healthz", "/farm/", "/farm.js/x", "/api/v1/printers"] {
            assert!(!owns(path), "{path}");
        }
    }
}
