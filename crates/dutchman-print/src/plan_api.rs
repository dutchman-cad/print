//! Snapshot acquisition is bounded independently of machine actions.
use super::*;
use crate::{backend::PrinterState, plan};
use serde::{Deserialize, Serialize};
#[derive(Deserialize)]
pub(super) struct Options {
    #[serde(default = "ten")]
    clear_minutes: u32,
    #[serde(default)]
    suggest: bool,
    away: Option<String>,
}
fn ten() -> u32 {
    10
}
#[derive(Serialize)]
struct Reply {
    current: plan::Plan,
    suggested: Option<plan::Plan>,
    seconds_saved: i64,
    changes_saved: usize,
    moves: Vec<String>,
}
pub(super) async fn get(
    State(app): State<Shared>,
    Query(options): Query<Options>,
) -> Result<Json<serde_json::Value>, Problem> {
    tokio::time::timeout(Duration::from_secs(10), snapshot(&app, options))
        .await
        .map_err(|_| bad("Plan timed out. Try again with fewer entries."))?
}
async fn snapshot(app: &App, options: Options) -> Result<Json<serde_json::Value>, Problem> {
    let entries = app.queue.lock().await.clone();
    if entries.len() > 1000 {
        return Err(bad("Plan capacity exceeded. Use at most 1,000 entries."));
    }
    let printers = app.backend.printers().await.map_err(backend_error)?;
    if printers.len() > 1000 {
        return Err(bad("Plan capacity exceeded. Use at most 1,000 printers."));
    }
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let away = away_intervals(options.away.as_deref(), now).await?;
    let mut inputs = Vec::new();
    for entry in entries.iter().filter(|e| !e.attempted) {
        let job = app.backend.job(&entry.job).await.ok();
        let mut fits = Vec::new();
        for printer in &printers {
            if queue::compatible_for_plan(app, entry, printer).await {
                fits.push(printer.id.clone());
            }
        }
        inputs.push(plan::Entry {
            id: entry.id.clone(),
            seconds: job.and_then(|j| j.estimate.seconds),
            material: app
                .saved
                .lock()
                .await
                .get(&entry.job)
                .and_then(|s| s.options.filament_profile.clone()),
            fits,
        });
    }
    let availability: Vec<_> = printers
        .iter()
        .map(|p| {
            let free = match p.state {
                PrinterState::Idle => Some(now),
                PrinterState::Printing => p
                    .seconds_left
                    .and_then(|s| i64::try_from(s).ok())
                    .and_then(|s| now.checked_add(s)),
                _ => None,
            };
            let clear = p.state != PrinterState::Idle || p.needs_clearing != Some(false);
            plan::Printer {
                id: p.id.clone(),
                free_from: if clear {
                    free.and_then(|t| t.checked_add(i64::from(options.clear_minutes) * 60))
                } else {
                    free
                },
                reason: Some(
                    if p.state == PrinterState::Offline {
                        "Printer offline."
                    } else if clear {
                        "Bed must be cleared."
                    } else {
                        "Printer busy."
                    }
                    .into(),
                ),
            }
        })
        .collect();
    let current =
        plan::calculate(&inputs, &availability, now, options.clear_minutes, &away).map_err(bad)?;
    let mut suggested = None;
    let mut moves = Vec::new();
    let mut seconds_saved = 0;
    let mut changes_saved = 0;
    if options.suggest && entries.iter().all(|e| !e.attempted) {
        inputs.sort_by_key(|e| (e.material.clone(), std::cmp::Reverse(e.seconds)));
        let candidate = plan::calculate(&inputs, &availability, now, options.clear_minutes, &away)
            .map_err(bad)?;
        if let (Some(before), Some(after)) = (current.done, candidate.done) {
            if after <= before && (after < before || candidate.changes < current.changes) {
                seconds_saved = before.saturating_sub(after);
                changes_saved = current.changes.saturating_sub(candidate.changes);
                for (position, entry) in inputs.iter().enumerate() {
                    moves.push(format!("dutchman-print queue move {} {position}", entry.id));
                }
                suggested = Some(candidate);
            }
        }
    }
    let mut value = serde_json::to_value(Reply {
        current,
        suggested,
        seconds_saved,
        changes_saved,
        moves,
    })
    .map_err(internal)?;
    timestamps(&mut value);
    Ok(Json(value))
}

// Resolve each real minute independently: a repeated hour occurs twice and a skipped
// hour contributes no real minutes. The horizon is deliberately bounded to 31 days.
async fn away_intervals(window: Option<&str>, now: i64) -> Result<Vec<(i64, i64)>, Problem> {
    let Some(window) = window else {
        return Ok(Vec::new());
    };
    fn minute(text: &str) -> Option<u16> {
        let (h, m) = text.split_once(':')?;
        if h.len() != 2 || m.len() != 2 {
            return None;
        }
        let h: u16 = h.parse().ok()?;
        let m: u16 = m.parse().ok()?;
        (h < 24 && m < 60).then_some(h * 60 + m)
    }
    let (begin, end) = window
        .split_once('-')
        .and_then(|(a, b)| minute(a).zip(minute(b)))
        .filter(|(a, b)| a != b)
        .ok_or_else(|| bad("Use an away window HH:MM-HH:MM with different times."))?;
    let mut intervals: Vec<(i64, i64)> = Vec::new();
    for n in 0..(31 * 24 * 60) {
        if n % 60 == 0 {
            tokio::task::yield_now().await;
        }
        let timestamp = now - now.rem_euclid(60) + i64::from(n) * 60;
        let utc = time::OffsetDateTime::from_unix_timestamp(timestamp).map_err(internal)?;
        let offset = time::UtcOffset::local_offset_at(utc).map_err(|_| {
            bad("Cannot read the server time zone. Configure its local time zone and try again.")
        })?;
        let local = utc.to_offset(offset);
        let value = u16::from(local.hour()) * 60 + u16::from(local.minute());
        let absent = if begin < end {
            value >= begin && value < end
        } else {
            value >= begin || value < end
        };
        if absent {
            if let Some(last) = intervals.last_mut().filter(|last| last.1 == timestamp) {
                last.1 += 60;
            } else {
                intervals.push((timestamp, timestamp + 60));
            }
        }
    }
    // Beyond the calendar horizon, time is unknown rather than assuming attendance.
    intervals.push((now + 31 * 86400 - 60, i64::MAX));
    Ok(intervals)
}

fn timestamps(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Object(fields) => {
            for (key, value) in fields {
                if matches!(
                    key.as_str(),
                    "start" | "end" | "done" | "free_from" | "at_least_until"
                ) {
                    if let Some(seconds) = value.as_i64() {
                        *value = time::OffsetDateTime::from_unix_timestamp(seconds)
                            .ok()
                            .and_then(|t| {
                                t.format(&time::format_description::well_known::Rfc3339)
                                    .ok()
                            })
                            .map(serde_json::Value::String)
                            .unwrap_or(serde_json::Value::Null);
                    }
                } else {
                    timestamps(value);
                }
            }
        }
        serde_json::Value::Array(values) => {
            for value in values {
                timestamps(value);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn plan_handler_empty_snapshot_json() {
        let directory = tempfile::tempdir().unwrap();
        let app = crate::server::coverage_tests::app(directory.path());
        let Json(reply) = get(
            State(app),
            Query(Options {
                clear_minutes: 10,
                suggest: true,
                away: None,
            }),
        )
        .await
        .unwrap();
        assert_eq!(reply["current"]["entries"], serde_json::json!([]));
        assert!(reply["current"]["done"].as_str().unwrap().ends_with('Z'));
        assert!(reply["moves"].as_array().unwrap().is_empty());
    }
    #[tokio::test]
    async fn plan_refuses_equal_away_hours() {
        assert!(away_intervals(Some("22:00-22:00"), 0).await.is_err());
        assert!(away_intervals(Some("24:00-07:00"), 0).await.is_err());
    }
}
