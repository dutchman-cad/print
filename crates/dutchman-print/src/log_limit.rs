//! Keeps a repeating background failure from filling the log: one line when it starts or
//! changes reason, one reminder an hour, and one line when it ends. Only history reads and
//! writes that are retried on every poll come here. Actions, Stop and state saves do not.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

const REMIND: Duration = Duration::from_secs(3600);
const LIMIT: usize = 256;
const REASON: usize = 512;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Problem {
    /// Reading an ended job from its printer; the key is the job id.
    Read,
    /// Storing a history record; the key is the printer id.
    Write,
}

struct Failing {
    reason: String,
    since: Duration,
    written: Duration,
}

#[derive(Default)]
pub(crate) struct LogLimit {
    // Held only to read or change the map, never while writing to standard error.
    failing: Mutex<HashMap<(Problem, String), Failing>>,
    #[cfg(test)]
    pub(crate) lines: Mutex<Vec<String>>,
}

impl LogLimit {
    pub(crate) fn failed(
        &self,
        problem: Problem,
        key: &str,
        subject: &str,
        reason: &str,
        now: Duration,
    ) {
        let reason: String = crate::terminal_line(reason).chars().take(REASON).collect();
        let lasted = {
            let mut failing = self.failing.lock().unwrap_or_else(|e| e.into_inner());
            let full = failing.len() >= LIMIT;
            let entry = (problem, key.to_string());
            match failing.get_mut(&entry) {
                Some(state) => {
                    let changed = state.reason != reason;
                    if !changed && now.saturating_sub(state.written) < REMIND {
                        return;
                    }
                    state.written = now;
                    if changed {
                        state.reason.clone_from(&reason);
                        None
                    } else {
                        Some(now.saturating_sub(state.since))
                    }
                }
                None => {
                    // A full map writes every time rather than hiding a new failure.
                    if !full {
                        failing.insert(
                            entry,
                            Failing {
                                reason: reason.clone(),
                                since: now,
                                written: now,
                            },
                        );
                    }
                    None
                }
            }
        };
        let subject = crate::terminal_line(subject);
        let mut line = match problem {
            Problem::Read => format!(
                "Cannot read {subject} for print history: {reason} Print will try again; printer actions are unaffected."
            ),
            Problem::Write => format!(
                "Cannot write print history for {subject}: {reason} Printer actions are unaffected."
            ),
        };
        if let Some(lasted) = lasted {
            line.push_str(&format!(" Still failing after {}.", duration(lasted)));
        }
        self.write(line);
    }

    pub(crate) fn recovered(&self, problem: Problem, key: &str, subject: &str, now: Duration) {
        let state = self
            .failing
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&(problem, key.to_string()));
        let Some(state) = state else { return };
        let subject = crate::terminal_line(subject);
        let lasted = duration(now.saturating_sub(state.since));
        self.write(match problem {
            Problem::Read => format!("Print history can read {subject} again, after {lasted}."),
            Problem::Write => {
                format!("Print history is written again for {subject}, after {lasted}.")
            }
        });
    }

    fn write(&self, line: String) {
        #[cfg(test)]
        self.lines
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(line.clone());
        log_line!("{line}");
    }
}

fn duration(value: Duration) -> String {
    let seconds = value.as_secs();
    match (seconds / 3600, seconds % 3600 / 60) {
        (0, 0) => format!("{seconds} s"),
        (0, minutes) => format!("{minutes} min"),
        (hours, minutes) => format!("{hours} h {minutes} min"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fail(log: &LogLimit, key: &str, reason: &str, seconds: u64) {
        log.failed(
            Problem::Write,
            key,
            key,
            reason,
            Duration::from_secs(seconds),
        );
    }

    fn lines(log: &LogLimit) -> Vec<String> {
        log.lines.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    #[test]
    fn one_line_per_change_and_one_reminder_an_hour() {
        let log = LogLimit::default();
        for second in 0..1000 {
            fail(&log, "one", "Full.", second);
        }
        assert_eq!(
            lines(&log),
            ["Cannot write print history for one: Full. Printer actions are unaffected."]
        );
        fail(&log, "one", "Denied.", 1000);
        fail(&log, "one", "Denied.", 4599);
        assert_eq!(lines(&log).len(), 2);
        fail(&log, "one", "Denied.", 4600);
        fail(&log, "one", "Denied.", 4601);
        assert_eq!(
            lines(&log).last().map(String::as_str),
            Some("Cannot write print history for one: Denied. Printer actions are unaffected. Still failing after 1 h 16 min.")
        );
        assert_eq!(lines(&log).len(), 3);
        for _ in 0..2 {
            log.recovered(Problem::Write, "one", "one", Duration::from_secs(7200));
        }
        assert_eq!(lines(&log).len(), 4);
        assert_eq!(
            lines(&log).last().map(String::as_str),
            Some("Print history is written again for one, after 2 h 0 min.")
        );
        fail(&log, "one", "Denied.", 7201);
        assert_eq!(lines(&log).len(), 5);
    }

    #[test]
    fn printers_and_kinds_of_failure_do_not_share_state() {
        let log = LogLimit::default();
        fail(&log, "one", "Full.", 0);
        fail(&log, "two", "Full.", 0);
        log.failed(Problem::Read, "one", "one", "Full.", Duration::ZERO);
        assert_eq!(lines(&log).len(), 3);
        log.recovered(Problem::Write, "one", "one", Duration::from_secs(5));
        fail(&log, "two", "Full.", 6);
        assert_eq!(lines(&log).len(), 4);
    }

    #[test]
    fn a_full_map_writes_new_failures_every_time() {
        let log = LogLimit::default();
        for key in 0..LIMIT {
            fail(&log, &key.to_string(), "Full.", 0);
        }
        fail(&log, "extra", "Full.", 1);
        fail(&log, "extra", "Full.", 2);
        fail(&log, "0", "Full.", 3);
        assert_eq!(lines(&log).len(), LIMIT + 2);
    }
}
