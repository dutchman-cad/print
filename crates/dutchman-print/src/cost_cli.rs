//! Local quotes and historical cost totals. This module creates no printer clients.
use crate::cost::{Cost, Settings};
use crate::history::{Filter, Record};
use clap::{Args, Subcommand, ValueEnum};
use serde::Serialize;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

#[derive(Args)]
pub struct Flags {
    #[command(subcommand)]
    action: Option<Action>,
    #[arg(long)]
    since: Option<String>,
    #[arg(long)]
    until: Option<String>,
    #[arg(long, value_enum, default_value = "printer")]
    by: Group,
    #[arg(long)]
    with_current_prices: bool,
    #[arg(long)]
    json: bool,
}
#[derive(Subcommand)]
enum Action {
    /// Quote a local slicer estimate. Nothing is sent to a printer.
    Quote {
        file: PathBuf,
        #[arg(long)]
        printer: String,
        #[arg(long, value_parser = clap::value_parser!(u64).range(1..=1_000_000))]
        copies: u64,
        /// Add this percentage to the calculated cost, up to 1000 percent.
        #[arg(long, default_value = "0", value_parser = percent)]
        margin: u64,
        #[arg(long)]
        json: bool,
    },
}
fn percent(value: &str) -> Result<u64, String> {
    let (whole, fraction) = value.split_once('.').unwrap_or((value, ""));
    if whole.is_empty()
        || !whole.bytes().all(|b| b.is_ascii_digit())
        || fraction.len() > 6
        || !fraction.bytes().all(|b| b.is_ascii_digit())
    {
        return Err("Use a margin from zero to 1000 with at most six decimal places.".into());
    }
    let whole = whole
        .parse::<u64>()
        .ok()
        .and_then(|v| v.checked_mul(1_000_000));
    let fraction = format!("{fraction:0<6}").parse::<u64>().ok();
    whole
        .zip(fraction)
        .and_then(|(w, f)| w.checked_add(f))
        .filter(|v| *v <= 1_000_000_000)
        .ok_or_else(|| "Use a margin from zero to 1000 percent.".into())
}
#[derive(Serialize)]
pub struct Quote {
    pub printer: String,
    pub copies: u64,
    pub margin_percent_millionths: u64,
    pub unit_cost: Cost,
    pub cost: Cost,
    pub margin_amount: u64,
    pub total: u64,
}
pub fn quote(unit_cost: Cost, printer: String, copies: u64, margin: u64) -> Result<Quote, String> {
    if copies == 0 || copies > 1_000_000 || margin > 1_000_000_000 {
        return Err("Use 1 to 1000000 copies and a margin from zero to 1000 percent.".into());
    }
    let mut cost = unit_cost.clone();
    cost.scale(copies, 1)?;
    let margin_amount = u64::try_from(
        u128::from(cost.total)
            .checked_mul(u128::from(margin))
            .ok_or("Quote exceeds the supported range. Reduce copies or margin.")?
            / 100_000_000,
    )
    .map_err(|_| "Quote exceeds the supported range. Reduce copies or margin.")?;
    let total = cost
        .total
        .checked_add(margin_amount)
        .ok_or("Quote exceeds the supported range. Reduce copies or margin.")?;
    Ok(Quote {
        printer,
        copies,
        margin_percent_millionths: margin,
        unit_cost,
        cost,
        margin_amount,
        total,
    })
}
#[derive(Clone, Copy, ValueEnum)]
pub enum Group {
    Printer,
    Month,
    Material,
}
#[derive(Default, Serialize)]
pub struct Row {
    pub group: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    pub jobs: u64,
    pub total: u64,
    pub estimated_jobs: u64,
    pub current_price_jobs: u64,
    pub incomplete_jobs: u64,
}
#[derive(Default, Serialize)]
pub struct Report {
    pub groups: Vec<Row>,
    pub unpriced_jobs: Vec<String>,
    pub current_price_jobs: Vec<String>,
    pub notes: Vec<String>,
}
pub fn summarize(
    records: &[Record],
    config: &crate::config::Config,
    group: Group,
    current: bool,
) -> Result<Report, String> {
    let mut report = Report::default();
    let mut rows = BTreeMap::<(String, Option<String>), Row>::new();
    for r in records.iter().filter(|r| r.outcome != "bed_clear") {
        let name = format!(
            "{} / {} / {}",
            r.printer,
            r.job_name
                .as_deref()
                .or(r.job_id.as_deref())
                .unwrap_or("unnamed print"),
            r.ended_at
        );
        let mut cost = r.cost.clone();
        let mut repriced = false;
        if cost.is_none() && current {
            if let (Some(settings), Some(e)) = (
                Settings::from_config(config, &r.printer),
                r.estimate.as_ref(),
            ) {
                let mut c = settings.estimate(e)?;
                if r.outcome != "done" {
                    // Older records never stored progress. Never substitute a guessed fraction.
                    c = Cost {
                        currency: c.currency,
                        estimated: true,
                        missing: vec!["last known progress".into()],
                        ..Cost::default()
                    };
                }
                c.notes
                    .push("Calculated with current prices, not prices at print completion.".into());
                cost = Some(c);
                repriced = true;
                report.current_price_jobs.push(name.clone());
            }
        }
        let Some(c) = cost else {
            report.unpriced_jobs.push(name);
            continue;
        };
        let amounts = match group {
            Group::Printer => vec![(r.printer.clone(), c.total)],
            Group::Month => {
                let month = crate::history::parse_time(&r.ended_at)
                    .map(|t| format!("{:04}-{:02}", t.year(), u8::from(t.month())))
                    .unwrap_or_else(|_| "unknown month".into());
                vec![(month, c.total)]
            }
            Group::Material => {
                let mut parts = BTreeMap::<String, u64>::new();
                let mut allocated = 0u64;
                if c.filament.is_some() {
                    for part in &c.materials {
                        if let Some(amount) = part.amount {
                            let key = part
                                .material
                                .as_deref()
                                .unwrap_or("unknown material")
                                .to_owned();
                            let entry = parts.entry(key).or_default();
                            *entry = entry.checked_add(amount).ok_or(
                                "Cost total exceeds the supported range. Narrow the date range.",
                            )?;
                            allocated = allocated.checked_add(amount).ok_or(
                                "Cost total exceeds the supported range. Narrow the date range.",
                            )?;
                        }
                    }
                }
                let remaining = c
                    .total
                    .checked_sub(allocated)
                    .ok_or("Saved cost parts are invalid. Check the private cost files.")?;
                if remaining > 0 || parts.is_empty() {
                    parts.insert("unallocated".into(), remaining);
                }
                parts.into_iter().collect()
            }
        };
        for (key, amount) in amounts {
            let row = rows
                .entry((key.clone(), c.currency.clone()))
                .or_insert_with(|| Row {
                    group: key,
                    currency: c.currency.clone(),
                    ..Row::default()
                });
            row.total = row
                .total
                .checked_add(amount)
                .ok_or("Cost total exceeds the supported range. Narrow the date range.")?;
            row.jobs += 1;
            row.estimated_jobs += u64::from(c.estimated);
            row.current_price_jobs += u64::from(repriced);
            row.incomplete_jobs += u64::from(!c.missing.is_empty());
        }
    }
    report.groups = rows.into_values().collect();
    if current {
        report.notes.push("Jobs without saved costs use current prices where measurements are available; failed or stopped jobs without progress remain incomplete.".into());
    }
    if matches!(group, Group::Material) {
        report.notes.push("Material rows include filament cost only. Power, machine hours, failed-print surcharge and unknown splits are unallocated. A job may appear in several rows.".into());
    }
    Ok(report)
}
fn output(value: &impl Serialize) -> Result<(), String> {
    let text = serde_json::to_string(value).map_err(|_| "Cannot format cost output. Try again.")?;
    println!("{}", crate::terminal_json(&text));
    Ok(())
}
pub async fn run(flags: Flags, config: &crate::config::Config, root: &Path) -> Result<(), String> {
    if let Some(Action::Quote {
        file,
        printer,
        copies,
        margin,
        json,
    }) = flags.action
    {
        let settings = Settings::from_config(config, &printer)
            .ok_or("Choose a configured printer and set [cost] prices before quoting.")?;
        let p = config
            .printers
            .iter()
            .find(|p| p.id == printer)
            .ok_or("Choose a configured printer.")?;
        let slicer = crate::slicer::Slicer::new(config.slicer_for(p)?.clone())?;
        let model = crate::upload::ModelKind::from_name(&file)
            .filter(|m| {
                matches!(
                    m,
                    crate::upload::ModelKind::ThreeMf | crate::upload::ModelKind::Stl
                )
            })
            .ok_or("Choose a .3mf or .stl file for a local slicer quote.")?;
        dutchman_serve::prepare_data_dir(root)
            .map_err(|_| "Cannot create private quote storage. Check the data folder.")?;
        let dir = crate::job_dir(root, &crate::new_job_id()?)?;
        tokio::fs::create_dir(&dir)
            .await
            .map_err(|_| "Cannot create a private quote folder. Check the data folder.")?;
        let result = async {
            let bytes = crate::safety::file_bytes(&file)
                .await
                .map_err(|e| e.to_string())?;
            let input = dir.join(model.file_name());
            crate::safety::write_state(&input, &bytes)
                .await
                .map_err(|_| "Cannot save the quote input. Check the data folder.")?;
            let prepared = slicer
                .prepare(
                    &input,
                    p,
                    &crate::backend::Options::default(),
                    crate::slicer::OutputKind::Gcode,
                )
                .await?;
            let q = quote(
                settings.estimate(&prepared.estimate)?,
                printer,
                copies,
                margin,
            )?;
            if json || flags.json {
                output(&q)?;
            } else {
                println!("{}", crate::terminal_text(&q.cost.text()));
                println!(
                    "Quote for {} copies, including margin: {} {}.{:06}",
                    copies,
                    q.cost.currency.as_deref().unwrap_or("currency unknown"),
                    q.total / 1_000_000,
                    q.total % 1_000_000
                );
                println!("Local quote only. Nothing was sent to a printer.");
            }
            Ok(())
        }
        .await;
        // The folder is created for this quote alone; uploaded source files remain untouched.
        let _ = tokio::fs::remove_dir_all(&dir).await;
        return result;
    }
    dutchman_serve::prepare_data_dir(root)
        .map_err(|_| "Cannot use private cost storage. Check the data folder.")?;
    let since = flags
        .since
        .as_deref()
        .map(crate::history::parse_time)
        .transpose()?;
    let until = flags
        .until
        .as_deref()
        .map(crate::history::parse_time)
        .transpose()?;
    if since.zip(until).is_some_and(|(s, u)| s > u) {
        return Err("Cost since must be at or before until. Correct the date range.".into());
    }
    let mut records = crate::history::query(
        root,
        &Filter {
            since: flags.since,
            limit: Some(10_000),
            ..Filter::default()
        },
    )
    .await
    .map_err(|e| e.to_string())?;
    let cut_off = records.len() >= 10_000;
    // The history answers within a second; a sum of money waits until every file was read.
    if !crate::cost_history::attach(root, &mut records, std::time::Duration::from_secs(60)).await {
        return Err(
            "Reading the saved costs took too long. Narrow the date range with --since.".into(),
        );
    }
    records.retain(|r| {
        until.is_none_or(|u| crate::history::parse_time(&r.ended_at).is_ok_and(|t| t <= u))
    });
    let mut report = summarize(&records, config, flags.by, flags.with_current_prices)?;
    if cut_off {
        report.notes.push("Only the newest 10000 history entries are counted. Narrow the date range with --since.".into());
    }
    if flags.json {
        output(&report)?;
    } else {
        for row in &report.groups {
            println!(
                "{}",
                crate::terminal_line(&format!(
                    "{}: {} {}.{:06}; {} jobs, {} estimates, {} incomplete, {} with current prices",
                    row.group,
                    row.currency.as_deref().unwrap_or("currency unknown"),
                    row.total / 1_000_000,
                    row.total % 1_000_000,
                    row.jobs,
                    row.estimated_jobs,
                    row.incomplete_jobs,
                    row.current_price_jobs
                ))
            );
        }
        println!("{} jobs without saved costs", report.unpriced_jobs.len());
        for name in &report.unpriced_jobs {
            println!("{}", crate::terminal_line(name));
        }
        for name in &report.current_price_jobs {
            println!("Current prices: {}", crate::terminal_line(name));
        }
        for note in &report.notes {
            println!("{}", crate::terminal_line(note));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cost_quote_rounding_margin_and_limits() {
        let q = quote(
            Cost {
                filament: Some(1_234_567),
                total: 1_234_567,
                ..Cost::default()
            },
            "p".into(),
            3,
            percent("12.5").unwrap(),
        )
        .unwrap();
        assert_eq!(q.cost.total, 3_703_701);
        assert_eq!(q.margin_amount, 462_962);
        assert_eq!(q.total, 4_166_663);
        assert!(percent("-1").is_err());
        assert!(percent("1000.000001").is_err());
        assert!(percent("1.0000001").is_err());
        assert!(quote(Cost::default(), "p".into(), 0, 0).is_err());
        assert!(quote(
            Cost {
                filament: Some(u64::MAX),
                total: u64::MAX,
                ..Cost::default()
            },
            "p".into(),
            2,
            0
        )
        .is_err());
    }
    #[test]
    fn cost_reporting_does_not_reprice_old_jobs_without_opt_in() {
        let config = crate::config::Config::from_text("[backend]\nkind='simulated'\n[cost]\ncurrency='USD'\nfilament_per_kg=40\n[[printers]]\nid='p'\nname='P'\nmodel='P'", None).unwrap();
        let record: Record = serde_json::from_value(serde_json::json!({
            "printer":"p","printer_kind":"simulated","job_id":"old", "job_name":"Old print", "outcome":"done","ended_at":"2026-12-20T00:00:00Z", "estimate":{"filament_g":100.0}
        })).unwrap();
        let report = summarize(
            std::slice::from_ref(&record),
            &config,
            Group::Printer,
            false,
        )
        .unwrap();
        assert!(report.groups.is_empty());
        assert_eq!(report.unpriced_jobs.len(), 1);
        assert!(report.unpriced_jobs[0].contains("Old print"));
        let report = summarize(std::slice::from_ref(&record), &config, Group::Month, true).unwrap();
        assert_eq!(report.groups[0].total, 4_000_000);
        assert_eq!(report.groups[0].group, "2026-12");
        assert_eq!(report.current_price_jobs.len(), 1);
        let mut stored = record;
        stored.cost = Some(Cost {
            currency: Some("USD".into()),
            total: 2_000_000,
            filament: Some(2_000_000),
            ..Cost::default()
        });
        let report = summarize(&[stored], &config, Group::Printer, true).unwrap();
        assert_eq!(report.groups[0].total, 2_000_000);
        assert!(report.current_price_jobs.is_empty());
    }
}
