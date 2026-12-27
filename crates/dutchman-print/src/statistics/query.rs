//! Read only the bounded history journal. No saved totals or machine actions.
use super::*;
use std::path::Path;

/// Statistics cover retained history only. No network connections or printer actions.
pub async fn query(root: &Path, filter: &Filter, now: OffsetDateTime) -> Result<Report, Error> {
    filter.bounds()?;
    let records = {
        let _lock = crate::history::lock(root).await?;
        let mut records = crate::history::journal(root).await?;
        crate::safety::reconcile_stop_receipts(root, &mut records).await;
        records
    };
    let calculation_filter = filter.clone();
    let mut report =
        tokio::task::spawn_blocking(move || summarize(&records, &calculation_filter, now))
            .await
            .map_err(|_| {
                Error::Failed(
                    "Cannot calculate statistics. Try again with a narrower period.".into(),
                )
            })??;
    report.notes.push("Statistics cover the retained 10,000 history records only; older records are not included. Groups beyond 4096 are combined as [other groups]; diagnostic groups beyond 4096 are omitted.".into());
    Ok(report)
}
