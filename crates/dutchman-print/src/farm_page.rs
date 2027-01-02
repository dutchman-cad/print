//! The read-only farm page. Its files are compiled in; the page itself reads the job API.
//!
//! Nothing here reads a printer or the saved files, so the page opens while either is broken.

use axum::extract::Request;
use axum::http::{header, HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

const HTML: &str = include_str!("farm_page/farm.html");
const WORDS: &str = include_str!("farm_page/words.js");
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
const HOW_TO_PRINT: &str = r#"  <p>Send a sliced file here from SolidCraft or your slicer, start it once the bed is clear, and watch it print.</p>
  <p class="links"><a href="https://github.com/dutchman-cad/print/blob/main/docs/farm.md#using-it-from-solidcraft" target="_blank" rel="noreferrer">Print from SolidCraft (instructions on the web)</a>
    <a href="https://github.com/dutchman-cad/print/blob/main/docs/print.md#upload-from-a-slicer" target="_blank" rel="noreferrer">Print from your slicer's Upload button (instructions on the web)</a></p>"#;

/// Replaces everything from `from` up to `to`, which stays.
fn replace_part(text: &str, from: &str, to: &str, new: &str) -> String {
    let Some((before, rest)) = text.split_once(from) else {
        return text.to_owned();
    };
    let Some((_, after)) = rest.split_once(to) else {
        return text.to_owned();
    };
    format!("{before}{new}{to}{after}")
}
pub(crate) async fn page_for(session: Option<&crate::app::Session>) -> Response {
    let Some(session) = session else {
        return file("text/html; charset=utf-8", HTML);
    };
    let mut html = HTML.replace("<title>Print farm</title>", "<title>Dutchman Print</title>")
        .replace("<h1>Print farm</h1>", "<h1><img class=\"app-mark\" src=\"icon.png\" alt=\"\"> Dutchman Print</h1>")
        // An id is only for the command line, so this page keeps it under Details.
        .replace("<ul id=\"printer-list\"", "<ul id=\"printer-list\" data-app=\"yes\"")
        .replace("</head>", "<link rel=\"icon\" href=\"icon.png\" type=\"image/png\"><script src=\"app.js\" defer></script><script src=\"update.js\" defer></script></head>");
    let setup = session.printer_form.as_ref().map_or_else(|| {
        session.demo_config.as_ref().map_or_else(String::new, |path| format!("<section><h2>Add your own printer</h2><p>Configuration: <code>{}</code>. For terminal setup, use init --force, then open Print again.</p></section>", crate::app::files::escape(&path.display().to_string())))
    }, |form| {
        format!(r#"<section id="printer-setup" hidden aria-labelledby="add-printer"><h2 id="add-printer" tabindex="-1">Add your own printer</h2>
<p id="printer-setup-note">Find a printer or enter its settings here.</p>
<button id="printer-find" type="button">Find printers on my network</button>
<button id="printer-manual" type="button">Enter it myself</button>
<ul id="printer-found"></ul><div id="printer-fields" hidden></div>
<p id="printer-result" role="status" aria-live="polite"></p>
<button id="printer-restart" type="button" hidden>Restart Print</button>
<details><summary>Details</summary><p>Your printers are saved in <code>{}</code>. Other printers and comments in it stay in place. Print then starts again by itself; prints already running go on.</p></details></section>"#, crate::app::files::escape(&form.path.display().to_string()))
    });
    if session.printer_form.is_some() {
        html = html.replace(
            "</head>",
            "<script src=\"printer.js\" defer></script></head>",
        );
    }
    // Everything a new person needs is above the printers: how to print, and the first step.
    let add = if session.printer_form.is_some() {
        "\n  <button id=\"open-setup\" class=\"primary\" type=\"button\" aria-controls=\"printer-setup\">Add a printer</button>"
    } else {
        ""
    };
    html = replace_part(
        &html,
        "  <p class=\"only-shows\">",
        "</header>",
        &format!("{HOW_TO_PRINT}{add}\n"),
    );
    // Only while the config holds nothing but the simulated printer.
    let simulated = session.demo_config.is_some();
    if simulated {
        html = html
            .replace("data-app=\"yes\"", "data-app=\"yes\" data-simulated=\"yes\"")
            .replace("    <ul id=\"printer-list\"", "    <p><button id=\"demo-print\" type=\"button\">Try a demo print</button> <span id=\"demo-result\" role=\"status\"></span></p>\n    <ul id=\"printer-list\"");
    } else {
        html = html.replace(
            "    <ul id=\"printer-list\"",
            "    <p id=\"stop-hint\" hidden>To stop a print, use Stop on the printer, in SolidCraft, or run <code>dutchman-print stop</code> with the printer's id (under Details).</p>\n    <ul id=\"printer-list\"",
        );
    }
    let only = if simulated {
        "The demo print runs on the simulated printer only. This page never starts, pauses, or stops a real printer."
    } else {
        "This page only shows your printers. It never starts, pauses, or stops one."
    };
    html = html.replacen(
        "role=\"list\"></ul>",
        &format!("role=\"list\"></ul>\n    <p class=\"quiet\">{only}</p>"),
        1,
    );
    html = html.replace("<main>", &format!("<main>{setup}"));
    html = html.replace("<main>", "<main><p id=\"update-news\" class=\"quiet\" role=\"status\" hidden><span id=\"update-title\"></span> <a id=\"update-link\" target=\"_blank\" rel=\"noreferrer\">See what's new and download</a> <button id=\"update-dismiss\" type=\"button\">Not now</button></p>");
    let about = format!(
        r#"<section aria-labelledby="about"><h2 id="about">About Dutchman Print</h2>
<p>Version {}. Apache License 2.0. <a href="notices" target="_blank">License notices</a>.
Third-party notices are beside the program.</p>
<p>Print talks only to the printers and services you set up; the app also asks GitHub once a day whether there is a new version, and that request says nothing about you or your printers (GitHub sees your internet address, like any website). Local printer discovery runs only when you ask. Print sends nothing to Dutchman.</p>
<p><label class="check"><input id="update-enabled" type="checkbox" disabled> Check once a day for a new version</label></p>
<p id="update-status" class="quiet">Waiting to check for a new version.</p>
<p id="update-checked" class="quiet"></p>
<button id="quit-app" type="button">Quit Dutchman Print</button>
<div id="confirm-quit" hidden><p>Quit Dutchman Print? Prints already running go on.</p>
<button id="quit-confirm" type="button">Yes, quit Dutchman Print</button>
<button id="quit-back" type="button">Keep Print open</button></div>
<p id="quit-result" role="status"></p></section>"#,
        env!("CARGO_PKG_VERSION")
    );
    html = html.replace("</main>", &format!("{about}</main>"));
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
pub(crate) async fn update_script() -> Response {
    file(
        "text/javascript; charset=utf-8",
        include_str!("farm_page/update.js"),
    )
}
pub(crate) async fn words() -> Response {
    file("text/javascript; charset=utf-8", WORDS)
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
            | "/words.js"
            | "/farm.js"
            | "/farm.css"
            | "/icon.png"
            | "/notices"
            | "/app.js"
            | "/update.js"
            | "/app/update"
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
            "/words.js",
            "/farm.js",
            "/farm.css",
            "/icon.png",
            "/notices",
            "/app.js",
            "/update.js",
            "/app/update",
        ] {
            assert!(owns(path));
        }
        for path in ["", "/healthz", "/farm/", "/farm.js/x", "/api/v1/printers"] {
            assert!(!owns(path), "{path}");
        }
    }
}
