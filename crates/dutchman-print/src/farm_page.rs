//! The read-only farm page. Its files are compiled in; the page itself reads the job API.
//!
//! Nothing here reads a printer or the saved files, so the page opens while either is broken.

use axum::extract::Request;
use axum::http::{header, HeaderValue, StatusCode};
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
pub(crate) fn blocked(config: &crate::ServerConfig) -> Option<Response> {
    if !config.farm_page {
        // The same reply as for a path that does not exist.
        return Some(StatusCode::NOT_FOUND.into_response());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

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
