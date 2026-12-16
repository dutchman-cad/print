//! Bounded error documents shared by the API and command line.
/// Preserve delivery information until the CLI formats its error document.
#[derive(Debug)]
pub struct CliError {
    pub message: String,
    pub not_sent: bool,
}
impl From<String> for CliError {
    fn from(message: String) -> Self {
        Self {
            message,
            not_sent: false,
        }
    }
}
impl From<&str> for CliError {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}
impl From<crate::backend::Error> for CliError {
    fn from(error: crate::backend::Error) -> Self {
        Self {
            not_sent: matches!(error, crate::backend::Error::NotSent(_)),
            message: error.to_string(),
        }
    }
}
impl std::ops::Deref for CliError {
    type Target = str;
    fn deref(&self) -> &str {
        &self.message
    }
}
impl<T: AsRef<str>> PartialEq<T> for CliError {
    fn eq(&self, other: &T) -> bool {
        self.message == other.as_ref()
    }
}

/// Maximum serialized error document size, including JSON escaping.
pub const MAX_BYTES: usize = 64 << 10;

/// Keep the longest UTF-8 prefix that fits even with the delivery marker.
pub fn document(message: &str, not_sent: bool) -> serde_json::Value {
    let mut remaining = MAX_BYTES - 64;
    let end = message
        .char_indices()
        .take_while(|(_, ch)| {
            let cost = match ch {
                '"' | '\\' | '\n' | '\r' | '\t' | '\u{8}' | '\u{c}' => 2,
                ch if ch <= &'\u{1f}' => 6,
                ch => ch.len_utf8(),
            };
            if cost > remaining {
                false
            } else {
                remaining -= cost;
                true
            }
        })
        .map(|(offset, ch)| offset + ch.len_utf8())
        .last()
        .unwrap_or(0);
    let mut value = serde_json::json!({"error": message.get(..end).unwrap_or_default()});
    if not_sent {
        if let Some(object) = value.as_object_mut() {
            object.insert("sent".into(), serde_json::Value::Bool(false));
        }
    }
    value
}

impl CliError {
    pub fn document(&self) -> serde_json::Value {
        document(&self.message, self.not_sent)
    }

    pub fn from_queue(value: &serde_json::Value) -> Self {
        Self {
            not_sent: value.get("sent").and_then(serde_json::Value::as_bool) == Some(false),
            message: value
                .get("error")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("The queue server refused the request.")
                .to_owned(),
        }
    }
}
