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
    // A printer that is switched off takes about four seconds to be reported offline, and the
    // forecast still has to come back for the others.
    tokio::time::timeout(Duration::from_secs(10), snapshot(&app, options))
        .await
        .map_err(|_| bad("Plan timed out while reading the printers and the queue. Check slow or unreachable printers, then try again."))?
}
async fn snapshot(app: &App, options: Options) -> Result<Json<serde_json::Value>, Problem> {
    if options.clear_minutes > 1440 {
        return Err(bad("Use clear minutes from 0 to 1,440."));
    }
    let entries = {
        let queue = app.queue.lock().await;
        if queue.len() > 1000 {
            return Err(bad("Plan capacity exceeded. Use at most 1,000 entries."));
        }
        queue.clone()
    };
    let printers = app.backend.printers().await.map_err(backend_error)?;
    if printers.len() > 1000 {
        return Err(bad("Plan capacity exceeded. Use at most 1,000 printers."));
    }
    // Refuse before the per-pair backend checks, which may read prepared files.
    if entries.len().saturating_mul(printers.len()) > 10_000 {
        return Err(bad(
            "Plan capacity exceeded. Use at most 10,000 entry-printer combinations.",
        ));
    }
    let now = i64::try_from(app.config.clock.now().as_secs())
        .map_err(|_| bad("Plan time is out of range. Check the server clock."))?;
    let away = away_intervals(options.away.as_deref(), now).await?;
    let mut inputs = Vec::new();
    for entry in entries.iter().filter(|e| !e.attempted) {
        let reviewed = entry.prepared.as_ref().unwrap_or(&entry.job);
        let job = app.backend.job(reviewed).await.ok();
        let mut fits = Vec::new();
        for (index, printer) in printers.iter().enumerate() {
            if index % 32 == 0 {
                tokio::task::yield_now().await;
            }
            if queue::compatible_for_plan(app, entry, printer).await {
                fits.push(printer.id.clone());
            }
        }
        let material = app
            .saved
            .lock()
            .await
            .get(reviewed)
            .and_then(|s| s.options.filament_profile.clone())
            .or_else(|| {
                job.as_ref()
                    .and_then(|j| app.backend.queue_profile(&j.printer))
                    .and_then(|(_, options)| options.filament_profile)
            });
        let reason = if fits.is_empty() {
            entry.reason.clone().or_else(|| {
                let material = material.as_ref()?;
                let (_, target) = app.backend.queue_profile(&entry.target)?;
                (target.filament_profile.as_ref() != Some(material))
                    .then(|| format!("Needs {material} on {}.", entry.target))
            })
        } else {
            None
        };
        inputs.push(plan::Entry {
            id: entry.id.clone(),
            seconds: job.and_then(|j| j.estimate.seconds),
            material,
            reason,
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
                    free.and_then(|t| plan::cleared_at(t, options.clear_minutes, &away))
                } else {
                    free
                },
                reason: Some(
                    if p.state == PrinterState::Offline {
                        "Printer offline."
                    } else if p.state == PrinterState::Paused {
                        "Printer paused; resume it before planning its finish."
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
    let can_suggest = entries.iter().all(|e| !e.attempted);
    let reply = tokio::task::spawn_blocking(move || {
        calculate_reply(inputs, availability, now, options, away, can_suggest)
    })
    .await
    .map_err(internal)??;
    let mut value = serde_json::to_value(reply).map_err(internal)?;
    timestamps(&mut value);
    Ok(Json(value))
}

fn calculate_reply(
    mut inputs: Vec<plan::Entry>,
    availability: Vec<plan::Printer>,
    now: i64,
    options: Options,
    away: Vec<(i64, i64)>,
    can_suggest: bool,
) -> Result<Reply, Problem> {
    let current =
        plan::calculate(&inputs, &availability, now, options.clear_minutes, &away).map_err(bad)?;
    let mut suggested = None;
    let mut moves = Vec::new();
    let mut seconds_saved = 0;
    let mut changes_saved = 0;
    if options.suggest && can_suggest {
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
    Ok(Reply {
        current,
        suggested,
        seconds_saved,
        changes_saved,
        moves,
    })
}
// Resolve each real minute independently: a repeated hour occurs twice and a skipped
// hour contributes no real minutes. The horizon is deliberately bounded to 31 days.
async fn away_intervals(window: Option<&str>, now: i64) -> Result<Vec<(i64, i64)>, Problem> {
    away_with_offset(window, now, |utc| {
        time::UtcOffset::local_offset_at(utc).map_err(|_| {
            bad("Cannot read the server time zone. Configure its local time zone and try again.")
        })
    })
    .await
}

async fn away_with_offset(
    window: Option<&str>,
    now: i64,
    offset_at: impl Fn(time::OffsetDateTime) -> Result<time::UtcOffset, Problem>,
) -> Result<Vec<(i64, i64)>, Problem> {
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
    let first = now
        .checked_sub(now.rem_euclid(60))
        .ok_or_else(|| bad("Plan time is out of range. Check the server clock."))?;
    let horizon = first
        .checked_add(31 * 86400)
        .ok_or_else(|| bad("Plan time is out of range. Check the server clock."))?;
    for n in 0..(31 * 24 * 60) {
        if n % 60 == 0 {
            tokio::task::yield_now().await;
        }
        let timestamp = first + i64::from(n) * 60;
        let utc = time::OffsetDateTime::from_unix_timestamp(timestamp)
            .map_err(|_| bad("Plan time is out of range. Check the server clock."))?;
        let offset = offset_at(utc)?;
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
    intervals.push((horizon, i64::MAX));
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
    async fn plan_preserves_queues_saved_reason_when_no_printer_fits() {
        let directory = tempfile::tempdir().unwrap();
        let app = crate::server::coverage_tests::app(directory.path());
        app.queue.lock().await.push(queue::Entry {
            id: "waiting".into(),
            job: "missing".into(),
            target: "workbench".into(),
            profile: None,
            kind: None,
            reason: Some("Nothing was sent. Review again.".into()),
            prepared: None,
            attempted: false,
            copy: None,
            file_model: None,
        });
        let Json(reply) = get(
            State(app),
            Query(Options {
                clear_minutes: 10,
                suggest: false,
                away: None,
            }),
        )
        .await
        .unwrap();
        let row = &reply["current"]["entries"][0];
        assert!(row["printer"].is_null());
        assert_eq!(row["reason"], "Nothing was sent. Review again.");
    }
    #[tokio::test]
    async fn plan_refuses_invalid_clearing_time_before_matching() {
        let directory = tempfile::tempdir().unwrap();
        let app = crate::server::coverage_tests::app(directory.path());
        let error = get(
            State(app),
            Query(Options {
                clear_minutes: u32::MAX,
                suggest: false,
                away: None,
            }),
        )
        .await
        .err()
        .unwrap();
        assert_eq!(error.0, StatusCode::BAD_REQUEST);
        assert_eq!(error.1.message, "Use clear minutes from 0 to 1,440.");
    }
    #[tokio::test]
    async fn plan_refuses_equal_away_hours() {
        assert!(away_intervals(Some("22:00-22:00"), 0).await.is_err());
        assert!(away_intervals(Some("24:00-07:00"), 0).await.is_err());
        for now in [i64::MIN, i64::MAX] {
            assert!(away_intervals(Some("22:00-07:00"), now).await.is_err());
        }
    }
}

#[cfg(test)]
mod calendar_tests {
    use super::*;
    fn epoch(text: &str) -> i64 {
        time::OffsetDateTime::parse(text, &time::format_description::well_known::Rfc3339)
            .unwrap()
            .unix_timestamp()
    }
    #[tokio::test]
    async fn plan_away_resolves_both_daylight_saving_transitions() {
        // New York's public calendar rules, supplied as offsets so no test mutates TZ.
        for (begin, transition, end, before, after, hours) in [
            (
                "2026-03-08T03:00:00Z",
                "2026-03-08T07:00:00Z",
                "2026-03-08T11:00:00Z",
                -5,
                -4,
                8,
            ),
            (
                "2026-11-01T02:00:00Z",
                "2026-11-01T06:00:00Z",
                "2026-11-01T12:00:00Z",
                -4,
                -5,
                10,
            ),
        ] {
            let start = epoch(begin);
            let transition = epoch(transition);
            let end = epoch(end);
            let offset = |utc: time::OffsetDateTime| {
                Ok(time::UtcOffset::from_hms(
                    if utc.unix_timestamp() < transition {
                        before
                    } else {
                        after
                    },
                    0,
                    0,
                )
                .unwrap())
            };
            let intervals = away_with_offset(Some("22:00-07:00"), start, offset)
                .await
                .unwrap();
            assert_eq!(intervals[0], (start, end));
            assert_eq!(end - start, hours * 3600);
            let result = plan::calculate(
                &[plan::Entry {
                    id: "after-away".into(),
                    seconds: Some(60),
                    material: None,
                    fits: vec!["p".into()],
                    reason: None,
                }],
                &[plan::Printer {
                    id: "p".into(),
                    free_from: Some(start),
                    reason: None,
                }],
                start,
                10,
                &intervals,
            )
            .unwrap();
            assert_eq!(result.entries[0].start, Some(end));
        }
    }
    #[tokio::test]
    async fn plan_away_repeated_minutes_occur_twice_and_missing_minutes_never_occur() {
        let transition = epoch("2026-11-01T06:00:00Z");
        let intervals =
            away_with_offset(Some("01:15-01:45"), epoch("2026-11-01T04:00:00Z"), |utc| {
                Ok(time::UtcOffset::from_hms(
                    if utc.unix_timestamp() < transition {
                        -4
                    } else {
                        -5
                    },
                    0,
                    0,
                )
                .unwrap())
            })
            .await
            .unwrap();
        assert_eq!(
            intervals[0],
            (epoch("2026-11-01T05:15:00Z"), epoch("2026-11-01T05:45:00Z"))
        );
        assert_eq!(
            intervals[1],
            (epoch("2026-11-01T06:15:00Z"), epoch("2026-11-01T06:45:00Z"))
        );
        let transition = epoch("2026-03-08T07:00:00Z");
        let intervals =
            away_with_offset(Some("02:00-03:00"), epoch("2026-03-08T05:00:00Z"), |utc| {
                Ok(time::UtcOffset::from_hms(
                    if utc.unix_timestamp() < transition {
                        -5
                    } else {
                        -4
                    },
                    0,
                    0,
                )
                .unwrap())
            })
            .await
            .unwrap();
        assert_eq!(intervals[0].0, epoch("2026-03-09T06:00:00Z"));
    }
    #[tokio::test]
    async fn plan_away_midnight_finish_waits_for_attended_clearing() {
        let now = epoch("2026-01-01T21:30:00Z");
        let intervals = away_with_offset(Some("22:00-07:00"), now, |_| Ok(time::UtcOffset::UTC))
            .await
            .unwrap();
        assert_eq!(
            intervals[0],
            (epoch("2026-01-01T22:00:00Z"), epoch("2026-01-02T07:00:00Z"))
        );
        let entries: Vec<_> = ["first", "next"]
            .into_iter()
            .map(|id| plan::Entry {
                id: id.into(),
                seconds: Some(3600),
                fits: vec!["p".into()],
                material: None,
                reason: None,
            })
            .collect();
        let result = plan::calculate(
            &entries,
            &[plan::Printer {
                id: "p".into(),
                free_from: Some(now),
                reason: None,
            }],
            now,
            10,
            &intervals,
        )
        .unwrap();
        assert_eq!(result.entries[0].end, Some(epoch("2026-01-01T22:30:00Z")));
        assert_eq!(result.entries[1].start, Some(epoch("2026-01-02T07:10:00Z")));
    }
    #[tokio::test]
    async fn plan_away_keeps_last_minute_of_calendar_horizon() {
        let now = 37;
        let intervals = away_with_offset(Some("22:00-07:00"), now, |_| Ok(time::UtcOffset::UTC))
            .await
            .unwrap();
        assert_eq!(intervals.last(), Some(&(31 * 86400, i64::MAX)));
    }
}
