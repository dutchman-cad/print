//! Project commands are clients of the service; check and new need no service or config.
use crate::{output, queue_cli, CliError};
use clap::{Args, Subcommand};
use dutchman_print::projects::{self, segment};
use hyper::Method;
use serde_json::{json, Value};
use std::path::PathBuf;

#[derive(Args)]
pub(crate) struct Flags {
    #[arg(long, global = true, default_value = "http://127.0.0.1:8730")]
    server: String,
    #[arg(long, global = true, default_value = "dutchman")]
    user: String,
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    /// Read a TOML manifest and report every problem with its line number.
    Check { file: PathBuf },
    /// Save a project; the manifest and models must be readable by the server.
    Add { file: PathBuf },
    /// List saved projects, including errors in damaged records.
    List,
    /// Show part counts, file revisions, and tracked jobs.
    Show { id: String },
    /// Prepare and queue missing copies. Never starts a print.
    Queue {
        id: String,
        #[arg(long)]
        part: Option<usize>,
        #[arg(long)]
        count: Option<u32>,
        /// Approve this exact file hash after reviewing project show; requires --part.
        #[arg(long, requires = "part")]
        accept_hash: Option<String>,
    },
    /// Set the printed count by hand; future completions still count once.
    Mark {
        id: String,
        part: usize,
        #[arg(long)]
        printed: u32,
    },
    /// Hide a project. Its queued and running jobs are unaffected.
    Remove { id: String },
    /// Write project.toml from the models in a folder without overwriting a file.
    New { folder: PathBuf },
}
pub(crate) async fn run(flags: Flags) -> Result<(), CliError> {
    let value = match flags.command {
        Command::Check { file } => {
            let report = dutchman_print::projects::check(&file);
            if !report.valid {
                if flags.json {
                    output(&report)?;
                } else {
                    for issue in &report.issues {
                        emit(&format!(
                            "Line {}: {}",
                            issue.line,
                            dutchman_print::terminal_line(&issue.message)
                        ))?;
                    }
                }
                return Err(
                    "Project check found problems. Fix the listed lines and check again.".into(),
                );
            }
            serde_json::to_value(report).map_err(|_| "Cannot encode the project report.")?
        }
        Command::New { folder } => json!({"file": projects::new(&folder)?}),
        command => {
            let (method, path, body) = match command {
                Command::Add { file } => {
                    let file = if file.is_absolute() {
                        file
                    } else {
                        std::env::current_dir()
                            .map_err(|_| "Cannot resolve the project folder.")?
                            .join(file)
                    };
                    (
                        Method::POST,
                        "/api/v1/projects".into(),
                        json!({"file":file}),
                    )
                }
                Command::List => (Method::GET, "/api/v1/projects".into(), Value::Null),
                Command::Show { id } => (
                    Method::GET,
                    format!("/api/v1/projects/{}", segment(&id)),
                    Value::Null,
                ),
                Command::Remove { id } => (
                    Method::DELETE,
                    format!("/api/v1/projects/{}", segment(&id)),
                    Value::Null,
                ),
                Command::Queue {
                    id,
                    part,
                    count,
                    accept_hash,
                } => {
                    let mut accept_hashes = serde_json::Map::new();
                    if let (Some(part), Some(hash)) = (part, accept_hash) {
                        accept_hashes.insert(part.to_string(), json!(hash));
                    }
                    (
                        Method::POST,
                        format!("/api/v1/projects/{}/queue", segment(&id)),
                        json!({"part":part,"count":count,"accept_hashes":accept_hashes}),
                    )
                }
                Command::Mark { id, part, printed } => (
                    Method::POST,
                    format!("/api/v1/projects/{}/parts/{part}/mark", segment(&id)),
                    json!({"printed":printed}),
                ),
                _ => return Err("Choose a project command from project --help.".into()),
            };
            queue_cli::project_request(&flags.server, &flags.user, method, &path, body).await?
        }
    };
    if flags.json {
        output(&value)?;
    } else {
        // Pretty JSON keeps every part and revision visible, with terminal controls escaped.
        let text = serde_json::to_string_pretty(&value)
            .map_err(|_| "Cannot encode the project report.")?;
        for line in text.lines() {
            emit(&dutchman_print::terminal_line(line))?;
        }
    }
    Ok(())
}

fn emit(text: &str) -> Result<(), CliError> {
    use std::io::Write as _;
    match writeln!(std::io::stdout().lock(), "{text}") {
        Err(error) if error.kind() != std::io::ErrorKind::BrokenPipe => Err("Cannot write the project report. Check the output destination and read project show before queueing again.".into()),
        _ => Ok(()),
    }
}
