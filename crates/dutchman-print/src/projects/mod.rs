//! Local, bounded project manifests and durable links to ordinary queued jobs.
pub(crate) mod link;
pub mod manifest;
pub(crate) mod store;
pub(crate) mod start;

pub use manifest::{check, new, Check, Issue, Part, Spec};

/// Encode one path segment or query field without allowing separators.
pub fn segment(text: &str) -> String {
    text.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-_".contains(&b) {
                char::from(b).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}
