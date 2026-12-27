use super::{output, queue_cli, CliError};
use dutchman_print::{results::cli, terminal_text};
pub(super) async fn run(flags: cli::Flags) -> Result<(), CliError> {
    let (method, path, body) = flags.request()?;
    let value = queue_cli::result_request(flags.server, flags.user, method, &path, body).await?;
    if flags.json {
        output(&value)?;
    } else {
        queue_cli::show(&format!(
            "{}\n",
            terminal_text(&cli::text(&flags.target, value)?)
        ))?;
    }
    Ok(())
}
