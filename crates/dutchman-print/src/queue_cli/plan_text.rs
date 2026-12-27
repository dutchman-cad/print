use serde_json::Value;
fn date(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .and_then(|s| {
            time::OffsetDateTime::parse(s, &time::format_description::well_known::Rfc3339).ok()
        })
        .map(|t| {
            let local = time::UtcOffset::local_offset_at(t)
                .map(|offset| t.to_offset(offset))
                .unwrap_or(t);
            local.to_string()
        })
        .unwrap_or_else(|| "unknown".into())
}
pub(super) fn render(reply: &Value) -> String {
    let mut text = String::new();
    for (key, title) in [
        ("current", "Current order"),
        ("suggested", "Suggested order"),
    ] {
        let Some(plan) = reply.get(key).filter(|v| !v.is_null()) else {
            continue;
        };
        text.push_str(&format!("{title}\n"));
        if let Some(rows) = plan.get("entries").and_then(Value::as_array) {
            for row in rows {
                let id = row.get("id").and_then(Value::as_str).unwrap_or("unknown");
                let printer = row.get("printer").and_then(Value::as_str).unwrap_or("none");
                let reason = row
                    .get("reason")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ");
                text.push_str(&format!(
                    "{id}: {printer}, {} to {}. {reason}\n",
                    date(row.get("start")),
                    date(row.get("end"))
                ));
            }
        }
        if let Some(rows) = plan.get("printers").and_then(Value::as_array) {
            for row in rows {
                text.push_str(&format!(
                    "{} free from {}\n",
                    row.get("id").and_then(Value::as_str).unwrap_or("unknown"),
                    date(row.get("free_from"))
                ));
            }
        }
        if plan.get("done").is_some_and(|v| !v.is_null()) {
            text.push_str(&format!("Finished: {}\n", date(plan.get("done"))));
        } else {
            text.push_str(&format!(
                "At least until {}; completion unknown.\n",
                date(plan.get("at_least_until"))
            ));
        }
    }
    text.push_str(&format!(
        "Saved: {} minutes, {} filament changes.\n",
        reply
            .get("seconds_saved")
            .and_then(Value::as_i64)
            .unwrap_or(0)
            / 60,
        reply
            .get("changes_saved")
            .and_then(Value::as_u64)
            .unwrap_or(0)
    ));
    if let Some(moves) = reply.get("moves").and_then(Value::as_array) {
        for command in moves.iter().filter_map(Value::as_str) {
            text.push_str(command);
            text.push('\n');
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn plan_text_keeps_queue_reason_on_one_line() {
        let reply = serde_json::json!({"current": {
            "entries": [
                {"id":"material", "reason":"Needs PETG\non workbench."},
                {"id":"unknown", "reason":"No estimate."},
                {"id":"refused", "reason":"Nothing was sent. Review again."}
            ], "at_least_until":"2026-01-01T00:00:00Z"
        }});
        let text = render(&reply);
        for (id, reason) in [
            ("material", "Needs PETG on workbench."),
            ("unknown", "No estimate."),
            ("refused", "Nothing was sent. Review again."),
        ] {
            assert!(text
                .lines()
                .any(|line| line.starts_with(id) && line.ends_with(reason)));
        }
    }
}
