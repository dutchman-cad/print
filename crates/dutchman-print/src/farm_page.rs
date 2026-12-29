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
pub(crate) async fn page_for(session: Option<&crate::app::Session>) -> Response {
    let Some(session) = session else {
        return file("text/html; charset=utf-8", HTML);
    };
    let mut html = HTML.replace("<title>Print farm</title>", "<title>Dutchman Print</title>")
        .replace("<h1>Print farm</h1>", "<h1><img class=\"app-mark\" src=\"icon.png\" alt=\"\"> Dutchman Print</h1>")
        .replace("</head>", "<link rel=\"icon\" href=\"icon.png\" type=\"image/png\"><script src=\"app.js\" defer></script></head>");
    let demo = session.printer_form.as_ref().map_or_else(|| {
        session.demo_config.as_ref().map_or_else(String::new, |path| format!("<section><h2>Add your own printer</h2><p>Configuration: <code>{}</code>. For terminal setup, use init --force, then open Print again.</p></section>", crate::app::files::escape(&path.display().to_string())))
    }, |form| {
        format!(r#"<section id="printer-setup" aria-labelledby="add-printer"><h2 id="add-printer">Add your own printer</h2>
<p>Saving adds one printer to <code>{}</code>. Other printers and comments stay in place. Print starts again to read the file; prints already running go on. This form sets up files that are already sliced.</p>
<p id="printer-setup-note">Find a printer or enter its settings here.</p>
<button id="printer-find" type="button">Find printers on my network</button>
<button id="printer-manual" type="button">Enter it myself</button>
<ul id="printer-found"></ul><div id="printer-fields" hidden></div>
<p id="printer-result" role="status" aria-live="polite"></p>
<button id="printer-restart" type="button" hidden>Restart Print</button></section>"#, crate::app::files::escape(&form.path.display().to_string()))
    });
    if session.printer_form.is_some() {
        html = html.replace(
            "</head>",
            "<script src=\"printer.js\" defer></script></head>",
        );
    }
    let extra = format!(
        r#"{demo}
<section aria-labelledby="about"><h2 id="about">About Dutchman Print</h2>
<p>Version {}. Apache License 2.0. <a href="notices">License notices</a>.
Third-party notices are beside the program.</p>
<p>Print talks to the printers and services you set up, can look for printers on your local network when you ask, and sends nothing to Dutchman.</p>
<button id="quit-app" type="button">Quit Dutchman Print</button>
<div id="confirm-quit" hidden><p>Quit Dutchman Print? Prints already running go on.</p>
<button id="quit-confirm" type="button">Yes, quit Dutchman Print</button>
<button id="quit-back" type="button">Keep Print open</button></div>
<p id="quit-result" role="status"></p></section>"#,
        env!("CARGO_PKG_VERSION")
    );
    html = html.replace("</main>", &format!("{extra}</main>"));
    let mut response = ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], html).into_response();
    response.extensions_mut().insert(OwnFile);
    response
}
pub(crate) async fn printer_script() -> Response {
    file(
        "text/javascript; charset=utf-8",
        include_str!("farm_page/printer.js"),
    )
}
pub(crate) async fn icon() -> Response {
    let mut response = (
        [(header::CONTENT_TYPE, "image/png")],
        include_bytes!("../../../assets/icon/dutchman-print-64.png").as_slice(),
    )
        .into_response();
    response.extensions_mut().insert(OwnFile);
    response
}
pub(crate) async fn notices() -> Response {
    file("text/plain; charset=utf-8", include_str!("../../../NOTICE"))
}
pub(crate) async fn app_script() -> Response {
    file(
        "text/javascript; charset=utf-8",
        include_str!("farm_page/app.js"),
    )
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
    matches!(
        path,
        "/" | "/farm"
            | "/farm.js"
            | "/farm.css"
            | "/icon.png"
            | "/notices"
            | "/app.js"
            | "/printer.js"
    )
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
        for path in [
            "/",
            "/farm",
            "/farm.js",
            "/farm.css",
            "/icon.png",
            "/notices",
            "/app.js",
        ] {
            assert!(owns(path));
        }
        for path in ["", "/healthz", "/farm/", "/farm.js/x", "/api/v1/printers"] {
            assert!(!owns(path), "{path}");
        }
    }
}
