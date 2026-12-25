use super::Config;
use std::path::Path;
#[derive(clap::Subcommand)]
pub enum Command {
    /// Show destination kinds and the last local delivery result, without secrets.
    List,
    /// Send a marked message after confirmation.
    Test {
        #[arg(long)]
        kind: Option<String>,
    },
}
pub async fn run(command: &Command, entries: &[Config], root: &Path) -> Result<(), String> {
    match command {
        Command::List => {
            for (n, entry) in entries.iter().enumerate() {
                let result = super::io::read(
                    &root.join(format!("{}.result", entry.state_file())),
                    64,
                    false,
                )
                .await
                .ok();
                let status = match result.as_deref() {
                    Some(b"sent") => "sent",
                    Some(b"failed") => "failed",
                    _ => "not tried",
                };
                println!(
                    "{}: {} ({status}); events {}; printer {}; quiet {}; limit {}/hour; preview {}",
                    n.saturating_add(1),
                    entry.kind,
                    entry.events.join(", "),
                    if entry.printer.is_some() {
                        "selected"
                    } else {
                        "all"
                    },
                    entry.quiet.as_deref().unwrap_or("off"),
                    entry.per_hour,
                    if entry.preview { "on" } else { "off" }
                );
            }
        }
        Command::Test { kind } => {
            use std::io::Write as _;
            print!("Send a test message outside this computer? Type yes: ");
            std::io::stdout().flush().map_err(|_| {
                "Cannot show confirmation. Use a working terminal and retry messages test."
            })?;
            let mut answer = String::new();
            use std::io::{BufRead as _, Read as _};
            std::io::stdin()
                .lock()
                .take(64)
                .read_line(&mut answer)
                .map_err(|_| {
                    "Cannot read confirmation. Use a working terminal and retry messages test."
                })?;
            test_confirmed(entries, kind.as_deref(), root, &answer).await?;
            println!("Test messages sent.");
        }
    }
    Ok(())
}

pub(super) async fn test_confirmed(
    entries: &[Config],
    kind: Option<&str>,
    root: &Path,
    answer: &str,
) -> Result<(), String> {
    if answer.trim() != "yes" {
        return Err("Test message not sent. Run messages test and type yes to send.".into());
    }
    let selected: Vec<_> = entries
        .iter()
        .filter(|e| kind.is_none_or(|k| k == e.kind))
        .collect();
    if selected.is_empty() {
        return Err("No matching message destination. Add [[messages]] to the config.".into());
    }
    let data = root.to_owned();
    super::io::run(move || {
        dutchman_serve::prepare_data_dir(&data)
            .map_err(|_| std::io::Error::other("Message data folder unavailable"))
    })
    .await
    .map_err(|_| {
        "Cannot save message results. Check the private data folder and retry messages test."
    })?;
    let mut failed = false;
    let mut save_failed = false;
    for entry in selected {
        let result = super::transport::send(
            entry,
            "TEST: Dutchman Print phone message. No print was started.",
        )
        .await;
        save_failed |= !super::record_result(entry, root, result.is_ok()).await;
        failed |= result.is_err();
    }
    if save_failed {
        return Err("Test messages were attempted, but results could not be saved. Check the private data folder before testing again.".into());
    }
    if failed {
        return Err(super::transport::FAILED.into());
    }
    Ok(())
}
