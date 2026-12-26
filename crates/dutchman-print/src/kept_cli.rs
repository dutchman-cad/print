//! Local cache management: no backend or printer connections.
use super::{confirm, output, CliError};
use clap::{Args, Subcommand};
use std::path::PathBuf;

#[derive(Args)]
pub(super) struct Flags {
    #[arg(long)]
    json: bool,
    #[command(subcommand)]
    command: Option<Command>,
}
#[derive(Subcommand)]
enum Command {
    /// Remove retained models after confirmation. Existing jobs have their own inputs.
    Remove {
        #[arg(required_unless_present = "all", conflicts_with = "all")]
        hash: Option<String>,
        #[arg(long)]
        all: bool,
        #[arg(long)]
        yes: bool,
    },
}
pub(super) async fn run(
    flags: Flags,
    config: Option<PathBuf>,
    data: Option<PathBuf>,
) -> Result<(), CliError> {
    let config = config
        .map(Ok)
        .unwrap_or_else(dutchman_print::config::default_path)?;
    let config = dutchman_print::config::Config::load(&config)?;
    let data = data.unwrap_or_else(|| std::env::temp_dir().join("dutchman-print"));
    dutchman_serve::prepare_data_dir(&data)
        .map_err(|_| "Cannot use the private data folder. Check its permissions.")?;
    let store = dutchman_print::kept_files::Store::new(&data, config);
    if let Some(Command::Remove { hash, all: _, yes }) = flags.command {
        if confirm(
            "Remove the kept model copies? Existing jobs keep their own inputs.",
            yes,
        )? {
            store.remove(hash).await?;
        }
        return Ok(());
    }
    let files = store.list().await?;
    if flags.json {
        output(&files)?;
    } else {
        for file in files {
            println!(
                "{} {} bytes last use {}",
                file.hash, file.size, file.last_use
            );
        }
    }
    Ok(())
}
