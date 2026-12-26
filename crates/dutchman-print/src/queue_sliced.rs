//! Queue entries for an already sliced file that may go to other printers than its own.
use super::*;

/// The folder id, path, and options of a job's stored file.
async fn stored(app: &App, job: &str) -> Option<(String, PathBuf, Options)> {
    let (files, options) = {
        let saved = app.saved.lock().await;
        let saved = saved.get(job)?;
        (saved.folder(job).to_owned(), saved.options.clone())
    };
    let folder = crate::job_dir(&app.config.storage.data_dir, &files).ok()?;
    let file = folder.join(ModelKind::stored(&folder).file_name());
    Some((files, file, options))
}

/// The printer model that lets a new entry go to another printer. Refuses a file that names none.
pub(super) async fn model(app: &App, job: &str) -> Result<String, Problem> {
    if app
        .backend
        .review_digest(Some(job))
        .await
        .map_err(backend_error)?
        .is_none()
    {
        return Err(refused("Prepare and review the original job again."));
    }
    let (_, file, options) = stored(app, job).await.ok_or_else(missing)?;
    crate::sliced_fit::named(&file, &options)
        .await
        .map_err(backend_error)?
        .ok_or_else(|| refused(crate::sliced_fit::UNNAMED))
}

/// Whether the entry was added for other printers and this one is of its kind.
fn may_go(app: &App, entry: &Entry, source: &str, printer: &str) -> bool {
    let kind = |id: &str| app.backend.queue_profile(id).map(|(kind, _)| kind);
    let Some(target) = kind(printer) else {
        return false;
    };
    entry.file_model.is_some()
        && entry.profile.is_none()
        && kind(source).as_ref() == Some(&target)
        && entry.kind.as_ref().is_none_or(|wanted| *wanted == target)
}

/// Whether the file passes the checks of a printer it was not added for.
pub(super) async fn fits(app: &App, entry: &Entry, source: &str, printer: &str) -> bool {
    if !may_go(app, entry, source, printer) {
        return false;
    }
    let Some((files, file, options)) = stored(app, &entry.job).await else {
        return false;
    };
    app.backend
        .check_sliced(&files, &file, source, printer, &options, false)
        .await
        .is_ok()
}

/// As `fits`, from what matching last found, because a list reads no file and no printer.
pub(super) fn fitted(app: &App, entry: &Entry, saved: &Saved, source: &str, printer: &str) -> bool {
    may_go(app, entry, source, printer)
        && app.backend.sliced_fit(saved.folder(&entry.job), printer) == Some(Ok(()))
}

/// Why an entry for other printers waits, when more than a busy printer is in the way.
pub(super) async fn waiting(app: &App, entry: &Entry) -> Option<String> {
    entry.file_model.as_ref()?;
    let source = app.backend.job_printer(&entry.job).await.ok()?;
    let Some((kind, _)) = app.backend.queue_profile(&source) else {
        return Some("This file was added for a printer that is no longer in the configuration, so Print cannot tell which printers are of the same kind. Remove this entry and add the file again for a configured printer.".into());
    };
    let target = &entry.target;
    if target == "any" || *target == source {
        return None;
    }
    let Some((other, _)) = app.backend.queue_profile(target) else {
        return Some(format!("Printer {target} is no longer in the configuration. Remove this entry and add the file again for a configured printer."));
    };
    if other != kind {
        return Some(format!("This file is already sliced for a {kind} printer, but printer {target} is a {other} printer. Slice the part for printer {target} and add that file."));
    }
    let files = app
        .saved
        .lock()
        .await
        .get(&entry.job)?
        .folder(&entry.job)
        .to_owned();
    app.backend.sliced_fit(&files, target)?.err()
}
