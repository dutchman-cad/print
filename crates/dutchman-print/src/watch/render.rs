//! Pure layout. All data crosses the existing terminal text boundary before display.
use super::{events::View, Snapshot};
use serde_json::Value;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Size {
    pub columns: usize,
    pub rows: usize,
}
pub fn word<'a>(value: &'a Value, field: &str) -> &'a str {
    value.get(field).and_then(Value::as_str).unwrap_or("")
}
fn text(value: &str) -> String {
    crate::terminal_cells::Text::new(true).line(value)
}
fn field(value: &Value, name: &str) -> String {
    match value.get(name) {
        Some(Value::String(s)) => text(s),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Array(items)) => items
            .iter()
            .take(8)
            .map(|v| match v {
                Value::String(s) => text(s),
                Value::Number(n) => n.to_string(),
                Value::Object(_) => format!("{}:{}", text(word(v, "id")), text(word(v, "state"))),
                _ => "?".into(),
            })
            .collect::<Vec<_>>()
            .join(", "),
        _ => "not supported yet".into(),
    }
}
fn progress(printer: &Value, read_at: i64, utc_offset: i32) -> String {
    let fraction = printer
        .get("progress")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
        .map(|v| v.clamp(0.0, 1.0));
    let bar = match fraction {
        Some(v) => {
            let filled = (v * 10.0).floor() as usize;
            format!(
                "[{}{}] {:>3.0}%",
                "#".repeat(filled),
                "-".repeat(10usize.saturating_sub(filled)),
                (v * 100.0).floor()
            )
        }
        None => "[??????????]   ?%".into(),
    };
    let seconds = printer
        .get("seconds_left")
        .and_then(Value::as_u64)
        .filter(|s| *s <= 366 * 86400);
    let live = matches!(word(printer, "state"), "printing" | "paused");
    let timing = match seconds.filter(|_| live) {
        Some(s) if word(printer, "state") == "paused" => {
            format!("{}m left after resume", s.div_ceil(60))
        }
        Some(s) => {
            let end = i64::try_from(s)
                .ok()
                .and_then(|s| read_at.checked_add(s))
                .and_then(|s| s.checked_add(i64::from(utc_offset)))
                .and_then(|s| time::OffsetDateTime::from_unix_timestamp(s).ok())
                .map(|t| {
                    let zone = if utc_offset == 0 { "Z" } else { "" };
                    format!("{:02}:{:02}{zone}", t.hour(), t.minute())
                })
                .unwrap_or_else(|| "unknown".into());
            format!("{}m left; end {end}", s.div_ceil(60))
        }
        None => "time unknown".into(),
    };
    format!("  {bar} {timing}")
}

/// A copyable command for POSIX shells. Configured ids use safe characters.
/// Unsafe argument bytes are refused rather than made into a misleading shell command.
pub fn stop_command(id: &str, config: Option<&Path>, data_dir: Option<&Path>) -> String {
    let safe = |s: &str| {
        !s.is_empty()
            && s.len() <= 128
            && !s.starts_with('-')
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_./:-".contains(&b))
    };
    if !safe(id) {
        return "Stop command cannot be shown safely. Run stop with your configured printer id."
            .into();
    }
    let mut command = String::from("dutchman-print");
    for (flag, path) in [("--config", config), ("--data-dir", data_dir)] {
        if let Some(path) = path {
            match path
                .to_str()
                .filter(|s| s.len() <= 4096 && s.is_ascii() && !s.contains(char::is_control))
            {
                Some(path) => {
                    command.push_str(&format!(" {flag} "));
                    // Double quotes allow safe POSIX backslash-newline wrapping.
                    command.push('"');
                    for c in path.chars() {
                        if matches!(c, '\\' | '"' | '$' | '`') {
                            command.push('\\');
                        }
                        command.push(c);
                    }
                    command.push('"');
                }
                None => return "Path cannot be shown safely. Run stop with your paths.".into(),
            }
        }
    }
    format!("{command} stop {id}")
}
fn row_summary(row: &Value, kind: &str) -> String {
    if kind == "queue" {
        format!(
            "{} -> {} ({}) {}",
            field(row, "name"),
            text(word(row, "target")),
            if row.get("attempted").and_then(Value::as_bool) == Some(true) {
                "attempted"
            } else {
                "waiting"
            },
            text(word(row, "id"))
        )
    } else {
        format!(
            "{}: {} {}",
            text(word(row, "printer")),
            text(word(row, "outcome")),
            text(word(row, "job_name"))
        )
    }
}

pub fn draw(
    data: &Snapshot,
    size: Size,
    view: &View,
    config: Option<&Path>,
    data_dir: Option<&Path>,
    plain: bool,
    utf8: bool,
) -> Vec<String> {
    let display = crate::terminal_cells::Text::new(utf8);
    let columns = if plain {
        512
    } else {
        size.columns.clamp(1, 512).saturating_sub(1).max(1)
    };
    let rows = size.rows.clamp(1, 1000);
    if !plain && (size.columns < 40 || size.rows < 10) {
        return vec!["Resize to at least 40x10, or use --plain."
            .chars()
            .take(columns)
            .collect()];
    }
    let mut lines = vec![format!(
        "Dutchman Print | {} | {}",
        if data.fresh {
            "live"
        } else {
            "stale; checking service"
        },
        if data.utc_offset == 0 {
            "UTC"
        } else {
            "local time"
        }
    )];
    let count = data.printers.len().min(64);
    let selected = view.selected.min(count.saturating_sub(1));
    if view.help && !plain {
        lines.extend(
            [
                "Read-only view. No key sends a command.",
                "Arrows / Tab: choose a printer",
                "Enter: details; ?: close help",
                "s: show Stop command for another window",
                "q / Ctrl+C: leave; Ctrl+Z: suspend",
                "--plain: lines for screen readers",
                "--until idle | done:JOB; --bell",
            ]
            .into_iter()
            .map(str::to_owned),
        );
    } else if view.stop && !plain {
        lines.push("Run in another window (POSIX shell):".into());
        if let Some(p) = data.printers.get(selected) {
            // Wrap commands, never silently truncate an id or config path.
            let command = stop_command(word(p, "id"), config, data_dir);
            let wrapped = wrap_command(&command, columns);
            if wrapped.len() <= rows.saturating_sub(4) {
                lines.extend(wrapped);
            } else {
                lines.push("Path too long; run stop with your paths.".into());
            }
        }
        lines.push("Confirm there; s closes this view.".into());
    } else if view.details && !plain {
        if let Some(p) = data.printers.get(selected) {
            lines.push(format!(
                "{}: {}",
                text(word(p, "name")),
                text(word(p, "state"))
            ));
            lines.push(format!(
                "Nozzle {} C; bed {} C",
                field(p, "nozzle_temperature"),
                field(p, "bed_temperature")
            ));
            lines.push(format!("File: {}", field(p, "job_name")));
            lines.push(format!(
                "Layers: {} / {}",
                field(p, "current_layer"),
                field(p, "total_layers")
            ));
            lines.push(format!("Slots: {}", field(p, "slots")));
            if p.get("care_due").is_some() {
                lines.push(format!("Care due: {}", field(p, "care_due")));
            }
            lines.push(format!("Notes: {}", field(p, "notes")));
            lines.push(format!("Last error: {}", field(p, "last_error")));
            lines.push(format!("Detail: {}", field(p, "detail")));
        }
    } else {
        let shown = if plain {
            count
        } else {
            (rows.saturating_sub(8) / 2).max(1).min(count)
        };
        let start = if plain || shown == 0 {
            0
        } else {
            selected / shown * shown
        };
        lines.push(format!(
            "Printers {}-{} of {count}",
            if count == 0 { 0 } else { start + 1 },
            (start + shown).min(count)
        ));
        if count == 0 {
            lines.push("No printers. Add one with init --add.".into());
        }
        let name_width = data
            .printers
            .iter()
            .take(64)
            .map(|p| crate::terminal_cells::columns(&display.line(word(p, "name"))))
            .max()
            .unwrap_or(0)
            .min(columns.saturating_sub(20).min((columns / 4).max(24)));
        for (index, p) in data
            .printers
            .iter()
            .take(64)
            .enumerate()
            .skip(start)
            .take(shown)
        {
            lines.push(format!(
                "{} {}: {}{}",
                if index == selected && !plain {
                    ">"
                } else {
                    " "
                },
                if plain {
                    text(word(p, "name"))
                } else {
                    crate::terminal_cells::pad(
                        &display.cut(&display.line(word(p, "name")), name_width),
                        name_width,
                    )
                },
                text(word(p, "state")),
                if p.get("needs_clearing").and_then(Value::as_bool) == Some(true) {
                    "; bed check"
                } else {
                    ""
                }
            ));
            lines.push(progress(p, data.read_at, data.utc_offset));
            if plain {
                for name in ["job_name", "detail", "needs_clearing_reason", "care_due"] {
                    if p.get(name).is_some() {
                        lines.push(format!("  {name}: {}", field(p, name)));
                    }
                }
            }
        }
        let queue = data
            .queue
            .first()
            .map(|q| row_summary(q, "queue"))
            .unwrap_or_else(|| "empty".into());
        lines.push(format!("Queue ({}): {queue}", data.queue.len()));
        let extra = if plain {
            99
        } else {
            rows.saturating_sub(lines.len() + 5).min(4)
        };
        for q in data.queue.iter().skip(1).take(extra) {
            lines.push(format!("  {}", row_summary(q, "queue")));
        }
        let ended = data
            .history
            .iter()
            .filter(|h| word(h, "outcome") != "bed_clear")
            .take(10)
            .collect::<Vec<_>>();
        lines.push(format!(
            "Last ended: {}",
            ended
                .first()
                .map(|h| row_summary(h, "history"))
                .unwrap_or_else(|| "none".into())
        ));
        let extra = if plain {
            9
        } else {
            rows.saturating_sub(lines.len() + 3).min(2)
        };
        for h in ended.iter().skip(1).take(extra) {
            lines.push(format!("  {}", row_summary(h, "history")));
        }
        let mut messages = data
            .messages
            .iter()
            .take(8)
            .map(|m| text(m))
            .collect::<Vec<_>>();
        for p in data.printers.iter().take(64) {
            if p.get("last_save_failed_at").is_some() {
                messages.push("State save failed. Check service storage.".into());
                break;
            }
        }
        for p in data
            .printers
            .iter()
            .take(64)
            .filter(|p| {
                !word(p, "detail").is_empty() || !word(p, "needs_clearing_reason").is_empty()
            })
            .take(64)
        {
            messages.push(format!(
                "{}: {} {}",
                text(word(p, "name")),
                text(word(p, "detail")),
                text(word(p, "needs_clearing_reason"))
            ));
        }
        for p in data.printers.iter().take(64) {
            if p.get("care_due")
                .and_then(Value::as_array)
                .is_some_and(|due| !due.is_empty())
            {
                messages.push(format!(
                    "{}: Care due: {}",
                    text(word(p, "name")),
                    field(p, "care_due")
                ));
            }
        }
        if plain && !messages.is_empty() {
            lines.push("Messages:".into());
            lines.extend(messages);
        } else {
            lines.push(format!(
                "Messages: {}",
                if messages.is_empty() {
                    "none".into()
                } else {
                    messages.join("; ")
                }
            ));
        }
    }
    if !plain {
        lines.truncate(rows.saturating_sub(1));
        while lines.len() < rows.saturating_sub(1) {
            lines.push(String::new());
        }
        lines.push("Tab/arrows choose; Enter details; ? s q".into());
    }
    lines
        .into_iter()
        .take(rows)
        .map(|line| display.cut(&display.line(&line), columns))
        .collect()
}

// Never split an escape pair. Backslash-newline joins exactly to the original
// command, including inside the double-quoted paths used above.
fn wrap_command(command: &str, columns: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    let mut chars = command.chars();
    while let Some(c) = chars.next() {
        let mut unit = c.to_string();
        if c == '\\' {
            if let Some(next) = chars.next() {
                unit.push(next);
            }
        }
        if line.len() + unit.len() > columns.saturating_sub(1) {
            line.push('\\');
            lines.push(line);
            line = String::new();
        }
        line.push_str(&unit);
    }
    lines.push(line);
    lines
}
