//! Bounded, safe terminal names and layout in display cells, not bytes or scalars.
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

const MAX_BYTES: usize = 4096;

#[derive(Clone, Copy)]
pub struct Text {
    utf8: bool,
}
impl Text {
    pub const fn new(utf8: bool) -> Self {
        Self { utf8 }
    }
    pub const fn utf8(self) -> bool {
        self.utf8
    }
    /// Cache the encoding once per process, without changing the caller's locale or console.
    pub fn detect() -> Self {
        static UTF8: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        Self::new(*UTF8.get_or_init(|| {
            let locale = ["LC_ALL", "LC_CTYPE", "LANG"].map(|key| std::env::var_os(key));
            let locale = locale
                .each_ref()
                .map(|value| value.as_ref().map(|s| s.to_str().unwrap_or("C")));
            #[cfg(windows)]
            let code_page = Some(windows_code_page().unwrap_or(0));
            #[cfg(not(windows))]
            let code_page = None;
            encoding(locale, code_page)
        }))
    }
    /// Neutralize controls and invisible formatting before laying out names. Combining marks
    /// stay with a visible base; a mark on its own cannot attach to a label or a previous row.
    pub fn line(self, value: &str) -> String {
        let mut end = value.len().min(MAX_BYTES);
        while !value.is_char_boundary(end) {
            end = end.saturating_sub(1);
        }
        let prefix = value.get(..end).unwrap_or("");
        let mut clean = String::new();
        let mut groups = prefix.graphemes(true).peekable();
        while let Some(group) = groups.next() {
            // The last group of a bounded prefix may continue beyond the input cap.
            if end < value.len() && groups.peek().is_none() {
                break;
            }
            let group: String = group
                .chars()
                .map(|c| if unsafe_char(c) { ' ' } else { c })
                .collect();
            for part in group.graphemes(true) {
                if part.chars().next().is_some_and(|c| c.width() == Some(0)) {
                    clean.push(' ');
                } else if self.utf8 {
                    clean.push_str(part);
                } else {
                    clean.extend(part.chars().map(|c| if c.is_ascii() { c } else { '?' }));
                }
            }
        }
        if end < value.len() {
            clean.push_str(self.ellipsis());
        }
        clean
    }
    fn ellipsis(self) -> &'static str {
        if self.utf8 {
            "…"
        } else {
            "?"
        }
    }
    /// The input has already passed through `line`. Keep whole graphemes, reserving one
    /// cell for the cut marker. Ambiguous-width characters use the common one-cell width.
    pub fn cut(self, text: &str, width: usize) -> String {
        let width = width.min(MAX_BYTES);
        if width == 0 {
            return String::new();
        }
        if columns(text) <= width {
            return text.into();
        }
        let mut kept = String::new();
        let mut used = 0usize;
        for group in text.graphemes(true) {
            let next = used.saturating_add(columns(group));
            if next > width.saturating_sub(1) {
                break;
            }
            kept.push_str(group);
            used = next;
        }
        kept.push_str(self.ellipsis());
        kept
    }
}

// Unicode formatting controls and default-ignorable characters can conceal or reorder
// text even though Rust does not call them controls. Variation selectors are allowed only
// after a base (checked by `line`), for ordinary emoji and combined characters.
fn unsafe_char(c: char) -> bool {
    c.is_control()
        || matches!(c as u32,
            0x00ad | 0x034f | 0x0600..=0x0605 | 0x061c | 0x06dd | 0x070f |
            0x0890..=0x0891 | 0x08e2 | 0x115f..=0x1160 | 0x17b4..=0x17b5 |
            0x180b..=0x180f | 0x200b..=0x200f | 0x2028..=0x202e |
            0x2060..=0x206f | 0x3164 | 0xfeff | 0xffa0 | 0xfff0..=0xfffb |
            0x110bd | 0x110cd | 0x13430..=0x1343f | 0x1bca0..=0x1bca3 |
            0x1d173..=0x1d17a | 0xe0000..=0xe00ff)
}

// A nonempty LC_ALL wins, then LC_CTYPE, then LANG. Unset/unknown locales fall back
// conservatively on Unix; Windows uses its actual output code page as well.
fn encoding(locales: [Option<&str>; 3], code_page: Option<u16>) -> bool {
    let locale = locales.into_iter().flatten().find(|s| !s.is_empty());
    let locale_utf8 = locale.map(|s| {
        let lower = s.to_ascii_lowercase();
        let codeset = lower.split('@').next().unwrap_or("");
        codeset == "utf-8"
            || codeset == "utf8"
            || codeset.ends_with(".utf-8")
            || codeset.ends_with(".utf8")
    });
    match code_page {
        Some(page) => page == 65001 && locale_utf8.unwrap_or(true),
        None => locale_utf8.unwrap_or(false),
    }
}

/// Cell count of already sanitized text.
pub fn columns(text: &str) -> usize {
    UnicodeWidthStr::width(text)
}
/// Ordinary text commands keep UTF-8, including when piped to a file. Watch selects its
/// terminal encoding explicitly through `Text::detect`.
pub fn line(value: &str) -> String {
    Text::new(true).line(value)
}
pub fn cut(text: &str, width: usize) -> String {
    Text::new(true).cut(text, width)
}
pub fn pad(text: &str, width: usize) -> String {
    let missing = width.min(MAX_BYTES).saturating_sub(columns(text));
    format!("{text}{}", " ".repeat(missing))
}

// winapi-util has no safe code-page query. Ask the Windows command interpreter once,
// with a short deadline and bounded output, rather than adding unsafe FFI. This runs only
// in terminal clients; printer actions and the service never wait for this probe.
#[cfg(windows)]
fn windows_code_page() -> Option<u16> {
    use std::{
        io::Read as _,
        process::{Command, Stdio},
        time::{Duration, Instant},
    };
    let mut child = Command::new("cmd")
        .args(["/d", "/c", "chcp"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + Duration::from_millis(500);
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => {
                let mut bytes = Vec::new();
                child
                    .stdout
                    .take()?
                    .take(1024)
                    .read_to_end(&mut bytes)
                    .ok()?;
                return parse_code_page(&bytes);
            }
            Ok(Some(_)) => return Some(0),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Some(0);
            }
        }
    }
}
#[cfg(any(windows, test))]
fn parse_code_page(bytes: &[u8]) -> Option<u16> {
    // chcp localizes its words; the ASCII number is the only part we need.
    bytes
        .split(|b| !b.is_ascii_digit())
        .rfind(|part| !part.is_empty())
        .and_then(|part| std::str::from_utf8(part).ok())
        .and_then(|part| part.parse().ok())
}

#[cfg(test)]
mod tests;
