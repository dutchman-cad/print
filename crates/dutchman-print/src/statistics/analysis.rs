use super::*;

#[derive(Clone, Debug, Default, Serialize)]
pub struct Findings {
    pub reasons: Vec<Reason>,
    pub files: Vec<FileComparison>,
    pub drops: Vec<Drop>,
}
#[derive(Clone, Debug, Serialize)]
pub struct Reason {
    pub outcome: String,
    pub reason: String,
    pub count: u64,
}
#[derive(Clone, Debug, Serialize)]
pub struct FileComparison {
    pub file: String,
    pub printers: Vec<Group>,
}
#[derive(Clone, Debug, Serialize)]
pub struct Drop {
    pub printer: String,
    pub recent: Totals,
    pub previous: Totals,
}
#[derive(Clone, Debug, Serialize)]
pub struct Factor {
    pub printer: String,
    pub slicer: String,
    pub samples: usize,
    pub factor: f64,
}
impl Factor {
    /// Keep the slicer's own estimate alongside this suggestion; never use it for controls.
    pub fn usually_seconds(&self, slicer_seconds: u64) -> Option<u64> {
        let seconds = slicer_seconds as f64 * self.factor;
        (seconds.is_finite() && (0.0..=MAX_SECONDS as f64).contains(&seconds))
            .then_some(seconds.round() as u64)
    }
}
pub(super) fn analyze(records: &[&Record], now: OffsetDateTime) -> (Findings, Vec<Factor>) {
    let previous_start = now.checked_sub(Duration::days(28)).unwrap_or(now);
    let recent_start = now.checked_sub(Duration::days(14)).unwrap_or(now);
    let mut reasons = BTreeMap::<(String, String), u64>::new();
    let mut files = BTreeMap::<String, BTreeMap<String, Totals>>::new();
    let mut windows = BTreeMap::<String, (Totals, Totals)>::new();
    let mut ratios = BTreeMap::<(String, String), Vec<f64>>::new();
    for r in records {
        if matches!(r.outcome.as_str(), "failed" | "stopped") {
            let key = (
                r.outcome.clone(),
                r.statistics
                    .reason
                    .as_deref()
                    .map(label)
                    .unwrap_or_else(|| UNKNOWN.into()),
            );
            if reasons.len() < MAX_GROUPS || reasons.contains_key(&key) {
                *reasons.entry(key).or_default() += 1;
            }
        }
        if let Some(file) = r.source.as_deref().or(r.file_name.as_deref()) {
            let key = label(file);
            if files.len() < MAX_GROUPS || files.contains_key(&key) {
                entry(files.entry(key).or_default(), label(&r.printer)).add(r);
            }
        }
        if let Ok(end) = parse_time(&r.ended_at) {
            if end <= now
                && end > previous_start
                && (windows.len() < MAX_GROUPS || windows.contains_key(&r.printer))
            {
                let (recent, previous) = windows.entry(label(&r.printer)).or_default();
                if end > recent_start {
                    recent.add(r);
                } else {
                    previous.add(r);
                }
            }
        }
        if r.outcome != "done" {
            continue;
        }
        let (Some(actual), Some(estimated), Some(slicer)) = (
            r.duration_seconds,
            r.estimate.as_ref().and_then(|e| e.seconds),
            r.statistics.slicer.as_deref(),
        ) else {
            continue;
        };
        if actual == 0 || estimated == 0 || actual > MAX_SECONDS || estimated > MAX_SECONDS {
            continue;
        }
        let key = (label(&r.printer), label(slicer));
        if ratios.len() < MAX_GROUPS || ratios.contains_key(&key) {
            ratios
                .entry(key)
                .or_default()
                .push(actual as f64 / estimated as f64);
        }
    }
    let mut reasons: Vec<_> = reasons
        .into_iter()
        .map(|((outcome, reason), count)| Reason {
            outcome,
            reason,
            count,
        })
        .collect();
    reasons.sort_by(|a, b| {
        b.count
            .cmp(&a.count)
            .then_with(|| a.outcome.cmp(&b.outcome))
            .then_with(|| a.reason.cmp(&b.reason))
    });
    let files = files
        .into_iter()
        .filter(|(_, ps)| {
            ps.len() > 1 && ps.values().any(|t| t.failed > 0) && ps.values().any(|t| t.done > 0)
        })
        .filter(|(_, ps)| {
            ps.iter()
                .any(|(p, t)| t.failed > 0 && ps.iter().any(|(q, u)| p != q && u.done > 0))
        })
        .map(|(file, ps)| FileComparison {
            file,
            printers: ps
                .into_iter()
                .map(|(key, totals)| Group { key, totals })
                .collect(),
        })
        .collect();
    let drops = windows
        .into_iter()
        .filter(|(_, (r, p))| {
            r.success_rate
                .zip(p.success_rate)
                .is_some_and(|(r, p)| r < p)
        })
        .map(|(printer, (recent, previous))| Drop {
            printer,
            recent,
            previous,
        })
        .collect();
    let estimates = ratios
        .into_iter()
        .filter(|(_, v)| v.len() >= 10)
        .map(|((printer, slicer), mut v)| {
            v.sort_by(f64::total_cmp);
            let mid = v.len() / 2;
            let upper = v.get(mid).copied().unwrap_or(1.0);
            let median = if v.len().is_multiple_of(2) {
                (v.get(mid.saturating_sub(1)).copied().unwrap_or(upper) + upper) / 2.0
            } else {
                upper
            };
            Factor {
                printer,
                slicer,
                samples: v.len(),
                factor: median.clamp(0.25, 4.0),
            }
        })
        .collect();
    (
        Findings {
            reasons,
            files,
            drops,
        },
        estimates,
    )
}
