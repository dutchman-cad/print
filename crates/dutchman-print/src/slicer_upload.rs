//! Uploads from a slicer's own "Upload" button: the `[slicer_upload]` settings, the key that
//! names the printer, and what the slicer's form may ask for. The two routes follow the part of
//! OctoPrint's public REST API documentation that such a button uses. They only store a job for
//! review, exactly as `POST /api/v1/jobs` does.

use std::collections::{BTreeMap, HashSet};
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};
use std::time::Duration;

use axum::body::{Body, Bytes, HttpBody};
use axum::extract::Request;
use axum::http::{HeaderMap, Method, StatusCode};
use dutchman_serve::hardening;
use hyper::body::Frame;
use sha2::{Digest as _, Sha256};

use crate::config::Config;
use crate::upload::ModelKind;

const MIN_KEY: usize = 16;
const MAX_KEY: usize = 256;

/// The `[slicer_upload]` table. It has no `Debug`, so its keys cannot be printed by accident.
#[derive(Clone, Default, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Section {
    #[serde(default)]
    pub enabled: bool,
    /// Printer id = key.
    #[serde(default)]
    pub keys: BTreeMap<String, String>,
}

/// Names the table to correct. The general parser message only points at the printers.
pub(crate) fn diagnose(text: &str) -> Result<(), String> {
    let Ok(table) = text.parse::<toml::Table>() else {
        return Ok(());
    };
    match table.get("slicer_upload") {
        Some(section) if section.clone().try_into::<Section>().is_err() => Err("Cannot read [slicer_upload]. Set enabled to true or false. In [slicer_upload.keys], write one line per printer: its id = \"its key\".".into()),
        _ => Ok(()),
    }
}

/// Adds every value in the table that could be a key, also when the table is not valid.
pub(crate) fn private_strings(table: &toml::Table, found: &mut Vec<String>) {
    let mut pending: Vec<&toml::Value> = table.get("slicer_upload").into_iter().collect();
    while let Some(value) = pending.pop() {
        match value {
            toml::Value::String(text) if !text.is_empty() => found.push(text.clone()),
            toml::Value::Table(values) => pending.extend(values.values()),
            toml::Value::Array(values) => pending.extend(values),
            _ => {}
        }
    }
}

/// Checks the table against the configured printers. Messages never repeat a key, nor an id that
/// is not a printer's, because the two may have been swapped.
pub(crate) fn validate(config: &Config) -> Result<(), String> {
    let section = &config.slicer_upload;
    if section.enabled && section.keys.is_empty() {
        return Err("Slicer upload is on, but no printer has a key. Add a [slicer_upload.keys] table with one line per printer: its id = \"its key\".".into());
    }
    let mut seen = HashSet::new();
    for (id, key) in &section.keys {
        let Some(printer) = config.printers.iter().find(|printer| printer.id == *id) else {
            return Err("[slicer_upload.keys] has a line for a printer that is not in this config. Start each line with a configured printer id.".into());
        };
        if config.backend.kind == "printers" && crate::config::sliceless(printer) {
            return Err(format!("Print only monitors printer {id}, so it cannot take files from a slicer. Remove its line from [slicer_upload.keys]."));
        }
        if !(MIN_KEY..=MAX_KEY).contains(&key.len()) || !key.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(format!("The slicer upload key of printer {id} cannot be used. Make a random key of {MIN_KEY} to {MAX_KEY} letters, digits, or symbols, without spaces."));
        }
        if !seen.insert(key) {
            return Err(format!("Printer {id} has the same slicer upload key as another printer. The key decides which printer gets the file, so give each printer its own."));
        }
    }
    Ok(())
}

/// The keys the service accepts, kept only as digests. Empty while the feature is off.
#[derive(Clone, Default)]
pub struct Keys(Vec<([u8; 32], String)>);

fn digest(key: &[u8]) -> [u8; 32] {
    Sha256::digest(key).into()
}

impl Keys {
    pub fn new(config: &Config) -> Self {
        let section = &config.slicer_upload;
        if !section.enabled {
            return Self::default();
        }
        Self(
            section
                .keys
                .iter()
                .map(|(id, key)| (digest(key.as_bytes()), id.clone()))
                .collect(),
        )
    }

    /// The printer whose key this request carries. Every key is compared, in constant time.
    fn printer(&self, headers: &HeaderMap) -> Option<&str> {
        let mut sent = headers.get_all("x-api-key").iter();
        let key = digest(sent.next()?.as_bytes());
        if sent.next().is_some() {
            return None;
        }
        let mut found = None;
        for (known, printer) in &self.0 {
            if hardening::same(known, &key) {
                found = Some(printer.as_str());
            }
        }
        found
    }
}

/// What the guard does with a request.
pub(crate) enum Gate {
    /// Not a slicer route: the service's own login decides.
    Other,
    /// A slicer route while the feature is off: the login decides, then the answer is 404.
    Off,
    /// One of the two slicer routes, with a printer's key. The key replaces the login here only.
    Open,
    Closed(StatusCode, &'static str),
}

pub(crate) fn gate(keys: &Keys, request: &mut Request) -> Gate {
    let path = request.uri().path();
    if path != "/slicer" && !path.starts_with("/slicer/") {
        return Gate::Other;
    }
    if keys.0.is_empty() {
        return Gate::Off;
    }
    let known = match *request.method() {
        Method::GET => path == "/slicer/api/version",
        Method::POST => path == "/slicer/api/files/local",
        _ => false,
    };
    if !known {
        return Gate::Closed(
            StatusCode::NOT_FOUND,
            "Print has only the test and the upload for slicers here. In the slicer, choose the OctoPrint host type and an address that ends in /slicer.",
        );
    }
    let Some(printer) = keys.printer(request.headers()) else {
        return Gate::Closed(
            StatusCode::FORBIDDEN,
            "The API key is missing or wrong. In the slicer, enter this printer's key from [slicer_upload.keys] in Print's config.",
        );
    };
    let form = Form {
        printer: printer.to_owned(),
        start: false,
    };
    request.extensions_mut().insert(form);
    Gate::Open
}

/// A slicer's upload form. Only the guard creates it, so the key alone decides the printer.
#[derive(Clone)]
pub(crate) struct Form {
    pub(crate) printer: String,
    start: bool,
}

impl Form {
    /// Takes a form field other than the file. Print has no folders and no other use for the
    /// rest, so everything but a wish to start is ignored.
    pub(crate) fn field(&mut self, name: &str, value: &[u8]) {
        let off = matches!(
            value.trim_ascii().to_ascii_lowercase().as_slice(),
            b"" | b"false" | b"0" | b"no" | b"off"
        );
        self.start |= matches!(name, "print" | "select") && !off;
    }

    /// Refuses a wish to start. Slicers do not show the answer to an upload that worked, so
    /// storing the file would leave the person waiting for a print that never begins.
    pub(crate) fn check_start(&self) -> Result<(), &'static str> {
        if self.start {
            return Err("Print never starts a print from a slicer. The file was not kept, and nothing was sent to the printer. Use the slicer's Upload button without printing, then find the job with `dutchman-print jobs` and start it through the queue.");
        }
        Ok(())
    }

    /// Refuses a model that Print would have to slice, or slice again.
    pub(crate) fn check_kind(kind: ModelKind, takes_gcode: bool) -> Result<(), &'static str> {
        match kind {
            ModelKind::Stl => Err("An STL is not sliced. Slice it, then upload the G-code from the slicer."),
            ModelKind::ThreeMf if takes_gcode => Err("This printer takes text G-code from a slicer, not a 3MF. Upload the sliced .gcode file."),
            _ => Ok(()),
        }
    }

    /// Refuses a project that still needs slicing, and a 3MF with several sliced plates, since a
    /// slicer cannot say which one to print. Other files are not opened.
    pub(crate) fn check_sliced(
        kind: ModelKind,
        path: &std::path::Path,
    ) -> Result<(), &'static str> {
        if kind != ModelKind::ThreeMf {
            return Ok(());
        }
        // A file that cannot be read here is refused by the checks that follow.
        match crate::slicer::output::sliced_plates(path).map(|plates| plates.len()) {
            Ok(0) => Err("This 3MF is a project that is not sliced yet. Slice the plate, then upload the sliced .gcode.3mf file."),
            Ok(2..) => Err("This 3MF has several sliced plates, and a slicer cannot say which one to print. Export one sliced plate and upload that."),
            _ => Ok(()),
        }
    }
}

/// The rest of an upload after it was refused. A slicer sends its whole file before it reads the
/// answer, and closing the connection on it would hide the reason from the person.
pub(crate) struct Rest(Arc<Mutex<Option<Body>>>);

struct Shared(Arc<Mutex<Option<Body>>>);

fn poll(
    shared: &Mutex<Option<Body>>,
    context: &mut Context<'_>,
) -> Poll<Option<Result<Frame<Bytes>, axum::Error>>> {
    let mut slot = shared.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(body) = slot.as_mut() else {
        return Poll::Ready(None);
    };
    let next = Pin::new(body).poll_frame(context);
    // Never read a body again after its end or an error.
    if matches!(next, Poll::Ready(None | Some(Err(_)))) {
        *slot = None;
    }
    next
}

impl HttpBody for Shared {
    type Data = Bytes;
    type Error = axum::Error;
    fn poll_frame(
        self: Pin<&mut Self>,
        context: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, axum::Error>>> {
        poll(&self.0, context)
    }
}

impl Rest {
    /// Keeps hold of the body while the usual upload path reads it.
    pub(crate) fn of(request: Request) -> (Request, Self) {
        let (parts, body) = request.into_parts();
        let shared = Arc::new(Mutex::new(Some(body)));
        let body = Body::new(Shared(shared.clone()));
        (Request::from_parts(parts, body), Self(shared))
    }

    /// Reads and drops what is left, within `limit` bytes and `time`.
    pub(crate) async fn discard(self, limit: u64, time: Duration) {
        let read = async {
            let mut total = 0u64;
            while let Some(Ok(frame)) = std::future::poll_fn(|context| poll(&self.0, context)).await
            {
                let bytes = frame.data_ref().map_or(0, |data| data.len() as u64);
                total = total.saturating_add(bytes);
                if total > limit {
                    break;
                }
            }
        };
        let _ = tokio::time::timeout(time, read).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "synthetic-slicer-key-1";

    fn config(rest: &str) -> String {
        format!("[backend]\nkind='simulated'\n[[printers]]\nid='demo'\nname='Demo'\nmodel='M'\n[[printers]]\nid='twin'\nname='Twin'\nmodel='M'\n{rest}")
    }
    fn refusal(text: &str) -> String {
        Config::from_text(text, None).err().unwrap_or_default()
    }

    #[test]
    fn settings_are_off_by_default_and_refusals_never_show_a_key() {
        for (rest, keys) in [
            (String::new(), 0),
            ("[slicer_upload]\n".into(), 0),
            (format!("[slicer_upload.keys]\ndemo='{KEY}'\n"), 0),
            (format!("[slicer_upload]\nenabled=true\n[slicer_upload.keys]\ndemo='{KEY}'\ntwin='{KEY}2'\n"), 2),
        ] {
            let config = Config::from_text(&config(&rest), None).unwrap();
            assert_eq!(Keys::new(&config).0.len(), keys, "{rest}");
        }
        for (rest, part) in [
            ("enabled=true\n".to_owned(), "no printer has a key"),
            (format!("enabled='{KEY}'\n"), "Cannot read [slicer_upload]"),
            (format!("key='{KEY}'\n"), "Cannot read [slicer_upload]"),
            (format!("keys=['{KEY}']\n"), "Cannot read [slicer_upload]"),
            (
                format!("[slicer_upload.keys]\nother='{KEY}'\n"),
                "not in this config",
            ),
            (
                format!("[slicer_upload.keys]\n{KEY}='demo'\n"),
                "not in this config",
            ),
            (
                "[slicer_upload.keys]\ndemo='fifteen-letters'\n".into(),
                "cannot be used",
            ),
            (
                format!("[slicer_upload.keys]\ndemo='{KEY} {KEY}'\n"),
                "cannot be used",
            ),
            (
                format!("[slicer_upload.keys]\ndemo='{}'\n", "k".repeat(257)),
                "cannot be used",
            ),
            (
                format!("[slicer_upload.keys]\ndemo='{KEY}'\ntwin='{KEY}'\n"),
                "same slicer upload key",
            ),
        ] {
            let error = refusal(&config(&format!("[slicer_upload]\n{rest}")));
            assert!(error.contains(part), "{rest}: {error}");
            assert!(
                !error.contains(KEY) && !error.contains("fifteen-letters"),
                "{error}"
            );
        }
        let long = format!("[slicer_upload.keys]\ndemo='{}'\n", "k".repeat(256));
        assert_eq!(refusal(&config(&long)), "");
        let exact = "[slicer_upload.keys]\ndemo='sixteen-letters!'\n";
        assert_eq!(refusal(&config(exact)), "");
    }

    #[test]
    fn a_monitoring_only_printer_takes_no_key() {
        let error = refusal(&format!("[backend]\nkind='printers'\n[[printers]]\nid='p'\nname='P'\nmodel='M'\nkind='snapmaker-j1'\nhost='127.0.0.1'\n[slicer_upload.keys]\np='{KEY}'\n"));
        assert!(error.contains("only monitors printer p"), "{error}");
    }

    #[test]
    fn keys_are_private_values_and_a_reused_key_is_hidden_in_other_errors() {
        let keys = format!("[slicer_upload.keys]\ndemo='{KEY}'\n");
        let parsed = Config::from_text(&config(&keys), None).unwrap();
        assert!(parsed.private_values().contains(&KEY.to_owned()));
        let reused = config(&keys)
            .replace("name='Twin'\n", "")
            .replace("'twin'", &format!("'{KEY}'"));
        let error = refusal(&reused);
        assert!(
            error.contains("missing name") && error.contains("[redacted]"),
            "{error}"
        );
        assert!(!error.contains(KEY), "{error}");
    }

    #[test]
    fn only_a_clear_no_counts_as_not_starting() {
        for (name, value, start) in [
            ("print", "false", false),
            ("print", " False ", false),
            ("select", "", false),
            ("path", "true", false),
            ("print", "true", true),
            ("select", "TRUE", true),
            ("print", "maybe", true),
        ] {
            let mut form = Form {
                printer: "demo".into(),
                start: false,
            };
            form.field(name, value.as_bytes());
            form.field("print", b"false");
            assert_eq!(form.check_start().is_err(), start, "{name}={value}");
        }
    }
}
