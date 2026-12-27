//! Local record routes under the ordinary service authentication and origin guards.
use super::{backend_error, bad, Problem, Shared};
use crate::spools::{self, Change, Report};
use axum::extract::{Path, Query, State};
use axum::Json;
use serde::Deserialize;
use std::collections::HashMap;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Add {
    name: String,
    material: String,
    color: Option<String>,
    left: serde_json::Number,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Set {
    left: serde_json::Number,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Load {
    printer: String,
    #[serde(default)]
    slot: u8,
}
fn no_query(query: HashMap<String, String>) -> Result<(), Problem> {
    if !query.is_empty() {
        return Err(bad(
            "Spool routes take no query fields. Use the JSON request fields.",
        ));
    }
    Ok(())
}
fn grams(value: serde_json::Number) -> Result<u64, Problem> {
    spools::grams(&value.to_string()).map_err(bad)
}
async fn change(app: &Shared, change: Change) -> Result<Json<Report>, Problem> {
    spools::change(&app.config.storage.data_dir, change)
        .await
        .map(Json)
        .map_err(backend_error)
}
pub(super) async fn list(
    State(app): State<Shared>,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Json<Report>, Problem> {
    no_query(q)?;
    change(&app, Change::List).await
}
pub(super) async fn add(
    State(app): State<Shared>,
    Query(q): Query<HashMap<String, String>>,
    Json(body): Json<Add>,
) -> Result<(axum::http::StatusCode, Json<Report>), Problem> {
    no_query(q)?;
    Ok((
        axum::http::StatusCode::CREATED,
        change(
            &app,
            Change::Add {
                name: body.name,
                material: body.material,
                color: body.color,
                left: grams(body.left)?,
            },
        )
        .await?,
    ))
}
pub(super) async fn set(
    State(app): State<Shared>,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
    Json(body): Json<Set>,
) -> Result<Json<Report>, Problem> {
    no_query(q)?;
    change(
        &app,
        Change::Set {
            id,
            left: grams(body.left)?,
        },
    )
    .await
}
pub(super) async fn load(
    State(app): State<Shared>,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
    Json(body): Json<Load>,
) -> Result<Json<Report>, Problem> {
    no_query(q)?;
    change(
        &app,
        Change::Load {
            id,
            printer: body.printer,
            slot: body.slot,
        },
    )
    .await
}
pub(super) async fn unload(
    State(app): State<Shared>,
    Query(q): Query<HashMap<String, String>>,
    Json(body): Json<Load>,
) -> Result<Json<Report>, Problem> {
    no_query(q)?;
    change(
        &app,
        Change::Unload {
            printer: body.printer,
            slot: body.slot,
        },
    )
    .await
}
pub(super) async fn remove(
    State(app): State<Shared>,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Json<Report>, Problem> {
    no_query(q)?;
    change(&app, Change::Remove { id }).await
}
