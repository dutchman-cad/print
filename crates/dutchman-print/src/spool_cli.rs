//! Local spool commands do not construct printer clients or acquire the service lock.
use super::{output, CliError};
use clap::{Args, Subcommand};
use dutchman_print::spools::{self, Change};
use std::path::Path;

#[derive(Args)]
pub(super) struct Flags {
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    /// List spool IDs, remaining grams, loaded slots and accounting warnings.
    List,
    /// Record a spool. Names need not be unique.
    Add {
        #[arg(long)]
        name: String,
        #[arg(long)]
        material: String,
        #[arg(long)]
        color: Option<String>,
        #[arg(long, value_parser = spools::grams)]
        left: u64,
    },
    /// Replace the remaining weight with a measured weight in grams.
    Set {
        id: String,
        #[arg(long, value_parser = spools::grams)]
        left: u64,
    },
    /// Record where this spool is loaded; sends nothing to the printer.
    Load {
        id: String,
        #[arg(long)]
        printer: String,
        #[arg(long, default_value_t = 0)]
        slot: u8,
    },
    /// Clear one printer's loaded slot; sends nothing to the printer.
    Unload {
        #[arg(long)]
        printer: String,
        #[arg(long, default_value_t = 0)]
        slot: u8,
    },
    /// Remove a spool record; stops no print.
    Remove { id: String },
}
pub(super) async fn run(flags: Flags, data: &Path) -> Result<(), CliError> {
    dutchman_serve::prepare_data_dir(data).map_err(|_| super::data_dir_refusal(data))?;
    let change = match flags.command {
        Command::List => Change::List,
        Command::Add {
            name,
            material,
            color,
            left,
        } => Change::Add {
            name,
            material,
            color,
            left,
        },
        Command::Set { id, left } => Change::Set { id, left },
        Command::Load { id, printer, slot } => Change::Load { id, printer, slot },
        Command::Unload { printer, slot } => Change::Unload { printer, slot },
        Command::Remove { id } => Change::Remove { id },
    };
    let report = spools::change(data, change).await?;
    if flags.json {
        output(&report)?;
    } else {
        for spool in &report.spools {
            let loaded = spool.loaded.as_ref().map_or(String::new(), |l| {
                format!("; {} slot {}", l.printer, l.slot)
            });
            let estimated = if spool.estimated {
                "; estimated after a partial print"
            } else {
                ""
            };
            println!(
                "{}",
                dutchman_print::terminal_line(&format!(
                    "{}: {} ({}) {} g left{}{}",
                    spool.id,
                    spool.name,
                    spool.material,
                    spools::weight(spool.left_tenths),
                    loaded,
                    estimated
                ))
            );
            for job in &spool.unaccounted_jobs {
                println!("  Weight not deducted for job {job}: outcome, progress or weight unknown. Check the spool and use spool set.");
            }
        }
        for warning in &report.warnings {
            println!("{}", dutchman_print::terminal_line(warning));
        }
    }
    Ok(())
}
