//! Backend-neutral printing companion. See `docs/print.md`.

// Keep production code panic-free, including when compiled by integration tests.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unreachable
)]
#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing,
        clippy::unreachable
    )
)]

pub mod backend;
pub mod bambu;
pub mod check;
pub mod config;
pub mod confirmation;
pub mod duet;
pub mod elegoo_sdcp;
pub mod error_reply;
pub mod history;
mod history_pending;
pub mod init;
pub mod moonraker;
pub mod octoprint;
pub mod printers;
mod progress;
mod proxy;
pub mod prusalink;
pub mod repetier;
pub mod safety;
#[doc(hidden)]
pub mod save_health;
mod server;
pub mod simulated;
pub mod slicer;
pub mod snapmaker;
mod status_detail;
pub mod upload;

pub use server::{router, router_with_shutdown, ServerConfig, StorageConfig};

use backend::Printer;

/// The TLS crypto provider for every printer connection: aws-lc-rs, offering the same key
/// exchange groups in the same order as the earlier ring provider (X25519, P-256, P-384), so the
/// handshake a printer sees is unchanged. Post-quantum groups stay off until printers are checked.
pub(crate) fn tls_provider() -> std::sync::Arc<rustls::crypto::CryptoProvider> {
    use rustls::crypto::aws_lc_rs::{self, kx_group};
    std::sync::Arc::new(rustls::crypto::CryptoProvider {
        kx_groups: vec![kx_group::X25519, kx_group::SECP256R1, kx_group::SECP384R1],
        ..aws_lc_rs::default_provider()
    })
}

pub fn new_job_id() -> Result<String, String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| "Cannot create a job id. Try again.")?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Service jobs use generated 128-bit lowercase hexadecimal ids, never path components
/// supplied by a request or restored state without checking them first.
pub(crate) fn validate_job_id(id: &str) -> Result<(), &'static str> {
    if id.len() != 32
        || !id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err("Use a generated job id of 32 lowercase hexadecimal characters.");
    }
    Ok(())
}

/// The single boundary for joining a service job id to the configured private data folder.
pub fn job_dir(data_dir: &std::path::Path, id: &str) -> Result<std::path::PathBuf, &'static str> {
    validate_job_id(id)?;
    Ok(data_dir.join(id))
}

/// One line of text for a terminal. Names and messages can come from files and printers, so
/// control characters, which could move the cursor or fake a line, become spaces.
pub fn terminal_line(value: &str) -> String {
    bounded_terminal(value, false)
}

/// Like [`terminal_line`], but keeps line breaks.
pub fn terminal_text(value: &str) -> String {
    bounded_terminal(value, true)
}

// Reserve room for command prefixes and the final newline, as JSON errors reserve
// room for their envelope. Never split a UTF-8 character.
fn bounded_terminal(value: &str, multiline: bool) -> String {
    let mut text = String::new();
    for ch in value.chars() {
        let ch = if ch.is_control() && !(multiline && ch == '\n') {
            ' '
        } else {
            ch
        };
        if text.len() + ch.len_utf8() > error_reply::MAX_BYTES - 64 {
            break;
        }
        text.push(ch);
    }
    text
}

/// Compact JSON keeps DEL and the C1 controls as they are; escape those too.
pub fn terminal_json(json: &str) -> String {
    let mut text = String::with_capacity(json.len());
    for c in json.chars() {
        if c.is_control() {
            text.push_str(&format!("\\u{:04x}", u32::from(c)));
        } else {
            text.push(c);
        }
    }
    text
}

pub fn text_report(reports: &[Printer]) -> String {
    let mut text = String::new();
    for report in reports {
        text.push_str(&format!(
            "{}: {}",
            terminal_line(&report.name),
            report.state
        ));
        if let Some(progress) = report.progress {
            text.push_str(&format!(", {:.1}%", progress * 100.0));
        }
        if let Some(seconds) = report.seconds_left {
            text.push_str(&format!(", {seconds}s left"));
        }
        if report.needs_clearing == Some(true) {
            text.push_str(", Bed check needed: ");
            text.push_str(&terminal_line(
                report
                    .needs_clearing_reason
                    .as_deref()
                    .unwrap_or("Check the bed, then confirm it is clear."),
            ));
        }
        text.push('\n');
    }
    text
}

/// Audit machine actions without confirmation values or credentials.
pub fn log_action(action: &str, job: &backend::Job) {
    let time = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    eprintln!(
        "time={time} printer={} job={} action={action}",
        job.printer, job.id
    );
}

/// Deletes jobs older than `keep` in `data_dir`, now and then every few minutes; run it
/// beside the server.
pub async fn remove_expired(data_dir: std::path::PathBuf, keep: std::time::Duration) {
    loop {
        let dir = data_dir.clone();
        let _ = tokio::task::spawn_blocking(move || remove_older_than(&dir, keep)).await;
        tokio::time::sleep(std::time::Duration::from_secs(300).min(keep)).await;
    }
}

fn remove_older_than(data_dir: &std::path::Path, keep: std::time::Duration) {
    let Ok(entries) = std::fs::read_dir(data_dir) else {
        return;
    };
    let now = std::time::SystemTime::now();
    for entry in entries.flatten() {
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|modified| now.duration_since(modified).ok())
            .is_some_and(|age| age > keep);
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !old {
            continue;
        }
        if let Ok(dir) = job_dir(data_dir, &name) {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

/// Audit a bed clearance without credentials.
pub fn log_clear(printer: &str) {
    let time = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    eprintln!("time={time} printer={printer} job=- action=clear");
}

#[doc(hidden)]
pub fn fuzz_queue(bytes: &[u8]) {
    server::fuzz_queue(bytes);
}
#[doc(hidden)]
pub fn fuzz_pending(bytes: &[u8]) {
    history_pending::fuzz_pending(bytes);
}

#[doc(hidden)]
pub fn fuzz_headers(data: &[u8]) {
    server::fuzz_headers(data);
}
#[doc(hidden)]
pub fn fuzz_proxy(data: &[u8]) {
    proxy::fuzz_parse(data);
}

#[cfg(test)]
mod terminal_tests {
    use super::*;

    #[test]
    fn long_terminal_status_fields_keep_a_utf8_prefix() {
        let hostile = format!("state\u{1b}\r\né{}", "é".repeat(40_000));
        let line = terminal_line(&hostile);
        assert!(line.len() <= crate::error_reply::MAX_BYTES - 64);
        assert!(line.len() > 60_000);
        assert!(line.chars().all(|ch| !ch.is_control()));
        assert!(line.starts_with("state   é"));
        assert_eq!(terminal_line("Ready"), "Ready");
        assert_eq!(terminal_text("Ready\nNext step"), "Ready\nNext step");
    }

    #[test]
    fn printed_text_cannot_control_the_terminal() {
        let hostile = "Part\u{1b}[31m\r\nforged\t\u{7f}\u{9b}2J";
        assert_eq!(terminal_line(hostile), "Part [31m  forged   2J");
        assert_eq!(terminal_text(hostile), "Part [31m \nforged   2J");
        let json = terminal_json(&serde_json::to_string(hostile).unwrap());
        assert!(!json.contains(char::is_control), "{json:?}");
        assert_eq!(serde_json::from_str::<String>(&json).unwrap(), hostile);
        let printer: Printer = serde_json::from_value(serde_json::json!({
            "id": "demo", "name": hostile, "model": "Synthetic", "state": "idle", "controls": []
        }))
        .unwrap();
        assert_eq!(text_report(&[printer]), "Part [31m  forged   2J: idle\n");
    }
}

#[cfg(test)]
mod tls_tests {
    use rustls::NamedGroup;

    #[test]
    fn printer_tls_offers_the_same_groups_as_before() {
        let groups: Vec<NamedGroup> = super::tls_provider()
            .kx_groups
            .iter()
            .map(|group| group.name())
            .collect();
        assert_eq!(
            groups,
            [
                NamedGroup::X25519,
                NamedGroup::secp256r1,
                NamedGroup::secp384r1
            ]
        );
    }
}

#[cfg(test)]
mod expiry_coverage_tests {
    use super::*;
    #[test]
    fn bed_check_text_has_a_fallback_and_sanitizes_reasons() {
        let mut printer = backend::coverage_tests::printer();
        printer.needs_clearing = Some(true);
        assert!(text_report(&[printer.clone()])
            .contains("Bed check needed: Check the bed, then confirm it is clear."));
        printer.needs_clearing_reason = Some("Stop\nCheck\u{1b}[2J".into());
        let text = text_report(&[printer.clone()]);
        assert!(text.contains("Bed check needed: Stop Check [2J"));
        assert_eq!(text.lines().count(), 1);
        printer.needs_clearing = Some(false);
        assert!(!text_report(&[printer]).contains("Bed check needed"));
    }

    #[test]
    fn report_includes_progress_and_time() {
        assert_eq!(
            text_report(&[backend::coverage_tests::printer()]),
            "Printer: idle, 12.5%, 42s left\n"
        );
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn cleanup_removes_only_old_generated_job_directories() {
        let root = tempfile::tempdir().unwrap();
        let old = root.path().join("a".repeat(32));
        let fresh = root.path().join("b".repeat(32));
        let unrelated = root.path().join("not-a-job");
        for path in [&old, &fresh, &unrelated] {
            std::fs::create_dir(path).unwrap();
        }
        let aged = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        for path in [&old, &unrelated] {
            std::fs::File::open(path)
                .unwrap()
                .set_times(std::fs::FileTimes::new().set_modified(aged))
                .unwrap();
        }
        remove_older_than(root.path(), std::time::Duration::from_secs(60));
        assert!(!old.exists());
        assert!(fresh.exists());
        assert!(unrelated.exists());
        remove_older_than(&root.path().join("absent"), std::time::Duration::ZERO);
        // Drive the public repeating worker through its first cleanup and sleep.
        let task = tokio::spawn(remove_expired(
            root.path().to_owned(),
            std::time::Duration::from_secs(60),
        ));
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
    }
}

/// Socket addresses and TLS IP names omit the brackets retained by HTTP authorities.
fn http_host(uri: &axum::http::Uri) -> Option<&str> {
    uri.host().map(|host| host.trim_matches(['[', ']']))
}

#[cfg(test)]
mod ipv6_tests {
    #[test]
    fn ipv6_authority_and_tls_server_name() {
        use rustls::pki_types::ServerName;
        for url in ["https://[::1]:8080", "https://[fd00::12]"] {
            let uri: axum::http::Uri = url.parse().unwrap();
            let host = super::http_host(&uri).unwrap();
            assert!(!host.contains(['[', ']']));
            assert!(matches!(
                ServerName::try_from(host.to_owned()).unwrap(),
                ServerName::IpAddress(_)
            ));
            assert!(uri.authority().unwrap().as_str().starts_with('['));
        }
        let uri = "https://printer.example:443".parse().unwrap();
        assert_eq!(super::http_host(&uri), Some("printer.example"));
    }
}

#[cfg(test)]
mod damaged_state_tests;

pub mod service;

#[cfg(test)]
mod api_field_docs;

mod stop_deadline;

#[cfg(test)]
extern crate self as dutchman_print;
// tests/helpers/moonraker.rs, loaded into unit tests, calls `crate::controls::optional`
// as it does in the integration tests.
#[cfg(test)]
mod controls {
    use serde_json::Value;
    /// Mutate exactly one optional leaf in an otherwise valid synthetic response.
    pub fn optional(mut value: Value, change: &Option<(String, Option<Value>)>) -> Value {
        let Some((pointer, replacement)) = change else {
            return value;
        };
        let Some((parent, key)) = pointer.rsplit_once('/') else {
            return value;
        };
        if let Some(object) = value.pointer_mut(parent).and_then(Value::as_object_mut) {
            if let Some(replacement) = replacement {
                object.insert(key.into(), replacement.clone());
            } else {
                object.remove(key);
            }
        }
        value
    }
}

#[doc(hidden)]
pub use server::fuzz_error_reply;
