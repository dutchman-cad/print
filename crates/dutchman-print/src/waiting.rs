//! `GET /api/v1/jobs`: prepared jobs that wait for a person. It only reads what is stored: it
//! contacts no printer and saves nothing.
use super::*;
use std::collections::HashSet;

pub(super) const LIMIT: usize = 100;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Filter {
    printer: Option<String>,
}
#[derive(serde::Serialize)]
pub(super) struct Waiting {
    #[serde(flatten)]
    pub(super) job: Job,
    /// Unix time in seconds.
    pub(super) added_at: u64,
    /// Unix time in seconds. A queued job stays as long as its entry, so it has none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) expires_at: Option<u64>,
    pub(super) queued: bool,
}
#[derive(serde::Serialize)]
pub(super) struct Listing {
    pub(super) jobs: Vec<Waiting>,
    /// More jobs wait than are listed here.
    pub(super) more: bool,
}

pub(super) async fn list(
    State(app): State<Shared>,
    Query(filter): Query<Filter>,
) -> Result<Json<Listing>, Problem> {
    // Each lock is held only to copy what is needed.
    let (mut queued, mut hidden) = (HashSet::new(), HashSet::new());
    for entry in app.queue.lock().await.iter() {
        let ids = std::iter::once(&entry.job).chain(&entry.prepared);
        if entry.attempted {
            hidden.extend(ids.cloned());
        } else {
            queued.insert(entry.job.clone());
            // A copy prepared for another printer is the same part as the entry's job.
            hidden.extend(entry.prepared.clone().filter(|id| *id != entry.job));
        }
    }
    let (now, keep) = (app.config.clock.now(), app.config.storage.keep);
    let mut stored: Vec<(Duration, String)> = app
        .saved
        .lock()
        .await
        .iter()
        .filter(|(id, saved)| {
            !hidden.contains(*id)
                && (queued.contains(*id) || now.saturating_sub(saved.created) <= keep)
        })
        .map(|(id, saved)| (saved.created, id.clone()))
        .collect();
    stored.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let ids: Vec<&str> = stored.iter().map(|(_, id)| id.as_str()).collect();
    let mut found = app
        .backend
        .waiting_jobs(&ids)
        .await
        .map_err(backend_error)?;
    let mut matching = stored.iter().filter_map(|(created, id)| {
        let job = found.remove(id)?;
        if !crate::access::visible(&job.printer) {
            return None;
        }
        if filter.printer.as_ref().is_some_and(|p| *p != job.printer) {
            return None;
        }
        let queued = queued.contains(id);
        Some(Waiting {
            job,
            added_at: created.as_secs(),
            expires_at: (!queued).then(|| created.saturating_add(keep).as_secs()),
            queued,
        })
    });
    let jobs: Vec<_> = matching.by_ref().take(LIMIT).collect();
    let more = matching.next().is_some();
    Ok(Json(Listing { jobs, more }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api_field_docs::assert_fields;

    #[test]
    fn waiting_job_fields_are_documented() {
        let job = Job {
            detail: Some("synthetic".into()),
            id: "synthetic".into(),
            printer: "synthetic".into(),
            name: "synthetic".into(),
            state: crate::backend::JobState::Ready,
            estimate: Default::default(),
            progress: None,
            seconds_left: None,
        };
        let waiting = Waiting {
            job,
            added_at: 1,
            expires_at: Some(2),
            queued: false,
        };
        assert_fields(&waiting, "### Waiting job fields");
        let listing = Listing {
            jobs: vec![waiting],
            more: false,
        };
        assert_fields(&listing, "### Waiting job list fields");
    }
}
