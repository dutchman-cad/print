//! Readable queue output. Names, targets and reasons come from files and the server, so every
//! field passes through `terminal_line` before it is laid out.
use dutchman_print::{history::hms, terminal_line};
use serde_json::Value;

const STARTED: &str = "may have been started, check the printer";
const MIN_NAME: usize = 16;

pub(super) fn declined() -> &'static str {
    "Nothing was started. The entry stays in the queue.\n"
}
fn empty() -> String {
    "The queue is empty.\n".into()
}
fn field(value: &Value, name: &str) -> Option<String> {
    value.get(name)?.as_str().map(terminal_line)
}
fn entry_id(value: &Value) -> String {
    field(value, "id").unwrap_or_else(|| "unknown id".into())
}
fn name(value: &Value) -> Option<String> {
    field(value, "name").or_else(|| field(value.get("copy")?, "label"))
}
fn seconds(value: &Value) -> Option<u64> {
    value.get("estimate_seconds")?.as_u64()
}
fn time(seconds: u64) -> String {
    hms(seconds as f64)
}
fn rows<'a>(reply: &'a Value, what: &str) -> Result<&'a Vec<Value>, String> {
    reply.as_array().ok_or_else(|| {
        format!("Cannot read the {what} in the server's reply. Check --server, or use --json to see the reply.")
    })
}
fn entries(count: usize) -> String {
    if count == 1 {
        "1 entry".into()
    } else {
        format!("{count} entries")
    }
}

/// Columns a character takes in a terminal. Ambiguous characters count as one.
fn char_width(ch: char) -> usize {
    match u32::from(ch) {
        0x0300..=0x036f
        | 0x0483..=0x0489
        | 0x0591..=0x05bd
        | 0x0610..=0x061a
        | 0x064b..=0x065f
        | 0x0e31
        | 0x0e34..=0x0e3a
        | 0x0e47..=0x0e4e
        | 0x200b..=0x200f
        | 0x202a..=0x202e
        | 0x2060..=0x2064
        | 0x20d0..=0x20ff
        | 0x3099..=0x309a
        | 0xfe00..=0xfe0f
        | 0xfe20..=0xfe2f
        | 0xfeff
        | 0xe0100..=0xe01ef => 0,
        0x1100..=0x115f
        | 0x231a..=0x231b
        | 0x23e9..=0x23ec
        | 0x23f0
        | 0x23f3
        | 0x25fd..=0x25fe
        | 0x2614..=0x2615
        | 0x2648..=0x2653
        | 0x267f
        | 0x2693
        | 0x26a1
        | 0x26aa..=0x26ab
        | 0x26bd..=0x26be
        | 0x26c4..=0x26c5
        | 0x26ce
        | 0x26d4
        | 0x26ea
        | 0x26f2..=0x26f3
        | 0x26f5
        | 0x26fa
        | 0x26fd
        | 0x2705
        | 0x270a..=0x270b
        | 0x2728
        | 0x274c
        | 0x274e
        | 0x2753..=0x2755
        | 0x2757
        | 0x2795..=0x2797
        | 0x27b0
        | 0x27bf
        | 0x2b1b..=0x2b1c
        | 0x2b50
        | 0x2b55
        | 0x2e80..=0xa4cf
        | 0xa960..=0xa97c
        | 0xac00..=0xd7a3
        | 0xf900..=0xfaff
        | 0xfe30..=0xfe6f
        | 0xff01..=0xff60
        | 0xffe0..=0xffe6
        | 0x1f004
        | 0x1f0cf
        | 0x1f18e
        | 0x1f191..=0x1f19a
        | 0x1f200..=0x1f64f
        | 0x1f680..=0x1f6ff
        | 0x1f900..=0x1f9ff
        | 0x1fa70..=0x1faff
        | 0x20000..=0x3fffd => 2,
        _ => 1,
    }
}
fn columns(text: &str) -> usize {
    text.chars().map(char_width).sum()
}
/// Cut to this many columns, ending in `…` when something was cut.
fn cut(text: &str, width: usize) -> String {
    if columns(text) <= width {
        return text.into();
    }
    let mut kept = String::new();
    let mut used = 1;
    for ch in text.chars() {
        used += char_width(ch);
        if used > width {
            break;
        }
        kept.push(ch);
    }
    kept.push('…');
    kept
}
/// Fill up to this many columns.
fn pad(text: &str, width: usize) -> String {
    let missing = width.saturating_sub(columns(text));
    format!("{text}{}", " ".repeat(missing))
}

struct Row {
    position: String,
    name: String,
    target: String,
    state: String,
    time: String,
    id: String,
    notes: Vec<String>,
}
fn state(entry: &Value) -> String {
    match entry.get("attempted").and_then(Value::as_bool) {
        Some(true) => STARTED.into(),
        // Never call an entry waiting unless the server says it was not started.
        None => "state unknown, check the printer".into(),
        Some(false) => field(entry, "bed_check").map_or("waiting".into(), |printer| {
            format!("needs a bed check on {printer}")
        }),
    }
}
fn row(position: usize, entry: &Value) -> Row {
    let mut notes = Vec::new();
    if let Some(reason) = field(entry, "reason") {
        notes.push(format!("Last result: {reason}"));
    }
    if entry.get("attempted").and_then(Value::as_bool) == Some(true) {
        if let Some(job) = field(entry, "prepared") {
            notes.push(format!("Tracked job: {job}"));
        }
    }
    Row {
        position: position.to_string(),
        name: name(entry).unwrap_or_else(|| "(name unknown)".into()),
        target: field(entry, "target").unwrap_or_else(|| "-".into()),
        state: state(entry),
        time: seconds(entry).map_or("-".into(), time),
        id: entry_id(entry),
        notes,
    }
}

/// The queue in order. `width` is the terminal's, or `None` when the output is not a terminal.
pub(super) fn list(reply: &Value, width: Option<usize>) -> Result<String, String> {
    let queue = rows(reply, "queue")?;
    if queue.is_empty() {
        return Ok(empty());
    }
    let mut table = vec![Row {
        position: "POS".into(),
        name: "PART".into(),
        target: "TARGET".into(),
        state: "STATE".into(),
        time: "EST. TIME".into(),
        id: "ENTRY ID".into(),
        notes: Vec::new(),
    }];
    table.extend(queue.iter().enumerate().map(|(at, entry)| row(at, entry)));
    let widest = |cell: fn(&Row) -> &String| table.iter().map(|row| columns(cell(row))).max();
    let position = widest(|row| &row.position).unwrap_or(0);
    let natural = widest(|row| &row.name).unwrap_or(0);
    let target = widest(|row| &row.target).unwrap_or(0);
    let state = widest(|row| &row.state).unwrap_or(0);
    let time_width = widest(|row| &row.time).unwrap_or(0);
    let id = widest(|row| &row.id).unwrap_or(0);

    // The position, id and state are never cut: only the name gives way. If that is not enough,
    // each entry takes two lines, so that a line never wraps in an 80-column window.
    let short = position + target + time_width + 3 * 2;
    let full = short + state + id + 2 * 2;
    let (name, one_line) = match width {
        None => (natural, true),
        Some(width) if width >= full + natural.min(MIN_NAME) => (natural.min(width - full), true),
        Some(width) => (natural.min(width.saturating_sub(short).max(8)), false),
    };
    let indent = " ".repeat(position + 2);
    let mut text = String::new();
    for row in &table {
        let start = format!(
            "{}{}  {}  {}  ",
            " ".repeat(position.saturating_sub(columns(&row.position))),
            row.position,
            pad(&cut(&row.name, name), name),
            pad(&row.target, target),
        );
        if one_line {
            text.push_str(&format!(
                "{start}{}  {}  {}\n",
                pad(&row.state, state),
                pad(&row.time, time_width),
                row.id
            ));
        } else {
            text.push_str(&format!(
                "{start}{}\n{indent}{}  {}\n",
                row.time,
                pad(&row.id, id),
                row.state
            ));
        }
        for note in &row.notes {
            text.push_str(&format!("{indent}{note}\n"));
        }
    }
    let known: Vec<u64> = queue.iter().filter_map(seconds).collect();
    let total = known.iter().fold(0u64, |sum, one| sum.saturating_add(*one));
    let without = queue.len().saturating_sub(known.len());
    text.push_str(&format!("\n{}. ", entries(queue.len())));
    if known.is_empty() {
        text.push_str("No entry has a time estimate.\n");
    } else {
        text.push_str(&format!("Estimated time: {} in total", time(total)));
        text.push_str(&match without {
            0 => ".\n".into(),
            1 => "; 1 entry has no estimate.\n".into(),
            n => format!("; {n} entries have no estimate.\n"),
        });
    }
    Ok(text)
}

/// Jobs that wait for a person, newest first, and how to go on with one. `command` starts a
/// queue command for the same server, and `now` is Unix time in seconds.
pub(super) fn jobs(
    reply: &Value,
    printer: Option<&str>,
    now: u64,
    width: Option<usize>,
    command: &str,
) -> Result<String, String> {
    let waiting = reply.get("jobs").unwrap_or(&Value::Null);
    let waiting = rows(waiting, "job list")?;
    if waiting.is_empty() {
        return Ok(match printer {
            Some(printer) => format!(
                "No jobs are waiting for printer {}.\n",
                terminal_line(printer)
            ),
            None => "No jobs are waiting.\n".into(),
        });
    }
    let queued = |job: &Value| job.get("queued").and_then(Value::as_bool) == Some(true);
    let mut table = vec![[
        "NAME".to_owned(),
        "PRINTER".to_owned(),
        "STATE".to_owned(),
        "EST. TIME".to_owned(),
        "EXPIRES IN".to_owned(),
        "JOB ID".to_owned(),
    ]];
    table.extend(waiting.iter().map(|job| {
        let estimate = job
            .get("estimate")
            .and_then(|estimate| estimate.get("seconds"))
            .and_then(Value::as_u64);
        let left = job.get("expires_at").and_then(Value::as_u64);
        [
            field(job, "name").unwrap_or_else(|| "(name unknown)".into()),
            field(job, "printer").unwrap_or_else(|| "-".into()),
            if queued(job) { "queued" } else { "ready" }.into(),
            estimate.map_or("-".into(), time),
            left.map_or("-".into(), |at| time(at.saturating_sub(now))),
            entry_id(job),
        ]
    }));
    let mut widths = [0usize; 6];
    for row in &table {
        for (widest, cell) in widths.iter_mut().zip(row) {
            *widest = (*widest).max(columns(cell));
        }
    }
    let [natural, printer_width, state, estimate, left, id] = widths;
    // As in the queue: only the name is cut, and a narrow window gets two lines per job.
    let short = printer_width + estimate + left + 3 * 2;
    let full = short + state + id + 2 * 2;
    let (name_width, one_line) = match width {
        None => (natural, true),
        Some(width) if width >= full + natural.min(MIN_NAME) => (natural.min(width - full), true),
        Some(width) => (
            natural.min(width.saturating_sub(printer_width + 2).max(8)),
            false,
        ),
    };
    let mut text = String::new();
    for [name, on, status, took, expires, job] in &table {
        let start = format!(
            "{}  {}  ",
            pad(&cut(name, name_width), name_width),
            pad(on, printer_width)
        );
        let start = start.trim_end();
        if one_line {
            text.push_str(&format!(
                "{start}  {}  {}  {}  {job}\n",
                pad(status, state),
                pad(took, estimate),
                pad(expires, left),
            ));
        } else {
            text.push_str(&format!(
                "{start}\n  {}  {status}  {took}  {expires}\n",
                pad(job, id)
            ));
        }
    }
    if reply.get("more").and_then(Value::as_bool) == Some(true) {
        text.push_str(&format!(
            "Only the newest {} are shown; use --printer to narrow the list.\n",
            waiting.len()
        ));
    }
    text.push_str(&if waiting.iter().all(queued) {
        format!("\nTo start a queued job: {command} proposals shows the dispatch command.\n")
    } else {
        format!("\nTo start a ready job: {command} add --job JOB_ID, then {command} proposals shows the dispatch command.\n")
    });
    Ok(text)
}

/// Quote only what a shell would not read as one plain word.
fn word(text: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "-_.:/@".contains(c);
    if !text.is_empty() && text.chars().all(plain) {
        text.into()
    } else if cfg!(windows) {
        format!("\"{}\"", text.replace('"', ""))
    } else {
        format!("'{}'", text.replace('\'', "'\\''"))
    }
}
/// The start of a command that reaches the same server as this one.
pub(super) fn command(server: Option<&str>, user: Option<&str>) -> String {
    let mut command = String::from("dutchman-print queue");
    for (flag, value) in [("--server", server), ("--user", user)] {
        if let Some(value) = value {
            command.push_str(&format!(" {flag} {}", word(&terminal_line(value))));
        }
    }
    command
}

/// Which part would go where, with the command that asks for its review.
pub(super) fn proposals(reply: &Value, command: &str) -> Result<String, String> {
    let proposals = rows(reply, "proposals")?;
    if proposals.is_empty() {
        return Ok(empty());
    }
    let (mut now, mut after_check) = (0usize, 0usize);
    let mut text = String::new();
    for proposal in proposals {
        let id = entry_id(proposal);
        let part = name(proposal).unwrap_or_else(|| "(name unknown)".into());
        let reason = field(proposal, "reason");
        let dispatch = |printer: &str| {
            format!(
                "{command} dispatch {} --printer {}",
                word(&id),
                word(printer)
            )
        };
        if let Some(printer) = field(proposal, "printer") {
            now += 1;
            text.push_str(&format!("{part} -> {printer}\n  {}\n", dispatch(&printer)));
            continue;
        }
        if proposal.get("maybe_started").and_then(Value::as_bool) == Some(true) {
            text.push_str(&format!("{part} ({id}): {STARTED}\n"));
            if let Some(reason) = reason {
                text.push_str(&format!("  Last result: {reason}\n"));
            }
            continue;
        }
        let reason = reason.unwrap_or_else(|| "No printer is proposed.".into());
        text.push_str(&format!("{part} ({id}): {reason}\n"));
        if let Some(printer) = field(proposal, "bed_check") {
            after_check += 1;
            text.push_str(&format!(
                "  After checking the bed on {printer}: {} --bed-clear\n",
                dispatch(&printer)
            ));
        }
    }
    text.push_str(&format!(
        "\n{now} of {} can be dispatched now",
        entries(proposals.len())
    ));
    if after_check > 0 {
        text.push_str(&format!(", {after_check} more after a bed check"));
    }
    text.push_str(".\n");
    Ok(text)
}

/// `job` is the upload's reply and `reply` the queue's: one entry, or one per copy.
pub(super) fn added(job: &Value, reply: &Value, target: &str, command: &str) -> String {
    let part = field(job, "name").unwrap_or_else(|| "The part".into());
    let target = if target == "any" {
        "any printer".into()
    } else {
        terminal_line(target)
    };
    let each = job
        .get("estimate")
        .and_then(|estimate| estimate.get("seconds"))
        .and_then(Value::as_u64);
    let each = |suffix: &str| {
        each.map_or("no time estimate".into(), |seconds| {
            format!("estimated time {}{suffix}", time(seconds))
        })
    };
    match (reply.as_array(), field(reply, "id")) {
        (Some(copies), _) if !copies.is_empty() => format!(
            "Queued {} copies of {part} for {target}, {}. See their ids with: {command} list\n",
            copies.len(),
            each(" each")
        ),
        (_, Some(id)) => format!("Queued {part} for {target}, {}. Entry {id}\n", each("")),
        _ => format!(
            "The server accepted {part} but did not say which entry it is. See the queue with: {command} list\n"
        ),
    }
}
/// Removing an entry never stops a print, so say so: the entry may have been started.
pub(super) fn removed(id: &str, reply: &Value, unstarted_copies: bool) -> String {
    match reply.as_array() {
        Some(copies) if unstarted_copies => format!(
            "Removed {} of this part from the queue. Copies that may have been started stay.\n",
            entries(copies.len())
        ),
        _ => format!(
            "Removed entry {} from the queue. This stops no print.\n",
            terminal_line(id)
        ),
    }
}
pub(super) fn moved(id: &str, position: usize, reply: &Value) -> String {
    let count = reply.as_array().map_or(String::new(), |queue| {
        format!(" of a queue with {}", entries(queue.len()))
    });
    format!(
        "Moved entry {} to position {position}{count}.\n",
        terminal_line(id)
    )
}
/// Only a job the server reports as printing counts as started.
pub(super) fn dispatched(job: &Value) -> String {
    let part = field(job, "name").unwrap_or_else(|| "the part".into());
    let printer = field(job, "printer").unwrap_or_else(|| "the printer".into());
    let id = field(job, "id").map_or(String::new(), |id| format!(" Tracked job {id}"));
    match field(job, "state") {
        Some(state) if state == "printing" => format!("Started {part} on {printer}.{id}\n"),
        Some(state) => format!(
            "Start was sent for {part} on {printer}, but its job is {}. Check the printer.{id}\n",
            dutchman_print::history::outcome_label(&state)
        ),
        None => "The server accepted the dispatch but its reply has no job state. Check the printer; do not dispatch this part again until you have.\n".into(),
    }
}

/// The terminal's width, or `None` when stdout is not a terminal.
pub(super) fn terminal_width() -> Option<usize> {
    use std::io::IsTerminal as _;
    let stdout = std::io::stdout();
    if !stdout.is_terminal() {
        return None;
    }
    #[cfg(unix)]
    let width = usize::from(rustix::termios::tcgetwinsize(&stdout).ok()?.ws_col);
    #[cfg(windows)]
    let width = {
        let handle = winapi_util::HandleRef::stdout();
        let size = winapi_util::console::screen_buffer_info(handle)
            .ok()?
            .size();
        usize::try_from(size.0).ok()?
    };
    #[cfg(not(any(unix, windows)))]
    let width = 0;
    (width > 0).then_some(width)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const ID: &str = "0123456789abcdef0123456789abcdef";

    fn entry(name: &str) -> Value {
        json!({"id":ID,"target":"any","attempted":false,"name":name,"estimate_seconds":60})
    }

    #[test]
    fn list_names_every_state_and_counts_missing_estimates() {
        let queue = json!([
            entry("bracket.3mf, 3 of 20"),
            {"id":ID,"target":"mini","attempted":false,"bed_check":"mini"},
            {"id":ID,"target":"any","attempted":true,"name":"gear.3mf","prepared":"j9",
             "reason":"The printer did not confirm Start."},
            {"id":ID,"target":"any"},
        ]);
        let text = list(&queue, None).unwrap();
        let lines: Vec<_> = text.lines().collect();
        assert!(lines[1].starts_with("  0  bracket.3mf, 3 of 20  any     waiting  "));
        assert!(lines[2].contains("(name unknown)"));
        assert!(lines[2].contains("needs a bed check on mini"));
        assert!(lines[3].contains("may have been started, check the printer"));
        assert_eq!(
            lines[4],
            "     Last result: The printer did not confirm Start."
        );
        assert_eq!(lines[5], "     Tracked job: j9");
        assert!(lines[6].contains("state unknown, check the printer"));
        assert_eq!(
            lines[8],
            "4 entries. Estimated time: 0h01m00s in total; 3 entries have no estimate."
        );
        let text = list(&json!([{"id":ID,"attempted":false}]), None).unwrap();
        assert!(text.ends_with("\n1 entry. No entry has a time estimate.\n"));
    }

    #[test]
    fn older_servers_still_name_numbered_copies() {
        let queue = json!([{"id":ID,"attempted":false,"copy":{"label":"a.3mf, 1 of 2"}}]);
        assert!(list(&queue, None).unwrap().contains("a.3mf, 1 of 2"));
    }

    #[test]
    fn names_are_cut_to_the_terminal_and_never_when_piped() {
        for long in ["x".repeat(200), "\u{4e00}\u{1f600}".repeat(60)] {
            let mut checked = entry(&long);
            checked["bed_check"] = json!("mini");
            let queue = json!([checked, entry("a.3mf")]);
            for width in [200, 120, 100, 80] {
                let text = list(&queue, Some(width)).unwrap();
                assert!(text.contains('…'), "{width}");
                assert_eq!(text.matches(ID).count(), 2);
                for line in text.lines() {
                    assert!(columns(line) <= width, "{width}: {line}");
                }
            }
            let text = list(&queue, None).unwrap();
            assert!(text.contains(&long));
            assert_eq!(text.lines().count(), 5);
            // A window of any size still shows the ids and states.
            for width in [1, 20, 40] {
                let text = list(&queue, Some(width)).unwrap();
                assert_eq!(text.matches(ID).count(), 2);
                assert!(text.contains("needs a bed check on mini"));
            }
        }
    }

    #[test]
    fn wide_characters_keep_the_columns_aligned() {
        let queue = json!([
            entry("\u{4e00}\u{4e8c}.3mf"),
            entry("abcdef.3mf"),
            entry("e\u{301}.3mf")
        ]);
        let text = list(&queue, None).unwrap();
        let starts: Vec<_> = text
            .lines()
            .skip(1)
            .take(3)
            .map(|line| columns(line.split_once("any").unwrap().0))
            .collect();
        assert_eq!(starts, [starts[0]; 3]);
        assert_eq!(cut("\u{4e00}\u{4e8c}\u{4e09}", 4), "\u{4e00}…");
        assert_eq!(cut("abc", 3), "abc");
    }

    #[test]
    fn escapes_and_line_breaks_never_reach_the_terminal() {
        let bad = "a\u{1b}[2J\r\nb\u{9b}31m\u{7}";
        let row = json!({"id":bad,"target":bad,"attempted":false,"name":bad,"reason":bad,
                         "bed_check":bad,"printer":null});
        let mut started = row.clone();
        started["attempted"] = json!(true);
        started["maybe_started"] = json!(true);
        started["prepared"] = json!(bad);
        let mut ready = row.clone();
        ready["printer"] = json!(bad);
        let rows = json!([row, started, ready]);
        let job = json!({"id":bad,"name":bad,"printer":bad,"state":bad});
        for text in [
            list(&rows, None).unwrap(),
            list(&rows, Some(80)).unwrap(),
            proposals(&rows, &command(Some(bad), Some(bad))).unwrap(),
            added(&job, &row, bad, "c"),
            added(&job, &Value::Null, bad, "c"),
            removed(bad, &Value::Null, false),
            moved(bad, 0, &rows),
            dispatched(&job),
        ] {
            assert!(
                !text.chars().any(|c| c.is_control() && c != '\n'),
                "{text:?}"
            );
            assert!(!text.lines().any(|line| line.starts_with('b')), "{text:?}");
        }
    }

    #[test]
    fn five_thousand_entries_are_formatted_quickly() {
        let queue = Value::Array(vec![entry("bracket.3mf"); 5000]);
        let started = std::time::Instant::now();
        let text = list(&queue, Some(120)).unwrap();
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
        assert!(text.contains("\n4999  bracket.3mf"));
        assert!(text.ends_with("5000 entries. Estimated time: 83h20m00s in total.\n"));
    }

    #[test]
    fn proposals_give_the_exact_next_command() {
        let rows = json!([
            {"id":"e1","printer":"mini","reason":null,"name":"a.3mf"},
            {"id":"e2","printer":null,"reason":"Check the bed.","name":"b.3mf","bed_check":"shelf"},
            {"id":"e3","printer":null,"reason":"Read status.","name":"c.3mf","maybe_started":true},
            {"id":"e4","printer":null,"reason":"No printer.","name":"d.3mf"},
        ]);
        assert_eq!(
            proposals(&rows, &command(None, None)).unwrap(),
            "a.3mf -> mini
  dutchman-print queue dispatch e1 --printer mini
b.3mf (e2): Check the bed.
  After checking the bed on shelf: dutchman-print queue dispatch e2 --printer shelf --bed-clear
c.3mf (e3): may have been started, check the printer
  Last result: Read status.
d.3mf (e4): No printer.

1 of 4 entries can be dispatched now, 1 more after a bed check.
"
        );
        let quoted = command(Some("http://[::1]:8730"), Some("operator"));
        let quote = if cfg!(windows) { '"' } else { '\'' };
        assert_eq!(
            quoted,
            format!(
                "dutchman-print queue --server {quote}http://[::1]:8730{quote} --user operator"
            )
        );
    }

    #[test]
    fn a_dispatch_reply_without_a_state_does_not_claim_a_start() {
        for reply in [json!({}), Value::Null, json!({"name":"a.3mf"})] {
            let text = dispatched(&reply);
            assert!(text.contains("Check the printer"), "{text}");
            assert!(!text.contains("Started"), "{text}");
        }
    }
}
