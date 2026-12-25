use super::*;
use std::io::Write as _;
use std::path::Path;
use time::format_description::well_known::Rfc3339;
#[derive(clap::Args)]
pub struct Flags {
    #[arg(long)]
    pub since: Option<String>,
    #[arg(long)]
    pub until: Option<String>,
    #[arg(long, value_enum, default_value = "printer")]
    pub by: By,
    #[arg(long, conflicts_with = "csv")]
    pub json: bool,
    #[arg(long)]
    pub csv: bool,
    /// The last complete Monday-to-Monday UTC week.
    #[arg(long, conflicts_with_all=["since","until"])]
    pub week: bool,
}
impl Flags {
    pub fn filter(&self, now: OffsetDateTime) -> Result<Filter, Error> {
        let mut filter = Filter {
            since: self.since.clone(),
            until: self.until.clone(),
            by: self.by,
        };
        if self.week {
            let now = now.to_offset(UtcOffset::UTC);
            let end = now
                .date()
                .midnight()
                .assume_utc()
                .checked_sub(Duration::days(i64::from(
                    now.weekday().number_days_from_monday(),
                )))
                .ok_or_else(error)?;
            filter.since = Some(
                end.checked_sub(Duration::days(7))
                    .ok_or_else(error)?
                    .format(&Rfc3339)
                    .map_err(|_| error())?,
            );
            filter.until = Some(end.format(&Rfc3339).map_err(|_| error())?);
        }
        filter.bounds()?;
        Ok(filter)
    }
}
/// Standalone, local-only entry point; does not construct any printer backend.
pub async fn run(root: &Path, flags: &Flags) -> Result<(), Error> {
    let now = OffsetDateTime::now_utc();
    let report = query(root, &flags.filter(now)?, now).await?;
    let text = if flags.json {
        format!(
            "{}\n",
            crate::terminal_json(&serde_json::to_string(&report).map_err(|_| error())?)
        )
    } else if flags.csv {
        report.csv()
    } else {
        report.text(flags.week)
    };
    std::io::stdout()
        .lock()
        .write_all(text.as_bytes())
        .map_err(|_| {
            Error::Failed("Cannot write statistics output. Check the output destination.".into())
        })
}
