//! Care commands touch only private local metadata, even when the server is running.
use super::{output, CliError};
use clap::{Args, Subcommand};
use dutchman_print::{care, terminal_line};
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
    List {
        #[arg(long)]
        due: bool,
    },
    Add(care::Add),
    Done {
        id: String,
        #[arg(long)]
        note: Option<String>,
    },
    Remove {
        id: String,
    },
    Log {
        #[arg(long)]
        printer: String,
    },
    Suggest {
        #[arg(long)]
        printer: String,
    },
}
pub(super) async fn run(
    flags: Flags,
    root: &Path,
    config: &dutchman_print::config::Config,
) -> Result<(), CliError> {
    let printer = match &flags.command {
        Command::Add(a) => Some(&a.printer),
        Command::Log { printer } | Command::Suggest { printer } => Some(printer),
        _ => None,
    };
    if printer.is_some_and(|p| !config.printers.iter().any(|c| &c.id == p)) {
        return Err("Choose a configured printer ID.".into());
    }
    let value = match flags.command {
        Command::List { due } => {
            let list = care::list(root, due).await.map_err(|e| e.to_string())?;
            if flags.json {
                return output(&list).map_err(Into::into);
            }
            if let Some(warning) = list.warning {
                println!("{}", terminal_line(&warning));
            }
            for entry in list.tasks {
                println!(
                    "{} {} {}: {} — {}",
                    entry.task.id,
                    terminal_line(&entry.task.printer),
                    if entry.due { "Due" } else { "Not due" },
                    terminal_line(&entry.task.name),
                    entry.detail
                );
            }
            return Ok(());
        }
        Command::Add(a) => {
            serde_json::to_value(care::add(root, a).await.map_err(|e| e.to_string())?)
        }
        Command::Done { id, note } => serde_json::to_value(
            care::done(root, &id, note)
                .await
                .map_err(|e| e.to_string())?,
        ),
        Command::Remove { id } => {
            care::remove(root, &id).await.map_err(|e| e.to_string())?;
            Ok(serde_json::Value::Null)
        }
        Command::Log { printer } => {
            serde_json::to_value(care::log(root, &printer).await.map_err(|e| e.to_string())?)
        }
        Command::Suggest { printer } => {
            let value = care::suggest(&printer).map_err(|e| e.to_string())?;
            if !flags.json {
                if let Some(note) = value.get("note").and_then(|v| v.as_str()) {
                    println!("{note}");
                }
                if let Some(commands) = value.get("commands").and_then(|v| v.as_array()) {
                    for c in commands {
                        if let Some(c) = c.as_str() {
                            println!("{c}");
                        }
                    }
                }
                return Ok(());
            }
            Ok(value)
        }
    }
    .map_err(|_| "Cannot format the printer care report.")?;
    if flags.json {
        output(&value)?;
    } else {
        println!(
            "{}",
            dutchman_print::terminal_json(
                &serde_json::to_string_pretty(&value)
                    .map_err(|_| "Cannot format the printer care report.")?
            )
        );
    }
    Ok(())
}
