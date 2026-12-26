use super::Report;
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
const LISTED: usize = 20;
#[derive(Serialize)]
pub(super) struct Difference {
    setting: String,
    a: Value,
    b: Value,
}
#[derive(Serialize)]
pub(super) struct Differences {
    // Preserve the existing report-field comparison keys alongside named differences.
    #[serde(flatten)]
    fields: BTreeMap<String, Value>,
    changes: Vec<Difference>,
    count: usize,
    omitted: usize,
}
pub(super) fn compare(a: &Report, b: &Report) -> Result<Differences, String> {
    let a = serde_json::to_value(a).map_err(|e| e.to_string())?;
    let b = serde_json::to_value(b).map_err(|e| e.to_string())?;
    let mut answer = Differences {
        fields: BTreeMap::new(),
        changes: Vec::new(),
        count: 0,
        omitted: 0,
    };
    fn walk(path: &str, a: &Value, b: &Value, answer: &mut Differences) {
        if a == b {
            return;
        }
        if let (Some(a), Some(b)) = (a.as_object(), b.as_object()) {
            let keys: BTreeSet<_> = a.keys().chain(b.keys()).collect();
            for key in keys {
                walk(
                    &if path.is_empty() {
                        key.clone()
                    } else {
                        format!("{path}.{key}")
                    },
                    a.get(key).unwrap_or(&Value::Null),
                    b.get(key).unwrap_or(&Value::Null),
                    answer,
                );
            }
        } else {
            answer.count += 1;
            if answer.changes.len() < LISTED {
                // Report-sized lists are summarized here rather than copied without limit.
                let bounded = |v: &Value| match v {
                    Value::Array(v) if v.len() > LISTED => {
                        serde_json::json!({"items":v.iter().take(LISTED).collect::<Vec<_>>(), "count":v.len(), "omitted":v.len()-LISTED})
                    }
                    _ => v.clone(),
                };
                answer.changes.push(Difference {
                    setting: path.into(),
                    a: bounded(a),
                    b: bounded(b),
                });
            }
        }
    }
    if let (Some(a), Some(b)) = (a.as_object(), b.as_object()) {
        for key in a.keys().chain(b.keys()).collect::<BTreeSet<_>>() {
            let (a, b) = (
                a.get(key).unwrap_or(&Value::Null),
                b.get(key).unwrap_or(&Value::Null),
            );
            if a == b {
                continue;
            }
            let mut field = serde_json::Map::new();
            for (side, value) in [("a", a), ("b", b)] {
                let (shown, count) = match value {
                    Value::Array(items) if items.len() > LISTED => (
                        Value::Array(items.iter().take(LISTED).cloned().collect()),
                        Some(items.len()),
                    ),
                    Value::Object(items) if items.len() > LISTED => (
                        Value::Object(
                            items
                                .iter()
                                .take(LISTED)
                                .map(|(k, v)| (k.clone(), v.clone()))
                                .collect(),
                        ),
                        Some(items.len()),
                    ),
                    _ => (value.clone(), None),
                };
                field.insert(side.into(), shown);
                if let Some(count) = count {
                    field.insert(format!("{side}_count"), count.into());
                    field.insert(format!("{side}_omitted"), (count - LISTED).into());
                }
            }
            answer.fields.insert(key.clone(), Value::Object(field));
        }
    }
    walk("", &a, &b, &mut answer);
    answer.omitted = answer.count.saturating_sub(answer.changes.len());
    Ok(answer)
}
pub(super) fn text(answer: &Differences) -> String {
    let mut text = format!(
        "{} differences ({} omitted)\n",
        answer.count, answer.omitted
    );
    for difference in &answer.changes {
        text.push_str(&format!(
            "{}: {} -> {}\n",
            difference.setting, difference.a, difference.b
        ));
    }
    for (field, value) in &answer.fields {
        text.push_str(&format!("{field}: {value}\n"));
    }
    text
}
