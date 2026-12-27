use super::*;
fn cell(value: &str) -> String {
    let safe = crate::history_export::safe_cell(value);
    if safe.contains([',', '"', '\r', '\n']) {
        format!("\"{}\"", safe.replace('"', "\"\""))
    } else {
        safe.into_owned()
    }
}
impl Report {
    pub fn csv(&self) -> String {
        let mut out = String::from("group,count,done,failed,stopped,cancelled,unknown,success_rate,hours,estimated_weight_g,weight_samples,average_seconds,longest_seconds,time_comparisons,real_minus_estimated_seconds,retained_since\r\n");
        for g in self.groups.iter().chain(std::iter::once(&Group {
            key: "TOTAL".into(),
            totals: self.totals.clone(),
        })) {
            let t = &g.totals;
            let fields = [
                cell(&g.key),
                t.count.to_string(),
                t.done.to_string(),
                t.failed.to_string(),
                t.stopped.to_string(),
                t.cancelled.to_string(),
                t.unknown.to_string(),
                t.success_rate.map(|v| v.to_string()).unwrap_or_default(),
                t.hours.to_string(),
                t.estimated_weight_g
                    .map(|v| v.to_string())
                    .unwrap_or_default(),
                t.weight_samples.to_string(),
                t.average_seconds.map(|v| v.to_string()).unwrap_or_default(),
                t.longest_seconds.map(|v| v.to_string()).unwrap_or_default(),
                t.time_comparisons.to_string(),
                t.real_minus_estimated_seconds.to_string(),
                cell(self.retained_since.as_deref().unwrap_or_default()),
            ];
            out.push_str(&fields.join(","));
            out.push_str("\r\n");
        }
        out
    }
    pub fn text(&self, weekly: bool) -> String {
        let mut out = if weekly {
            format!(
                "Weekly print summary (UTC)\n{} to {} (end excluded)\n",
                self.since.as_deref().unwrap_or("beginning"),
                self.until.as_deref().unwrap_or("now")
            )
        } else {
            String::from("Print statistics\n")
        };
        for g in self.groups.iter().chain(std::iter::once(&Group {
            key: "TOTAL".into(),
            totals: self.totals.clone(),
        })) {
            let t = &g.totals;
            out.push_str(&format!("{}: {} prints, {} done, {} failed, {} stopped, {} cancelled, {} unknown; success {}; {:.2} hours; average {}; longest {}; estimated weight {} ({} samples); real minus estimated {:.0}s ({} comparisons).\n",g.key,t.count,t.done,t.failed,t.stopped,t.cancelled,t.unknown,t.success_rate.map_or_else(|| "unknown".into(),|r|format!("{:.1}%",r*100.0)),t.hours,t.average_seconds.map_or_else(||"unknown".into(),crate::history::hms),t.longest_seconds.map_or_else(||"unknown".into(),|s|crate::history::hms(s as f64)),t.estimated_weight_g.map_or_else(||"unknown".into(),|g|format!("{g:.1}g")),t.weight_samples,t.real_minus_estimated_seconds,t.time_comparisons));
        }
        for w in &self.busy_weeks {
            out.push_str(&format!(
                "{} week {}: busy {} of {} seconds ({:.1}%).\n",
                w.printer,
                w.week,
                w.busy_seconds,
                w.observed_seconds,
                w.share * 100.0
            ));
        }
        for r in &self.findings.reasons {
            out.push_str(&format!(
                "{}: {} — {} prints.\n",
                r.outcome, r.reason, r.count
            ));
        }
        for f in &self.findings.files {
            out.push_str(&format!(
                "File {} has different observed outcomes:\n",
                f.file
            ));
            for p in &f.printers {
                out.push_str(&format!(
                    "  {}: {} done, {} failed of {}.\n",
                    p.key, p.totals.done, p.totals.failed, p.totals.count
                ));
            }
        }
        for d in &self.findings.drops {
            out.push_str(&format!("{} success dropped: {} done of {} in the last 14 days; {} done of {} in the preceding 14 days.\n",d.printer,d.recent.done,d.recent.count,d.previous.done,d.previous.count));
        }
        for f in &self.estimates {
            out.push_str(&format!("{} / {}: usually {:.3} times the slicer's time (median of {} successful prints, capped 0.25–4).\n",f.printer,f.slicer,f.factor,f.samples));
        }
        for note in &self.notes {
            out.push_str(note);
            out.push('\n');
        }
        out
    }
}
