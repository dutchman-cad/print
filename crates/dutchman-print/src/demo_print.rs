//! App-only: one click runs a whole print on the simulated printer, through the same
//! preparation, bed check, and Start as any other job. Real printers are refused.
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::Json;

use super::{backend_error, bad, claim, create_job, internal, Problem, Shared};
use crate::backend::{Backend as _, Job, JobState, PrinterState};

/// One minute: long enough to watch, short enough to wait for.
static FILE: &str = "; estimated printing time (normal mode) = 1m\n; filament used [mm] = 120\nT0\nG1 X0\n; nozzle_diameter = 0.4\n";

pub(super) async fn demo_print(
    State(app): State<Shared>,
    headers: HeaderMap,
) -> Result<Json<Job>, Problem> {
    let Some(session) = app.config.app.clone() else {
        return Err((StatusCode::NOT_FOUND, "Not Found".into()));
    };
    if headers
        .get("x-dutchman-print-app")
        .and_then(|value| value.to_str().ok())
        != Some("quit")
    {
        return Err((
            StatusCode::FORBIDDEN,
            "Use Try a demo print on this app's page.".into(),
        ));
    }
    // Set only while the config holds nothing but one simulated printer.
    if session.demo_config.is_none() {
        return Err(only_simulated());
    }
    if session
        .printer_form
        .as_ref()
        .is_some_and(|form| form.removing_demo())
    {
        return Err((
            StatusCode::CONFLICT,
            "The simulated printer is being removed. Wait for Print to start again.".into(),
        ));
    }
    let active = session.enter();
    // A closed page must not leave a prepared job behind, so this runs to its end.
    tokio::spawn(async move {
        let _active = active;
        let Ok(_one) = session.demo_print.try_lock() else {
            return Err((
                StatusCode::CONFLICT,
                "A demo print is already starting.".into(),
            ));
        };
        run(&app).await
    })
    .await
    .map_err(internal)?
    .map(Json)
}

fn only_simulated() -> Problem {
    (
        StatusCode::CONFLICT,
        "The demo print is only for the simulated printer. Your printers were left alone.".into(),
    )
}

async fn run(app: &Shared) -> Result<Job, Problem> {
    let printers = app.backend.printers().await.map_err(backend_error)?;
    let [printer] = printers.as_slice() else {
        return Err(only_simulated());
    };
    // The backend itself is asked, not the page or the saved config.
    if app.raw.printer_kind(&printer.id) != "simulated" {
        return Err(only_simulated());
    }
    if printer.state != PrinterState::Idle {
        return Err((
            StatusCode::CONFLICT,
            "The simulated printer is not idle. Wait until its print is done.".into(),
        ));
    }
    let request = Request::post(format!(
        "/api/v1/jobs?name=Demo%20print&printer={}",
        printer.id
    ))
    .header(header::CONTENT_TYPE, "text/x.gcode")
    .body(Body::from(FILE))
    .map_err(|_| bad("The demo print could not be prepared."))?;
    let job = create_job(app, request).await?;
    let started = start(app, &printer.id, &job.id).await;
    if started.is_err()
        && app
            .raw
            .job(&job.id)
            .await
            .is_ok_and(|job| job.state == JobState::Ready)
    {
        // A job left waiting would keep the simulated printer from being removed later.
        let _ = app.backend.cancel(&job.id).await;
        let _ = super::action_checkpoint(app, "cancel").await;
    }
    started
}

/// The click stands for the bed check: a simulated bed has nothing on it.
async fn start(app: &Shared, printer: &str, id: &str) -> Result<Job, Problem> {
    app.backend.clear(printer).await.map_err(backend_error)?;
    super::checkpoint(app).await?;
    crate::log_clear(printer);
    let _claim = claim(app, id).await?;
    let result = app.backend.start(id).await;
    let saved = super::action_checkpoint(app, "start").await;
    let job = result.map_err(backend_error)?;
    saved.map_err(|_| super::sent_action_save_error("start"))?;
    crate::log_action("start", &job);
    Ok(job)
}
