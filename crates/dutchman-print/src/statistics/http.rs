//! Presentation helpers. Estimate advice reads history only and never changes slicer time.
use super::*;
use crate::backend::{Backend, Estimate};
use std::path::Path;
pub async fn decorate(root: &Path, backend: &dyn Backend, printer: &str, estimate: &mut Estimate) {
    if estimate.sliced {
        return;
    }
    let (Some(seconds), Some(slicer)) = (estimate.seconds, backend.statistics_slicer(printer))
    else {
        return;
    };
    let advice = async {
        let records = crate::history::journal(root).await.ok()?;
        let selected: Vec<_> = records
            .iter()
            .filter(|r| {
                r.printer == printer && r.statistics.slicer.as_deref() == Some(slicer.as_str())
            })
            .collect();
        let (_, factors) = analysis::analyze(&selected, OffsetDateTime::now_utc());
        factors.first()?.usually_seconds(seconds)
    };
    if let Ok(Some(seconds)) =
        tokio::time::timeout(std::time::Duration::from_millis(200), advice).await
    {
        estimate.usually_seconds = Some(seconds);
    }
}

/// One scraper refresh at a time. No action, queue, or history locks span printer reads.
type Snapshot = Option<(std::time::Instant, Vec<crate::backend::Printer>)>;
#[derive(Default)]
pub(crate) struct Metrics {
    pub refresh: tokio::sync::Mutex<()>,
    pub snapshot: tokio::sync::Mutex<Snapshot>,
}
pub(crate) fn prometheus(
    printers: &[crate::backend::Printer],
    totals: &Totals,
    queue: usize,
    age: Option<f64>,
) -> String {
    let mut states = BTreeMap::<String, u64>::new();
    for p in printers {
        *states.entry(p.state.to_string()).or_default() += 1;
    }
    let mut out = String::from("# HELP dutchman_print_printers Printers by last observed state.\n# TYPE dutchman_print_printers gauge\n");
    for state in [
        "idle",
        "printing",
        "paused",
        "attention",
        "busy",
        "error",
        "offline",
    ] {
        out.push_str(&format!(
            "dutchman_print_printers{{state=\"{state}\"}} {}\n",
            states.get(state).copied().unwrap_or(0)
        ));
    }
    out.push_str("# HELP dutchman_print_prints_total Recorded terminal prints by outcome.\n# TYPE dutchman_print_prints_total counter\n");
    for (outcome, count) in [
        ("done", totals.done),
        ("failed", totals.failed),
        ("stopped", totals.stopped),
        ("cancelled", totals.cancelled),
        ("unknown", totals.unknown),
    ] {
        out.push_str(&format!(
            "dutchman_print_prints_total{{outcome=\"{outcome}\"}} {count}\n"
        ));
    }
    out.push_str(&format!("# HELP dutchman_print_hours_total Recorded wall hours, including pauses.\n# TYPE dutchman_print_hours_total counter\ndutchman_print_hours_total {}\n# HELP dutchman_print_queue_length Queue entries, including attempted entries.\n# TYPE dutchman_print_queue_length gauge\ndutchman_print_queue_length {queue}\n",totals.hours));
    out.push_str("# HELP dutchman_print_status_age_seconds Age of the last completed fleet status read. Absent before the first read.\n# TYPE dutchman_print_status_age_seconds gauge\n");
    if let Some(age) = age {
        out.push_str(&format!("dutchman_print_status_age_seconds {age}\n"));
    }
    out
}
