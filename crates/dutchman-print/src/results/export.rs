use super::*;
#[derive(Serialize)]
pub struct HistoryRow {
    #[serde(flatten)]
    pub record: Record,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Answer>,
}
/// Reading results can fail without hiding history or blocking its save.
pub async fn decorate(root: &Path, records: Vec<Record>) -> Vec<HistoryRow> {
    let (results, warning) = match load(root).await {
        Ok(results) => {
            let warning = results.warning.clone();
            (results, warning)
        }
        Err(error) => (Results::default(), Some(error.to_string())),
    };
    if warning_changed(root, warning.as_deref()) {
        if let Some(warning) = warning {
            log_line!("{warning}");
        }
    }
    records
        .into_iter()
        .map(|record| {
            let result = results.newest(&record).cloned();
            HistoryRow { record, result }
        })
        .collect()
}
// Track active warnings only. A successful read resets the warning for this data folder.
pub(super) fn warning_changed(root: &Path, warning: Option<&str>) -> bool {
    type Warnings = std::sync::Mutex<BTreeMap<std::path::PathBuf, String>>;
    static WARNINGS: std::sync::OnceLock<Warnings> = std::sync::OnceLock::new();
    let mut warnings = WARNINGS
        .get_or_init(Warnings::default)
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = std::path::absolute(root).unwrap_or_else(|_| root.to_owned());
    match warning {
        Some(warning) => {
            if warnings.get(&root).is_some_and(|old| old == warning) {
                return false;
            }
            warnings.insert(root, warning.into());
            true
        }
        None => {
            warnings.remove(&root);
            false
        }
    }
}
/// Original CSV is byte-identical when no row has an answer. Otherwise add one JSON column.
pub fn csv(rows: &[HistoryRow]) -> String {
    let records: Vec<_> = rows.iter().map(|r| r.record.clone()).collect();
    let original = crate::history::csv(&records);
    if rows.iter().all(|r| r.result.is_none()) {
        return original;
    }
    let header = original.split("\r\n").next().unwrap_or_default();
    let mut out = format!("{header},result\r\n");
    for row in rows {
        let single = crate::history::csv(std::slice::from_ref(&row.record));
        let line = single
            .split_once("\r\n")
            .map_or("", |(_, row)| row.strip_suffix("\r\n").unwrap_or(row));
        out.push_str(line);
        out.push(',');
        if let Some(result) = &row.result {
            if let Ok(json) = serde_json::to_string(result) {
                out.push('"');
                out.push_str(&json.replace('"', "\"\""));
                out.push('"');
            }
        }
        out.push_str("\r\n");
    }
    out
}
