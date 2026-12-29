//! The icon entry point. Both programs use the same Open implementation.
#![cfg_attr(windows, windows_subsystem = "windows")]

use clap::Parser;
use dutchman_print::app;
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(name = "dutchman-print-app", version, about = "Open Dutchman Print")]
struct Args {
    #[arg(long, env = "DUTCHMAN_PRINT_CONFIG")]
    config: Option<PathBuf>,
    #[arg(long, env = "DUTCHMAN_PRINT_DATA")]
    data_dir: Option<PathBuf>,
    /// Quit the app that uses this data folder. Prints already running go on. Ends with 3 when
    /// an action is still going out and the app keeps running.
    #[arg(long, conflicts_with_all = ["service", "background"])]
    quit: bool,
    /// Open the page from a service process of its own, then end. Always so on macOS.
    #[arg(long, conflicts_with = "service")]
    background: bool,
    /// Run the service without showing its page.
    #[arg(long, hide = true)]
    service: bool,
    /// First of the ten local ports to look at.
    #[arg(long, hide = true, default_value_t = app::FIRST_PORT)]
    first_port: u16,
}

async fn run(args: Args) -> Result<ExitCode, String> {
    if args.quit {
        return Ok(match app::quit(args.data_dir, args.first_port).await? {
            app::Quit::Done => ExitCode::SUCCESS,
            app::Quit::Busy => ExitCode::from(3),
        });
    }
    let options = app::Options {
        config: args.config,
        data: args.data_dir,
        first_port: args.first_port,
        show: !args.service,
    };
    if args.background || (cfg!(target_os = "macos") && !args.service) {
        let program = std::env::current_exe()
            .map_err(|_| "Cannot find Dutchman Print. Install it again.".to_owned())?;
        app::launch(&program, options).await?;
    } else {
        app::open(options).await?;
    }
    Ok(ExitCode::SUCCESS)
}

fn main() -> ExitCode {
    let args = match Args::try_parse() {
        Ok(args) => args,
        Err(error) => {
            let _ = error.print();
            return ExitCode::from(u8::try_from(error.exit_code()).unwrap_or(2));
        }
    };
    // Match the command line's stack size, including on Windows where the main stack is 1 MB.
    const STACK: usize = 8 * 1024 * 1024;
    let started = std::thread::Builder::new()
        .name("app".into())
        .stack_size(STACK)
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .thread_stack_size(STACK)
                .enable_all()
                .build()
                .map_err(|_| {
                    "Cannot start Dutchman Print. Close other programs, then open it again."
                        .to_owned()
                })?;
            runtime.block_on(run(args))
        });
    match started.map(std::thread::JoinHandle::join) {
        Ok(Ok(Ok(code))) => code,
        Ok(Ok(Err(message))) => {
            dutchman_print::log_file::say(&message);
            ExitCode::FAILURE
        }
        _ => {
            dutchman_print::log_file::say(
                "Cannot start Dutchman Print. Close other programs, then open it again.",
            );
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn version_uses_the_icon_program_name() {
        let error = Args::try_parse_from(["dutchman-print-app", "--version"])
            .err()
            .unwrap();
        assert_eq!(error.kind(), clap::error::ErrorKind::DisplayVersion);
        assert_eq!(
            error.to_string(),
            format!("dutchman-print-app {}\n", env!("CARGO_PKG_VERSION"))
        );
    }
}
