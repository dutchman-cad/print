//! Command line for the printer companion.

// Keep production code panic-free, including when compiled by integration tests.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unreachable
)]
#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing,
        clippy::unreachable
    )
)]

use std::io::IsTerminal as _;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use clap::{CommandFactory as _, Parser, Subcommand};
use dutchman_print::backend::{Backend, Options};
use dutchman_print::log_file::say;
use dutchman_print::simulated::{Clock, Simulated};
use dutchman_print::upload::ModelKind;
use dutchman_print::{config, terminal_json, terminal_line, terminal_text, ServerConfig};

#[derive(Parser)]
#[command(
    name = "dutchman-print",
    version,
    about = "Prepare and control print jobs for SolidCraft"
)]
struct Args {
    /// Private printer configuration.
    #[arg(long, env = "DUTCHMAN_PRINT_CONFIG", global = true)]
    config: Option<PathBuf>,
    /// Private job storage (default: dutchman-print in the temporary folder).
    #[arg(long, env = "DUTCHMAN_PRINT_DATA", global = true)]
    data_dir: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    /// Describe or compare sliced files without contacting a printer.
    Inspect(dutchman_print::inspect::Flags),
    /// Diagnose config, computer, slicers, printers and the local service without machine actions.
    Doctor(dutchman_print::doctor::Flags),
    #[command(flatten)]
    Terminal(dutchman_print::watch::Commands),
    /// Manage advisory printer care without contacting a printer.
    Care(care_cli::Flags),
    /// Check outbound MQTT publishing.
    Mqtt(dutchman_print::mqtt_status::Args),
    /// Configure and test messages on your phone.
    Messages {
        #[command(subcommand)]
        command: dutchman_print::messages::cli::Command,
    },
    /// Keep local records of filament left on spools; contacts no printer.
    Spool(spool_cli::Flags),
    /// Quote local work or sum saved finished-print costs.
    Cost(dutchman_print::cost_cli::Flags),

    /// Prepare several model files on one plate without starting it.
    Prepare(dutchman_print::plates::cli::Prepare),
    /// Preview a plate without a slicer or printer connection.
    Plate(dutchman_print::plates::cli::Flags),
    /// Create, check, or restore a private data-folder backup.
    Backup(dutchman_print::backup::Flags),
    /// Manage named service passwords and roles offline.
    Access(dutchman_print::access::cli::Flags),
    /// Run read-only status checks and optional local preparation.
    Check {
        printer: String,
        #[arg(long)]
        prepare: Option<PathBuf>,
        /// The plate to prepare from an already sliced 3MF, for Bambu printers.
        #[arg(long, requires = "prepare", value_parser = clap::value_parser!(u32).range(1..))]
        plate: Option<u32>,
        #[arg(long)]
        out: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Show local print statistics without contacting printers.
    Stats(dutchman_print::statistics::Flags),
    /// Judge a finished print, or list, show and summarize judgments.
    Result(dutchman_print::results::cli::Flags),
    /// List persistent finished-job and bed-clear history.
    History {
        #[command(flatten)]
        filter: dutchman_print::history::Filter,
        #[arg(long)]
        json: bool,
        /// Show counts, success rate and print time per printer instead of records.
        #[arg(long, conflicts_with = "csv")]
        summary: bool,
        /// Write the records as CSV with a header row.
        #[arg(long, conflicts_with = "json")]
        csv: bool,
    },
    /// Write a config for one printer, or add one with --add. Contacts nothing, except to
    /// look for printers on the network or read a Bambu printer's certificate when you ask for it.
    Init(Box<dutchman_print::init::Flags>),
    /// List printers that announce themselves on the local network.
    ///
    /// Sends the standard multicast DNS question (RFC 6762) for OctoPrint and Moonraker printers
    /// and for devices with a web page to the local network, repeats it while listening, and
    /// reads the answers. Without --identify it never connects to, signs in to, or commands a
    /// device. With --identify it also sends plain GET requests, without a key, to devices with
    /// a web page; it still never signs in to or commands one.
    Find(dutchman_print::find::Flags),
    /// Check the config without contacting a printer or starting a program.
    ConfigCheck {
        /// Also look for each slicer's program, presets, and Cura files.
        #[arg(long)]
        slicer: bool,
        #[arg(long)]
        json: bool,
    },
    /// Prepare a new job from retained history on the running service. Never starts it.
    Again(queue_cli::AgainFlags),
    /// List or remove private retained model files.
    KeptFiles(kept_cli::Flags),
    /// Manage the running server's print farm queue.
    Queue(queue_cli::Flags),
    /// Track the parts of a project over several print jobs.
    Project(project_cli::Flags),
    /// List the running server's jobs that are prepared and waiting.
    Jobs(queue_cli::JobsFlags),
    /// Show the running service's watched folders without changing them.
    Folders(queue_cli::FoldersFlags),
    /// List the preset names installed for each configured slicer. Runs no slicer.
    Profiles {
        /// List only this slicer from [slicers.<name>]; [slicer] is named `slicer`.
        #[arg(long, value_name = "NAME")]
        slicer: Option<String>,
        /// List only one kind of preset.
        #[arg(long, value_enum)]
        kind: Option<dutchman_print::slicer::profiles::Kind>,
        #[arg(long)]
        json: bool,
    },
    /// List printers.
    Printers {
        /// Also show the filament slots the printers report.
        #[arg(long)]
        slots: bool,
        #[arg(long)]
        json: bool,
    },
    /// Read a Bambu TLS certificate without MQTT login or changing config.
    Fingerprint {
        printer: String,
        #[arg(long)]
        json: bool,
    },
    /// Prepare a 3MF, an STL, or an already sliced file and ask before starting it.
    Print {
        file: PathBuf,
        #[arg(long)]
        printer: String,
        #[arg(long)]
        printer_profile: Option<String>,
        #[arg(long)]
        print_profile: Option<String>,
        #[arg(long)]
        filament_profile: Option<String>,
        /// Explicit Bambu filament-to-slot pairs, for example 1=3,2=0.
        #[arg(long)]
        slot_map: Option<String>,
        /// The plate to print from an already sliced 3MF with several, for Bambu printers.
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
        plate: Option<u32>,
        /// Acknowledge the checked, clear bed in this run.
        #[arg(long)]
        bed_clear: bool,
        #[arg(long)]
        yes: bool,
        #[arg(long)]
        json: bool,
    },
    /// Save one camera picture; never acknowledges bed clearance.
    Camera {
        printer: String,
        #[arg(long)]
        output: PathBuf,
        #[arg(long)]
        force: bool,
    },
    /// Show a tracked CLI job.
    Status {
        #[arg(required_unless_present = "server")]
        job: Option<String>,
        /// Read the running service instead of a local job.
        #[arg(long, conflicts_with = "job")]
        server: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Cancel a job after confirmation.
    Cancel {
        job: String,
        #[arg(long)]
        yes: bool,
    },
    /// Stop the printer's live job after confirmation.
    Stop {
        printer: String,
        #[arg(long)]
        yes: bool,
    },
    /// Show bed acknowledgement status; clearance is kept only by a running server.
    Clear {
        printer: String,
        #[arg(long)]
        yes: bool,
    },
    Pause {
        printer: String,
        #[arg(long)]
        yes: bool,
    },
    Resume {
        printer: String,
        #[arg(long)]
        yes: bool,
    },
    /// Run the plugin job API.
    Serve {
        #[arg(long, env = "DUTCHMAN_PRINT_LISTEN", default_value = "127.0.0.1:8730")]
        listen: SocketAddr,
        #[arg(long, env = "DUTCHMAN_PRINT_USER", default_value = "dutchman")]
        user: String,
        #[arg(long, env = "DUTCHMAN_PRINT_PUBLIC_ORIGIN", value_delimiter = ',')]
        public_origin: Vec<String>,
        #[arg(long, default_value_t = 5, value_parser = clap::value_parser!(u64).range(2..=30))]
        clearance_interval_seconds: u64,
        #[arg(long, default_value_t = 15, value_parser = clap::value_parser!(u64).range(1..=120))]
        clearance_expiry_minutes: u64,
        #[arg(long, default_value_t = 60, value_parser = clap::value_parser!(u64).range(1..=600))]
        confirmation_seconds: u64,
        /// Also keep messages in this private file: at most 5 MB, plus one older file PATH.1.
        #[arg(long, value_name = "PATH")]
        log_file: Option<PathBuf>,
    },
    /// Print a file that keeps serve running in the background. Installs nothing.
    ServiceFile(dutchman_print::service_file::Flags),
}
struct WallClock;
impl Clock for WallClock {
    fn now(&self) -> Duration {
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default()
    }
}
/// One process at a time. The system drops the lock when its holder ends, even if it was
/// killed or the computer lost power, so a file left behind never keeps anyone out.
struct Lock {
    path: PathBuf,
    file: Option<std::fs::File>,
}
impl Lock {
    fn take(path: PathBuf) -> Option<Self> {
        for _ in 0..10 {
            let mut options = std::fs::OpenOptions::new();
            options.create(true).read(true).write(true).truncate(false);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt as _;
                options.mode(0o600);
            }
            // On Windows the exclusive open is the lock.
            #[cfg(windows)]
            {
                use std::os::windows::fs::OpenOptionsExt as _;
                options.share_mode(0);
            }
            let file = options.open(&path).ok()?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt as _;
                rustix::fs::flock(&file, rustix::fs::FlockOperation::NonBlockingLockExclusive)
                    .ok()?;
                // The last holder may have removed this file after it was opened here. Then
                // another command can lock a new one, so only the file still in place counts.
                let held = file.metadata().ok()?;
                let current = std::fs::metadata(&path).ok();
                if current.is_none_or(|now| (now.dev(), now.ino()) != (held.dev(), held.ino())) {
                    continue;
                }
            }
            return Some(Self {
                path,
                file: Some(file),
            });
        }
        None
    }
}
impl Drop for Lock {
    fn drop(&mut self) {
        // Windows cannot remove an open file, and refuses if another command took it since.
        if cfg!(windows) {
            self.file = None;
        }
        let _ = std::fs::remove_file(&self.path);
        self.file = None;
    }
}

use dutchman_print::error_reply::CliError;

/// The stack of each thread. Windows gives the main thread only 1 MB, which a command such as
/// `stop` can use up. The memory is taken only as it is needed.
const STACK: usize = 8 * 1024 * 1024;

fn main() -> ExitCode {
    let started = std::thread::Builder::new()
        .name("main".into())
        .stack_size(STACK)
        .spawn(|| {
            tokio::runtime::Builder::new_multi_thread()
                .thread_stack_size(STACK)
                .enable_all()
                .build()
                .map(|runtime| runtime.block_on(whole_command()))
        });
    match started.map(std::thread::JoinHandle::join) {
        Ok(Ok(Ok(code))) => code,
        // The thread said why before it ended. This is the exit status of a panic.
        Ok(Err(_)) => ExitCode::from(101),
        Ok(Ok(Err(err))) | Err(err) => {
            eprintln!("dutchman-print: Cannot start: {err}. Close other programs, then try again.");
            ExitCode::FAILURE
        }
    }
}

async fn whole_command() -> ExitCode {
    let raw: Vec<_> = std::env::args_os().collect();
    let json = json_requested(&raw);
    let args = match Args::try_parse_from(&raw) {
        Ok(args) => args,
        Err(err) => {
            let code = err.exit_code();
            if code != 0 && json {
                let _ = output(
                    &serde_json::json!({"error": "Invalid command arguments. Read stderr for usage."}),
                );
            }
            match hidden_init_error(&raw).filter(|_| code != 0) {
                Some(message) => eprintln!("dutchman-print: {message}"),
                None => {
                    let _ = err.print();
                }
            }
            return ExitCode::from(u8::try_from(code).unwrap_or(2));
        }
    };
    if let Command::Terminal(command) = &args.command {
        return command
            .run(
                Args::command(),
                args.config.as_deref(),
                args.data_dir.as_deref(),
            )
            .await;
    }
    let code = match run(args).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            // A save can fail after the command wrote its result. Stdout stays one document,
            // so that failure is reported on stderr and by the exit status only.
            if json && !WROTE_OUTPUT.load(Ordering::Relaxed) {
                let document = err.document();
                let _ = output(&document);
            }
            let message = terminal_text(&err);
            dutchman_print::log_file::failed(&format!("dutchman-print: {message}"));
            eprintln!("dutchman-print: {message}");
            if err.not_sent && needs_not_sent_notice(&message) {
                eprintln!("Nothing was sent to the printer.");
            }
            ExitCode::FAILURE
        }
    };
    dutchman_print::log_file::finish();
    code
}
fn needs_not_sent_notice(message: &str) -> bool {
    let message = message.to_ascii_lowercase();
    !["nothing was sent", "not sent", "was not sent"]
        .iter()
        .any(|phrase| message.contains(phrase))
}

/// clap's messages repeat arguments. For `init` with a flag for a secret, this one does not.
fn hidden_init_error(raw: &[std::ffi::OsString]) -> Option<&'static str> {
    let mut values = raw.iter().skip(1);
    loop {
        let value = values.next()?;
        if value == "--config" || value == "--data-dir" {
            let _ = values.next();
        } else if !value.to_string_lossy().starts_with('-') {
            if value != "init" {
                return None;
            }
            break;
        }
    }
    // Misspelled flags count too, such as --apikey or -password.
    let secret = values.any(|value| {
        let value = value.to_string_lossy().to_ascii_lowercase();
        let flag = value.split('=').next().unwrap_or_default();
        flag.starts_with('-')
            && ["secret", "key", "pass", "access", "code"]
                .iter()
                .any(|word| flag.contains(word))
    });
    secret.then_some(
        "init cannot read these arguments. They are not repeated here, because one may be a key, password, or access code. --secret-stdin takes no value: leave the secret out of the command and send it on standard input, as in init --secret-stdin < key.txt. See dutchman-print init --help. Nothing was written.",
    )
}

// Recognize the output contract even when clap cannot construct Args. Skip global
// option values so a config path named like a command cannot select a contract.
fn json_requested(raw: &[std::ffi::OsString]) -> bool {
    let mut values = raw.iter().skip(1);
    while let Some(value) = values.next() {
        if value == "--config" || value == "--data-dir" {
            let _ = values.next();
            continue;
        }
        if value.to_string_lossy().starts_with('-') {
            continue;
        }
        return match value.to_str() {
            Some("print" | "status" | "cancel" | "stop" | "pause" | "resume") => true,
            Some(
                "cost" | "doctor" | "check" | "config-check" | "find" | "history" | "stats"
                | "printers" | "profiles" | "fingerprint" | "queue" | "care" | "spool" | "project"
                | "result",
            ) => values.any(|v| v == "--json"),
            _ => false,
        };
    }
    false
}
async fn run(args: Args) -> Result<(), CliError> {
    if let Command::Inspect(flags) = &args.command {
        return dutchman_print::inspect::run(flags, args.config).map_err(Into::into);
    }
    if let Command::Spool(flags) = args.command {
        let data = args
            .data_dir
            .unwrap_or_else(|| std::env::temp_dir().join("dutchman-print"));
        return spool_cli::run(flags, &data).await;
    }
    if let Command::Access(flags) = args.command {
        return dutchman_print::access::cli::run(
            flags,
            args.config.map(Ok).unwrap_or_else(config::default_path)?,
        )
        .map_err(Into::into);
    }
    if let Command::Init(flags) = args.command {
        return dutchman_print::init::run(*flags, args.config).map_err(Into::into);
    }
    if let Command::Find(flags) = &args.command {
        let report = dutchman_print::find::run(flags, args.config).await?;
        if flags.json {
            output(&report)?;
        } else {
            print!("{}", report.text());
        }
        return Ok(());
    }
    if let Command::Again(flags) = args.command {
        return queue_cli::again(flags).await;
    }
    if let Command::KeptFiles(flags) = args.command {
        return kept_cli::run(flags, args.config, args.data_dir).await;
    }
    if let Command::Project(flags) = args.command {
        return project_cli::run(flags).await;
    }
    if let Command::Folders(flags) = args.command {
        return queue_cli::folders(flags).await;
    }
    if let Command::Result(flags) = args.command {
        return result_cli::run(flags).await;
    }
    if let Command::Queue(flags) = args.command {
        return queue_cli::run(flags).await;
    }
    if let Command::Jobs(flags) = args.command {
        return queue_cli::jobs(flags).await;
    }
    if let Command::Status {
        server: Some(server),
        json,
        ..
    } = &args.command
    {
        let report = queue_cli::health(server).await?;
        if *json {
            output(&report)?;
        } else {
            println!("Service is responding.");
            if let Some(line) = dutchman_print::save_health::message(&report) {
                println!("{line}");
            }
        }
        return Ok(());
    }
    if let Command::Doctor(flags) = &args.command {
        let path = args
            .config
            .clone()
            .map(Ok)
            .unwrap_or_else(config::default_path)?;
        let data = args
            .data_dir
            .clone()
            .unwrap_or_else(|| std::env::temp_dir().join("dutchman-print"));
        let report = dutchman_print::doctor::run(flags, &path, &data).await;
        if let Some(path) = &flags.report {
            report.save(path)?;
        }
        if flags.json {
            output(&report)?;
        } else {
            print!("{}", report.text());
        }
        return if report.ok {
            Ok(())
        } else {
            Err(
                "Doctor found broken checks. Fix the first problem listed, then run doctor again."
                    .into(),
            )
        };
    }
    if let Command::ConfigCheck { slicer, json } = args.command {
        return config_check(args.config, slicer, json);
    }
    let path = args.config.map(Ok).unwrap_or_else(config::default_path)?;
    if let Command::Fingerprint { printer, json } = &args.command {
        let config = config::Config::load_for_fingerprint(&path, printer)?;
        let p = config
            .printers
            .iter()
            .find(|p| &p.id == printer)
            .ok_or("Choose a configured Bambu printer id.")?;
        if config.backend.kind != "printers" || p.kind.as_deref() != Some("bambu") {
            return Err(
                "Fingerprint requires a configured Bambu printer in the printers backend.".into(),
            );
        }
        let report = dutchman_print::bambu::fingerprint(p).await?;
        if *json {
            output(&report)?;
        } else {
            println!("{}", report.text());
        }
        return Ok(());
    }
    let explicit_data = args.data_dir.is_some();
    let data_dir = args
        .data_dir
        .unwrap_or_else(|| std::env::temp_dir().join("dutchman-print"));
    if let Command::Stats(flags) = &args.command {
        dutchman_serve::prepare_data_dir(&data_dir).map_err(|_| data_dir_refusal(&data_dir))?;
        return dutchman_print::statistics::run(&data_dir, flags)
            .await
            .map_err(Into::into);
    }
    if let Command::Backup(flags) = &args.command {
        return dutchman_print::backup::run(flags, &data_dir, &path, explicit_data)
            .map_err(Into::into);
    }
    if let Command::ServiceFile(flags) = &args.command {
        return dutchman_print::service_file::run(flags, &path, &data_dir).map_err(Into::into);
    }
    let config = config::Config::load(&path);
    if let Command::Serve {
        log_file: Some(log),
        ..
    } = &args.command
    {
        // Before any printer connection, and also when the config is refused.
        dutchman_serve::prepare_data_dir(&data_dir).map_err(|_| data_dir_refusal(&data_dir))?;
        dutchman_print::log_file::start(log, &data_dir, &path, config.as_ref().ok())?;
    }
    let config = config?;
    if let Command::Care(flags) = args.command {
        dutchman_serve::prepare_data_dir(&data_dir).map_err(|_| data_dir_refusal(&data_dir))?;
        return care_cli::run(flags, &data_dir, &config).await;
    }
    if let Command::Camera {
        printer,
        output,
        force,
    } = &args.command
    {
        return dutchman_print::camera::run(&config, printer, output, *force)
            .await
            .map_err(Into::into);
    }
    if let Command::Mqtt(_) = &args.command {
        dutchman_print::mqtt_status::check(
            config
                .mqtt
                .clone()
                .ok_or("Set [mqtt] before running mqtt check.")?,
        )
        .await?;
        say("MQTT check published and removed its test value.");
        return Ok(());
    }
    if let Command::Messages { command } = &args.command {
        return dutchman_print::messages::cli::run(command, &config.messages, &data_dir)
            .await
            .map_err(Into::into);
    }
    if let Command::Cost(flags) = args.command {
        return dutchman_print::cost_cli::run(flags, &config, &data_dir)
            .await
            .map_err(Into::into);
    }

    let kept = dutchman_print::kept_files::Store::new(&data_dir, config.clone());
    if let Command::Profiles { slicer, kind, json } = &args.command {
        let report = dutchman_print::slicer::profiles::list(&config, slicer.as_deref(), *kind)?;
        if *json {
            output(&report)?;
        } else {
            print!("{}", report.text());
        }
        if report.failed() {
            return Err(
                "Some presets could not be listed. Fix the problem shown in the list.".into(),
            );
        }
        return Ok(());
    }
    if let Command::Plate(flags) = &args.command {
        return dutchman_print::plates::cli::run_preview(flags, &config)
            .await
            .map_err(Into::into);
    }
    let _save_health = dutchman_print::save_health::SaveHealth::register(&data_dir);
    if let Command::Check {
        printer,
        prepare,
        plate,
        out,
        json,
    } = args.command
    {
        // Deliberately bypass safety, history restoration and all action paths.
        // Construct clients only for the requested printer, including background monitors.
        let mut config = config;
        config
            .printers
            .retain(|configured| configured.id == printer);
        if config.printers.is_empty() {
            return Err("Printer not found. Check its configured id.".into());
        }
        let backend: Box<dyn Backend> = if config.backend.kind == "printers" {
            Box::new(dutchman_print::printers::Printers::one_shot(config)?)
        } else {
            Box::new(Simulated::new(config, Arc::new(WallClock))?)
        };
        let result: Result<(), String> = async {
            let mut report =
                dutchman_print::check::read(backend.as_ref(), &printer, out.as_deref())
                    .await
                    .map_err(|e| e.to_string())?;
            if let Some(file) = prepare {
                let id = dutchman_print::new_job_id()?;
                dutchman_serve::prepare_data_dir(&data_dir).map_err(|_| {
                    "Cannot create private preparation storage. Check the data folder."
                })?;
                let dir = dutchman_print::job_dir(&data_dir, &id)?;
                let estimate = prepare_cli(
                    backend.as_ref(),
                    &id,
                    &file,
                    &printer,
                    Options {
                        plate,
                        ..Options::default()
                    },
                    &dir,
                )
                .await;
                let _ = tokio::fs::remove_dir_all(&dir).await;
                let mut estimate = estimate.map_err(|e| e.to_string())?;
                report.estimate_present = Some(
                    estimate.seconds.is_some()
                        || estimate.filament_mm.is_some()
                        || estimate.filament_g.is_some()
                        || estimate.layers.is_some(),
                );
                if let Some(settings) = backend.cost_settings(&printer) {
                    report.cost = Some(settings.estimate(&estimate)?);
                } else {
                    estimate.cost_filaments.clear();
                }
                report.estimate = Some(estimate);
            }
            if json {
                output(&report)?;
            } else {
                print!("{}", report.summary());
            }
            Ok(())
        }
        .await;
        shutdown_backend(backend.as_ref()).await;
        return result.map_err(Into::into);
    }
    if config.backend.kind == "printers" {
        return real_commands(args.command, config, &data_dir, &path).await;
    }
    if let Command::Printers { json, slots } = args.command {
        let backend = Simulated::new(config, Arc::new(WallClock))?;
        // Listing also reflects jobs prepared by earlier CLI commands when storage exists.
        let state = state_path(&data_dir, &path)?;
        if data_dir.exists() {
            dutchman_serve::prepare_data_dir(&data_dir).map_err(|_| data_dir_refusal(&data_dir))?;
        }
        let _lock = if data_dir.exists() {
            let path = state.with_extension("lock");
            Some(
                Lock::take(path)
                    .ok_or("Another CLI command is using simulated jobs. Wait for it to finish.")?,
            )
        } else {
            None
        };
        backend.restore_for_history(&state)?;
        let backend = Arc::new(backend);
        let mut safety = dutchman_print::safety::Safety::new(backend.clone());
        let safety_path = state.with_extension("safety.json");
        if data_dir.exists() {
            safety = safety
                .with_store(safety_path.clone())
                .with_history(data_dir.clone())
                .with_kept_files(kept.clone());
        }
        safety.restore(&safety_path).await?;
        safety.poll_history_best_effort(true).await;
        let reports = safety.printers().await;
        if data_dir.exists() {
            safety.poll_history_best_effort(false).await;
            safety.flush_history().await;
            backend.save(&state)?;
            safety.save(&safety_path).await?;
        }
        shutdown_backend(&safety).await;
        let reports = reports.map_err(|e| e.to_string())?;
        if json {
            output(
                &dutchman_print::care::printer_values(&data_dir, &reports)
                    .await
                    .map_err(|e| e.to_string())?,
            )?;
        } else {
            print!(
                "{}",
                dutchman_print::care::printer_text_with(&data_dir, &reports, slots).await
            );
        }
        return Ok(());
    }
    dutchman_serve::prepare_data_dir(&data_dir).map_err(|_| data_dir_refusal(&data_dir))?;
    if let Command::Serve {
        listen,
        user,
        public_origin,
        clearance_interval_seconds,
        clearance_expiry_minutes,
        confirmation_seconds,
        log_file: _,
    } = args.command
    {
        let _server_lock = server_lock(&data_dir)?;
        let notify = notify_settings(&config, &data_dir);
        let slicer_upload = dutchman_print::slicer_upload::Keys::new(&config);
        let metrics = config.server.metrics;
        let access = dutchman_print::access::Access::load(&config, &path)?;
        let farm_page = config.server.farm_page;
        let cameras = dutchman_print::camera::Cameras::new(&config);
        let mqtt = config.mqtt.clone();
        let projects_folder = config.projects.folder.clone();
        let folders = config.folders.clone();
        let backend = Arc::new(Simulated::new(config, Arc::new(WallClock))?);
        let login = std::env::var("DUTCHMAN_PRINT_PASSWORD")
            .ok()
            .filter(|s| !s.is_empty())
            .map(|password| (user, password));
        let listener = tokio::net::TcpListener::bind(listen)
            .await
            .map_err(|err| format!("Cannot listen on {listen}: {err}"))?;
        if login.is_none() && !access.configured() && !listen.ip().is_loopback() {
            say(&format!("dutchman-print: anyone who can reach {listen} can control jobs; set DUTCHMAN_PRINT_PASSWORD to ask for a password"));
        }
        let farm_page =
            farm_page_allowed(farm_page, login.is_some() || access.configured(), listen);
        let address = listener.local_addr().map_err(|err| err.to_string())?;
        let mut settings = ServerConfig {
            access,
            login,
            public_origin,
            on_network: !listen.ip().is_loopback(),
            clearance_interval: Duration::from_secs(clearance_interval_seconds),
            clearance_expiry: Duration::from_secs(clearance_expiry_minutes * 60),
            confirmation_ttl: Duration::from_secs(confirmation_seconds),
            mqtt,
            notify,
            slicer_upload,
            cameras,
            farm_page,
            metrics,

            kept_files: Some(kept.clone()),
            projects_folder,
            folders,
            ..Default::default()
        };
        settings.storage.data_dir = data_dir.clone();
        // Listen for signals before announcing the service, so one sent right away still
        // drains a confirmed Stop and shuts down cleanly.
        let stop = stop_listener();
        say(&format!("dutchman-print: listening on http://{address}"));
        let (app, safety) = dutchman_print::router_with_shutdown(backend.clone(), settings);
        let result = serve_until(listener, app, safety.as_ref(), stop).await;
        return result.map_err(|err| err.to_string().into());
    }
    let state = state_path(&data_dir, &path)?;
    let _lock = Lock::take(state.with_extension("lock"))
        .ok_or("Another CLI command is using simulated jobs. Wait for it to finish.")?;
    let backend = Simulated::new(config, Arc::new(WallClock))?;
    backend.restore_for_history(&state)?;
    let backend = Arc::new(backend);
    let safety_path = state.with_extension("safety.json");
    let safety = dutchman_print::safety::Safety::new(backend.clone())
        .with_store(safety_path.clone())
        .with_history(data_dir.clone())
        .with_kept_files(kept.clone());
    safety.restore(&safety_path).await?;
    safety.poll_history_best_effort(true).await;
    let result = command(args.command, &safety, &data_dir).await;
    safety.poll_history_best_effort(false).await;
    safety.flush_history().await;
    let safety_saved = safety.save(&safety_path).await;
    let jobs_saved = backend.save(&state);
    shutdown_backend(&safety).await;
    safety_saved?;
    jobs_saved?;
    result
}
fn config_check(config: Option<PathBuf>, slicer: bool, json: bool) -> Result<(), CliError> {
    use dutchman_print::config_check::{check, ChosenBy};
    // Clap merges the flag and the variable, so look for the flag itself.
    let flag = std::env::args_os().any(|arg| {
        let arg = arg.to_string_lossy();
        arg == "--config" || arg.starts_with("--config=")
    });
    let (path, chosen_by) = match config {
        Some(path) if flag => (path, ChosenBy::Flag),
        Some(path) => (path, ChosenBy::Environment),
        None => (config::default_path()?, ChosenBy::Default),
    };
    let report = check(&path, chosen_by, slicer);
    if json {
        output(&report)?;
    } else {
        print!("{}", report.summary());
    }
    if report.ok {
        Ok(())
    } else {
        Err("Fix the config problems listed by config-check, then run it again.".into())
    }
}
fn server_lock(data: &Path) -> Result<Lock, String> {
    const SERVICE_LOCK_FILE: &str = "serve.lock";
    let path = data.join(SERVICE_LOCK_FILE);
    Lock::take(path).ok_or_else(|| {
        "Another Dutchman Print service is using this data folder. Stop it first, or use another --data-dir. If you cannot find its window, look for dutchman-print in Task Manager (Windows) or Activity Monitor (macOS), or run pgrep dutchman-print (Linux). Wait until no print is running: without it, Print cannot stop a printer.".into()
    })
}
/// The service's `[notify]` settings. Its position is forgotten while it is not configured.
fn notify_settings(
    config: &config::Config,
    data: &Path,
) -> Option<dutchman_print::notify::Settings> {
    let settings = dutchman_print::notify::Settings::from_config(config);
    if settings.is_none() {
        dutchman_print::notify::forget(data);
    }
    settings
}

fn state_path(data_dir: &Path, config: &Path) -> Result<PathBuf, String> {
    use std::hash::{Hash as _, Hasher as _};
    let config = std::fs::canonicalize(config).map_err(|_| "Cannot locate the config file.")?;
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    config.hash(&mut hash);
    Ok(data_dir.join(format!("simulation-{:016x}.json", hash.finish())))
}
/// Whether this command already wrote its JSON document.
static WROTE_OUTPUT: AtomicBool = AtomicBool::new(false);

fn output(value: &impl serde::Serialize) -> Result<(), String> {
    println!(
        "{}",
        terminal_json(&serde_json::to_string(value).map_err(|_| "Cannot write JSON output.")?)
    );
    WROTE_OUTPUT.store(true, Ordering::Relaxed);
    Ok(())
}
fn confirm(prompt: &str, yes: bool) -> Result<bool, String> {
    if yes {
        return Ok(true);
    }
    if !std::io::stdin().is_terminal() || !std::io::stderr().is_terminal() {
        return Err("This action needs confirmation on a terminal. Use --yes to confirm on the command line.".into());
    }
    ask(
        &mut std::io::stdin().lock(),
        &mut std::io::stderr().lock(),
        prompt,
    )
}
fn ask(
    input: &mut impl std::io::BufRead,
    output: &mut impl std::io::Write,
    prompt: &str,
) -> Result<bool, String> {
    write!(output, "{} [y/N] ", terminal_text(prompt))
        .map_err(|_| "Cannot show the confirmation prompt.")?;
    output
        .flush()
        .map_err(|_| "Cannot show the confirmation prompt.")?;
    let mut answer = String::new();
    input
        .read_line(&mut answer)
        .map_err(|_| "Cannot read confirmation.")?;
    Ok(matches!(
        answer.trim().to_ascii_lowercase().as_str(),
        "y" | "yes"
    ))
}

async fn confirm_action(
    backend: &dutchman_print::safety::Safety,
    confirmations: &dutchman_print::confirmation::Confirmations,
    action: &str,
    printer: &str,
    job: Option<&str>,
    yes: bool,
) -> Result<bool, dutchman_print::backend::Error> {
    let intent = dutchman_print::confirmation::Intent {
        action: action.into(),
        printer: printer.into(),
        job: job.map(str::to_owned),
    };
    let challenge = confirmations
        .issue(
            backend,
            intent.clone(),
            WallClock.now(),
            Duration::from_secs(60),
        )
        .await?;
    if yes {
        eprintln!("{}", terminal_text(&challenge.summary));
    }
    if !confirm(&challenge.summary, yes).map_err(dutchman_print::backend::Error::Refused)? {
        return Ok(false);
    }
    confirmations
        .consume(backend, &challenge.id, &intent, None, WallClock.now())
        .await?;
    Ok(true)
}

/// Why the data folder cannot be used; a missing one is usually a place the user cannot write.
fn data_dir_refusal(data: &std::path::Path) -> &'static str {
    if let Ok(found) = data.symlink_metadata() {
        if found.is_dir() {
            "Cannot use the private data folder. It must belong to you, and nobody else may write to it. Correct that, for example with chmod go-w, or choose another folder with --data-dir."
        } else {
            "Cannot use the private data folder. Choose a folder with --data-dir, not a file or a link."
        }
    } else {
        "Cannot create the data folder. Choose a folder you can write to with --data-dir."
    }
}

async fn command(
    command: Command,
    backend: &dutchman_print::safety::Safety,
    data: &Path,
) -> Result<(), CliError> {
    let health = dutchman_print::save_health::SaveHealth::register(data);
    let confirmations = dutchman_print::confirmation::Confirmations::new(None);
    let result: Result<(), dutchman_print::backend::Error> = async {
        match command {
            Command::Stats(_) => {},
            Command::Messages { .. } => return Ok(()),
            Command::Cost(_) => Err(dutchman_print::backend::Error::Refused("Run cost through its local entry point.".into()))?,

            Command::Prepare(flags) => {
                let job = dutchman_print::plates::cli::prepare(&flags, backend, data).await?;
                output(&job).map_err(dutchman_print::backend::Error::Failed)?;
            },
            Command::Plate(_) => {},
            Command::Check { .. } => Err(dutchman_print::backend::Error::Refused("Run check through its read-only entry point.".into()))?,
            Command::History { filter, json, summary, csv } => {
                if summary && filter.who.is_some() { return Err(dutchman_print::backend::Error::Refused("History --who with --summary is not supported yet. Leave out --summary.".into())); }
                filter.validate().map_err(dutchman_print::backend::Error::Refused)?;
                backend.flush_history().await;
                backend.poll_history(false).await?;
                if summary {
                    if filter.outcome.is_some() || filter.limit.is_some() {
                        return Err(dutchman_print::backend::Error::Refused(
                            "A summary covers every outcome and record; drop --outcome and --limit.".into()));
                    }
                    let filter = dutchman_print::history::SummaryFilter { printer: filter.printer, since: filter.since };
                    let summary = dutchman_print::history::summary(data, &filter).await?;
                    if json { output(&summary).map_err(dutchman_print::backend::Error::Failed)?; } else { println!("{}", terminal_text(&summary.table())); }
                } else {
                let records = dutchman_print::history::query(data, &filter).await?;
                if csv {
                    print!("{}", dutchman_print::results::csv(&dutchman_print::results::decorate(data, records.clone()).await));
                } else if json { output(&backend.history_reports(records).await).map_err(dutchman_print::backend::Error::Failed)?; } else {
                    let keeps = backend.kept_files().is_some_and(|store| store.enabled());
                    for entry in backend.history_reports(records).await {
                        let record = entry.record;
                        let mut line = format!("{} {} {} {}", record.ended_at, record.printer, dutchman_print::history::outcome_label(&record.outcome),
                            record.job_name.as_deref().unwrap_or("Bed clear"));
                        if let Some(id) = record.job_id.as_deref().filter(|_| keeps) {
                            line.push_str(&format!(" | {id}: {}", entry.repeat_reason.as_deref().unwrap_or("Can be printed again.")));
                        }
                        if let Some(result) = &entry.result { line.push_str(&format!("; result: {}", result.text())); }
                        println!("{}", terminal_line(&line));
                    }
                }
                }
            },
            Command::Print {
                file,
                printer,
                printer_profile,
                print_profile,
                filament_profile,
                slot_map,
                plate,
                bed_clear,
                yes,
                json,
            } => {
                let id =
                    dutchman_print::new_job_id().map_err(dutchman_print::backend::Error::Failed)?;
                let name = dutchman_serve::upload::safe_name(
                    &file.file_name().unwrap_or_default().to_string_lossy(),
                );
                let dir = dutchman_print::job_dir(data, &id)
                    .map_err(|message| dutchman_print::backend::Error::Refused(message.into()))?;
                let estimate = prepare_cli(
                    backend,
                    &id,
                    &file,
                    &printer,
                    Options {
                        slot_map,
                        name: Some(name.clone()),
                        printer_profile,
                        print_profile,
                        filament_profile,
                        plate,
                    },
                    &dir,
                )
                .await;
                if estimate.is_err() {
                    let _ = tokio::fs::remove_dir_all(&dir).await;
                }
                let mut estimate = estimate?;
                dutchman_print::statistics::decorate(data, backend, &printer, &mut estimate).await;
                if let Some(seconds) = estimate.usually_seconds { if !json { eprintln!("Usually {seconds} seconds from past successful prints; the slicer estimate follows."); } }
                backend.history_source(&id, &file.file_name().unwrap_or_default().to_string_lossy()).await?;
                if !json {
                    eprintln!(
                        "Estimate: {} seconds, {} mm filament, {} g, {} layers.",
                        estimate
                            .seconds
                            .map(|v| v.to_string())
                            .unwrap_or_else(|| "unavailable".into()),
                        estimate
                            .filament_mm
                            .map(|v| v.to_string())
                            .unwrap_or_else(|| "unavailable".into()),
                        estimate
                            .filament_g
                            .map(|v| v.to_string())
                            .unwrap_or_else(|| "unavailable".into()),
                        estimate
                            .layers
                            .map(|v| v.to_string())
                            .unwrap_or_else(|| "unavailable".into())
                    );
                    if let Some(cost) = &estimate.cost { eprintln!("{}", terminal_text(&cost.text())); }
                    if let Some(note) = &estimate.note {
                        eprintln!("{}", terminal_line(note));
                    }
                }
                let start = if json && !yes { false } else {
                    if yes && !bed_clear {
                        return Err(dutchman_print::backend::Error::Refused("Use --bed-clear --yes after checking the bed, or confirm interactively.".into()));
                    }
                    if !confirm_action(backend, &confirmations, "clear", &printer, None, yes && bed_clear).await? {
                        // The job stays prepared, as when the second question is declined.
                        return output(&backend.job(&id).await?).map_err(dutchman_print::backend::Error::Failed) }
                    backend.clear(&printer).await?;
                    confirm_action(backend, &confirmations, "start", &printer, Some(&id), yes).await?
                };
                let mut job = if start {
                    let job = backend.start(&id).await?;
                    dutchman_print::log_action("start", &job);
                    job
                } else {
                    backend.job(&id).await?
                };
                dutchman_print::statistics::decorate(data, backend, &job.printer, &mut job.estimate).await;
                output(&job).map_err(dutchman_print::backend::Error::Failed)?;
            }
            Command::Status { job, json, .. } => {
                let job = job.ok_or_else(|| dutchman_print::backend::Error::Refused("Choose a job or use --server.".into()))?;
                let mut job = dutchman_print::care::job_report(data, backend.job(&job).await?).await;
                dutchman_print::statistics::decorate(data, backend, &job.printer, &mut job.estimate).await;
                let mut report = serde_json::to_value(job).map_err(|_| dutchman_print::backend::Error::Failed("Cannot format job status.".into()))?;
                health.annotate(&mut report);
                if !json {
                    if let Some(state) = report.get("state").and_then(serde_json::Value::as_str) {
                        let label = dutchman_print::history::outcome_label(state).to_owned();
                        if let Some(state) = report.get_mut("state") {
                            *state = serde_json::Value::String(label);
                        }
                    }
                }
                output(&report)
                    .map_err(dutchman_print::backend::Error::Failed)?;
            }
            Command::Cancel { job, yes } => {
                let target = backend.job(&job).await?;
                if confirm_action(backend, &confirmations, "cancel", &target.printer, Some(&job), yes).await?
                {
                    let job = backend.cancel(&job).await?;
                    dutchman_print::log_action("cancel", &job);
                    output(&job).map_err(dutchman_print::backend::Error::Failed)?;
                } else {
                    output(&serde_json::Value::Null).map_err(dutchman_print::backend::Error::Failed)?;
                }
            }
            Command::Stop { printer, yes } => {
                let intent = dutchman_print::confirmation::Intent { action: "stop".into(), printer: printer.clone(), job: None };
                let challenge = confirmations.issue(backend, intent.clone(), WallClock.now(), Duration::from_secs(60)).await?;
                if yes { eprintln!("{}", terminal_text(&challenge.summary)); }
                if confirm(&challenge.summary, yes).map_err(dutchman_print::backend::Error::Refused)? {
                    let observed = confirmations.consume(backend, &challenge.id, &intent, None, WallClock.now()).await?;
                    let identity = observed.job_id.as_deref().ok_or(dutchman_print::backend::Error::Unavailable)?;
                    let name = observed.job_name.as_deref().unwrap_or_default();
                    output(&backend.stop(&printer, identity, name, observed.job_path.as_deref()).await?).map_err(dutchman_print::backend::Error::Failed)?;
                } else {
                    output(&serde_json::Value::Null).map_err(dutchman_print::backend::Error::Failed)?;
                }
            }
            Command::Clear { printer, yes: _ } => {
                let challenge = confirmations.issue(backend, dutchman_print::confirmation::Intent { action: "clear".into(), printer, job: None }, WallClock.now(), Duration::from_secs(60)).await?;
                println!("{}\nClearance is only kept by a running server. Use print with --bed-clear --yes or confirm both questions interactively.", terminal_text(&challenge.summary));
            }
            Command::Pause { printer, yes } => {
                if !confirm_action(backend, &confirmations, "pause", &printer, None, yes).await?
                {
                    return output(&serde_json::Value::Null).map_err(dutchman_print::backend::Error::Failed);
                }
                let job = backend.pause(&printer).await?;
                dutchman_print::log_action("pause", &job);
                output(&job).map_err(dutchman_print::backend::Error::Failed)?;
            }
            Command::Resume { printer, yes } => {
                if !confirm_action(backend, &confirmations, "resume", &printer, None, yes).await?
                {
                    return output(&serde_json::Value::Null).map_err(dutchman_print::backend::Error::Failed);
                }
                let job = backend.resume(&printer).await?;
                dutchman_print::log_action("resume", &job);
                output(&job).map_err(dutchman_print::backend::Error::Failed)?;
            }
            Command::Inspect(_)
            | Command::Terminal(_)
            | Command::Care(_)
            | Command::Camera { .. }
            | Command::Mqtt(_)
            | Command::Access(_)
            | Command::Init(_)
            | Command::Find(_)
            | Command::Doctor(_)
            | Command::ConfigCheck { .. }
            | Command::Spool(_)

            | Command::Again(_)
            | Command::KeptFiles(_)
            | Command::Project(_)
            | Command::Result(_)
            | Command::Queue(_)
            | Command::Jobs(_)
            | Command::Folders(_)
            | Command::Printers { .. }
            | Command::Profiles { .. }
            | Command::Serve { .. }
            | Command::Backup(_)
            | Command::ServiceFile(_)
            | Command::Fingerprint { .. } => {}
        }
        Ok(())
    }
    .await;
    result.map_err(Into::into)
}
async fn prepare_cli(
    backend: &dyn Backend,
    id: &str,
    file: &Path,
    printer: &str,
    options: Options,
    dir: &Path,
) -> Result<dutchman_print::backend::Estimate, dutchman_print::backend::Error> {
    use dutchman_print::backend::Error;
    options.validate().map_err(Error::Refused)?;
    let settings = dutchman_print::StorageConfig::default();
    let model = ModelKind::from_name(file)
        .ok_or_else(|| Error::Refused("Choose a .3mf, .stl, .gcode, or .bgcode file.".into()))?;
    match model {
        ModelKind::ThreeMf => {}
        ModelKind::Stl => backend.check_stl(printer, &options)?,
        ModelKind::Gcode => backend.check_gcode(printer, &options)?,
        ModelKind::Bgcode => backend.check_bgcode(printer, &options)?,
    }
    let label = model.label();
    let metadata = tokio::fs::metadata(file)
        .await
        .map_err(|_| Error::Failed(format!("Cannot read the {label} file.")))?;
    if metadata.len() > settings.max_upload {
        return Err(Error::Refused(format!("The {label} file is too big.")));
    }
    hardening_storage(
        dir.parent().unwrap_or(dir),
        settings.max_data,
        settings.min_free,
    )?;
    tokio::fs::create_dir(dir)
        .await
        .map_err(|_| Error::Failed("Cannot create a job folder.".into()))?;
    let input = dir.join(model.file_name());
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let source = tokio::fs::File::open(file)
        .await
        .map_err(|_| Error::Failed(format!("Cannot read the {label} file.")))?;
    let mut target = tokio::fs::File::create(&input)
        .await
        .map_err(|_| Error::Failed(format!("Cannot keep the {label} file.")))?;
    let copied = tokio::io::copy(
        &mut source.take(settings.max_upload.saturating_add(1)),
        &mut target,
    )
    .await
    .map_err(|_| Error::Failed(format!("Cannot keep the {label} file.")))?;
    if copied > settings.max_upload {
        return Err(Error::Refused(format!("The {label} file is too big.")));
    }
    target
        .flush()
        .await
        .map_err(|_| Error::Failed(format!("Cannot keep the {label} file.")))?;
    drop(target);
    let checked = input.clone();
    let scratch = dir.join("check");
    tokio::task::spawn_blocking(move || {
        dutchman_print::upload::check_model(model, &checked, &scratch, settings.zip)
    })
    .await
    .map_err(|_| Error::Failed(format!("Cannot check the {label} file.")))?
    .map_err(Error::Refused)?;
    // The slicer runs in its own process group, so the terminal's Ctrl-C does not reach it.
    // Dropping the preparation ends it.
    // Listen before preparing and keep the same listeners afterwards: a signal that arrives
    // between the two must not be dropped, or the prompt would never end.
    use futures_util::FutureExt as _;
    let mut stop = Box::pin(stop_listener().fuse());
    let prepared = tokio::select! {
        prepared = backend.prepare(id, &input, printer, options) => prepared,
        () = &mut stop => Err(Error::Refused("Preparation stopped. Prepare and review a new job.".into())),
    };
    // Listening replaces the default action for the rest of the run, so restore it.
    tokio::spawn(async move {
        stop.await;
        std::process::exit(130);
    });
    prepared
}
/// Registers platform stop signals now, and finishes when any arrives.
fn stop_listener() -> impl std::future::Future<Output = ()> + Send + 'static {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, Signal, SignalKind};
        async fn arrival(signal: Option<Signal>) {
            match signal {
                Some(mut signal) => {
                    signal.recv().await;
                }
                None => std::future::pending::<()>().await,
            }
        }
        let interrupt = signal(SignalKind::interrupt()).ok();
        let terminate = signal(SignalKind::terminate()).ok();
        async move {
            tokio::select! { () = arrival(interrupt) => {} () = arrival(terminate) => {} }
        }
    }
    #[cfg(windows)]
    {
        use tokio::signal::windows;
        // Register every handler before returning the future, even if another fails.
        let interrupt = windows::ctrl_c().ok();
        let quit = windows::ctrl_break().ok();
        let close = windows::ctrl_close().ok();
        let logoff = windows::ctrl_logoff().ok();
        let shutdown = windows::ctrl_shutdown().ok();
        async move {
            tokio::select! {
                () = registered_stop_event(interrupt.map(|mut s| async move { s.recv().await })) => {}
                () = registered_stop_event(quit.map(|mut s| async move { s.recv().await })) => {}
                () = registered_stop_event(close.map(|mut s| async move { s.recv().await })) => {}
                () = registered_stop_event(logoff.map(|mut s| async move { s.recv().await })) => {}
                () = registered_stop_event(shutdown.map(|mut s| async move { s.recv().await })) => {}
            }
        }
    }
    #[cfg(not(any(unix, windows)))]
    async {
        let _ = tokio::signal::ctrl_c().await;
    }
}
// Failed registrations and closed streams must not request a shutdown themselves.
#[cfg(any(windows, test))]
async fn registered_stop_event(event: Option<impl std::future::Future<Output = Option<()>>>) {
    if let Some(event) = event {
        if event.await.is_some() {
            return;
        }
    }
    std::future::pending::<()>().await;
}

fn hardening_storage(
    dir: &Path,
    max: u64,
    free: u64,
) -> Result<(), dutchman_print::backend::Error> {
    dutchman_serve::hardening::check_storage(dir, max, free).map_err(|_| {
        dutchman_print::backend::Error::Failed(
            "Too little job storage. Remove old simulated jobs.".into(),
        )
    })
}
async fn real_commands(
    cmd: Command,
    config: config::Config,
    data: &Path,
    config_path: &Path,
) -> Result<(), CliError> {
    let state = state_path(data, config_path)?.with_extension("printers.json");
    let mut lock = None;
    if matches!(cmd, Command::Stop { .. }) {
        if dutchman_serve::prepare_data_dir(data).is_ok() {
            lock = Lock::take(state.with_extension("lock"));
        }
        if lock.is_none() || !saved_state_readable(config.clone(), &state).await {
            return stop_without_state(cmd, config, data).await;
        }
    }
    let access = if matches!(cmd, Command::Serve { .. }) {
        dutchman_print::access::Access::load(&config, config_path)?
    } else {
        Default::default()
    };
    let settings = config.clone();
    let slicer_upload = dutchman_print::slicer_upload::Keys::new(&config);
    let backend = if matches!(cmd, Command::Serve { .. }) {
        dutchman_print::printers::Printers::new(config)?
    } else {
        dutchman_print::printers::Printers::one_shot(config)?
    };
    let store = if matches!(cmd, Command::Serve { .. }) {
        data.join("jobs.json")
    } else {
        state.clone()
    };
    let backend = Arc::new(if matches!(cmd, Command::Printers { .. }) {
        backend
    } else {
        backend.with_store(store)
    });
    let serving = matches!(cmd, Command::Serve { .. });
    // Keep the CLI lock through cleanup, including older Duet IP-based authentication.
    if !serving && lock.is_none() && !matches!(cmd, Command::Printers { .. }) {
        dutchman_serve::prepare_data_dir(data).map_err(|_| data_dir_refusal(data))?;
        lock = Some(
            Lock::take(state.with_extension("lock"))
                .ok_or("Another CLI command is using these printers. Wait for it to finish.")?,
        );
    }
    let result = real_command(
        cmd,
        backend.clone(),
        &settings,
        data,
        &state,
        slicer_upload,
        access,
    )
    .await;
    if !serving {
        shutdown_backend(backend.as_ref()).await;
    }
    drop(lock);
    result
}

async fn saved_state_readable(config: config::Config, state: &Path) -> bool {
    let Ok(backend) = dutchman_print::printers::Printers::one_shot(config) else {
        return false;
    };
    let backend = Arc::new(backend);
    backend.restore(state).await.is_ok()
        && dutchman_print::safety::Safety::new(backend.clone())
            .restore(&state.with_extension("safety.json"))
            .await
            .is_ok()
}

/// Stop must go out while another command is still running, and when the data folder cannot be
/// used. It reads the live job from the printer, so it needs none of the saved state and leaves
/// that state to its owner. A separate best-effort receipt preserves the Stop outcome.
async fn stop_without_state(
    cmd: Command,
    config: config::Config,
    data: &Path,
) -> Result<(), CliError> {
    let backend = Arc::new(dutchman_print::printers::Printers::one_shot(config)?);
    let safety = dutchman_print::safety::Safety::new(backend.clone()).with_history(data.into());
    let result = command(cmd, &safety, data).await;
    shutdown_backend(backend.as_ref()).await;
    result
}

async fn shutdown_backend(backend: &dyn Backend) {
    // Never display backend errors: they could include credentials or private addresses.
    let _ = tokio::time::timeout(Duration::from_secs(3), backend.shutdown()).await;
}

use dutchman_print::service::serve_until;

async fn real_command(
    cmd: Command,
    backend: Arc<dutchman_print::printers::Printers>,
    config: &config::Config,
    data: &Path,
    state: &Path,
    slicer_upload: dutchman_print::slicer_upload::Keys,
    access: dutchman_print::access::Access,
) -> Result<(), CliError> {
    if let Command::Printers { json, slots } = cmd {
        if data.exists() {
            dutchman_serve::prepare_data_dir(data).map_err(|_| data_dir_refusal(data))?;
        }
        let _lock = if data.exists() {
            let path = state.with_extension("lock");
            Some(
                Lock::take(path)
                    .ok_or("Another CLI command is using these printers. Wait for it to finish.")?,
            )
        } else {
            None
        };
        backend.restore(state).await?;
        let mut safety = dutchman_print::safety::Safety::new(backend.clone());
        let safety_path = state.with_extension("safety.json");
        if data.exists() {
            safety = safety
                .with_store(safety_path.clone())
                .with_history(data.into());
        }
        safety.restore(&safety_path).await?;
        safety.poll_history_best_effort(true).await;
        let reports = safety.printers().await.map_err(|e| e.to_string())?;
        if data.exists() {
            safety.poll_history_best_effort(false).await;
            safety.flush_history().await;
            backend.save(state).await?;
            safety.save(&safety_path).await?;
        }
        if json {
            output(
                &dutchman_print::care::printer_values(data, &reports)
                    .await
                    .map_err(|e| e.to_string())?,
            )?;
        } else {
            print!(
                "{}",
                dutchman_print::care::printer_text_with(data, &reports, slots).await
            );
        }
        return Ok(());
    }
    dutchman_serve::prepare_data_dir(data).map_err(|_| data_dir_refusal(data))?;
    if let Command::Serve {
        listen,
        user,
        public_origin,
        clearance_interval_seconds,
        clearance_expiry_minutes,
        confirmation_seconds,
        log_file: _,
    } = cmd
    {
        let _server_lock = server_lock(data)?;
        let notify = notify_settings(config, data);
        let login = std::env::var("DUTCHMAN_PRINT_PASSWORD")
            .ok()
            .filter(|v| !v.is_empty())
            .map(|password| (user, password));
        if login.is_none() && !access.configured() && !listen.ip().is_loopback() {
            say("dutchman-print: set DUTCHMAN_PRINT_PASSWORD to protect machine actions");
        }
        let listener = tokio::net::TcpListener::bind(listen)
            .await
            .map_err(|_| "Cannot listen on the selected address.")?;
        let metrics = config.server.metrics;

        let kept = dutchman_print::kept_files::Store::new(data, config.clone());
        let projects_folder = config.projects.folder.clone();
        let farm_page = farm_page_allowed(
            config.server.farm_page,
            login.is_some() || access.configured(),
            listen,
        );
        let mut settings = ServerConfig {
            access,
            login,
            public_origin,
            on_network: !listen.ip().is_loopback(),
            clearance_interval: Duration::from_secs(clearance_interval_seconds),
            clearance_expiry: Duration::from_secs(clearance_expiry_minutes * 60),
            confirmation_ttl: Duration::from_secs(confirmation_seconds),
            mqtt: config.mqtt.clone(),
            notify,
            slicer_upload,
            cameras: dutchman_print::camera::Cameras::new(config),
            farm_page,
            metrics,

            kept_files: Some(kept.clone()),
            projects_folder,
            folders: config.folders.clone(),
            ..Default::default()
        };
        settings.storage.data_dir = data.into();
        let address = listener
            .local_addr()
            .map_err(|_| "Cannot read the listening address.")?;
        // Listen for signals before announcing the service, so one sent right away still
        // drains a confirmed Stop and shuts down cleanly.
        let stop = stop_listener();
        say(&format!("dutchman-print: listening on http://{address}"));
        let (app, safety) = dutchman_print::router_with_shutdown(backend.clone(), settings);
        let result = serve_until(listener, app, safety.as_ref(), stop).await;
        return result.map_err(|_| "Print server stopped unexpectedly.".into());
    }
    backend.restore(state).await?;
    let safety_path = state.with_extension("safety.json");
    let safety = dutchman_print::safety::Safety::new(backend.clone())
        .with_store(safety_path.clone())
        .with_history(data.into())
        .with_kept_files(dutchman_print::kept_files::Store::new(data, config.clone()));
    safety.restore(&safety_path).await?;
    safety.poll_history_best_effort(true).await;
    let result = command(cmd, &safety, data).await;
    let jobs_saved = backend.save(state).await;
    safety.poll_history_best_effort(false).await;
    safety.flush_history().await;
    let safety_saved = safety.save(&safety_path).await;
    jobs_saved?;
    safety_saved?;
    result
}

/// The page shows every job name, so it never opens to a whole network without a password.
fn farm_page_allowed(wanted: bool, login: bool, listen: std::net::SocketAddr) -> bool {
    let open = !login && !listen.ip().is_loopback();
    if wanted && open {
        say("dutchman-print: the farm page is off, because this service can be reached from other computers without a password. Set DUTCHMAN_PRINT_PASSWORD to turn the page on.");
    }
    wanted && !open
}

#[cfg(test)]
#[path = "../tests/helpers/snapmaker.rs"]
mod shutdown_fake;

#[cfg(test)]
#[path = "../tests/helpers/ipv6.rs"]
mod ipv6;

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn failed_stop_event_registration_leaves_each_other_event_working() {
        // Model each of the five Windows registrations failing in turn.
        for failed in 0..5 {
            for active in (0..5).filter(|active| *active != failed) {
                let mut senders = Vec::new();
                let mut listeners = Vec::new();
                for slot in 0..5 {
                    let (sender, receiver) = tokio::sync::oneshot::channel::<()>();
                    senders.push(sender);
                    let event = (slot != failed).then_some(async move { receiver.await.ok() });
                    listeners.push(Box::pin(registered_stop_event(event)));
                }
                let mut arrival = Box::pin(futures_util::future::select_all(listeners));
                // A failed registration alone must leave shutdown pending.
                assert!(futures_util::FutureExt::now_or_never(&mut arrival).is_none());
                senders.into_iter().nth(active).unwrap().send(()).unwrap();
                let (_, winner, _) = tokio::time::timeout(Duration::from_secs(10), arrival)
                    .await
                    .unwrap();
                assert_eq!(winner, active);
            }
        }
    }

    #[tokio::test]
    async fn closed_stop_event_does_not_request_shutdown() {
        let mut arrival = Box::pin(registered_stop_event(Some(async { None })));
        assert!(futures_util::FutureExt::now_or_never(&mut arrival).is_none());
    }

    #[tokio::test]
    async fn printer_text_explains_bed_check_after_stop_and_started_cancel() {
        for action in ["stop", "cancel"] {
            let dir = tempfile::tempdir().unwrap();
            let input = dir.path().join("part.3mf");
            std::fs::write(&input, b"synthetic").unwrap();
            let config = toml::from_str("[backend]\nkind = 'simulated'\n[[printers]]\nid = 'demo'\nname = 'Demo'\nmodel = 'Synthetic'\n").unwrap();
            let safety = dutchman_print::safety::Safety::new(Arc::new(
                Simulated::new(config, Arc::new(WallClock)).unwrap(),
            ));
            safety
                .prepare("job", &input, "demo", Options::default())
                .await
                .unwrap();
            safety.clear("demo").await.unwrap();
            safety.start("job").await.unwrap();
            let expected = if action == "stop" {
                let printer = safety.printer("demo").await.unwrap();
                safety
                    .stop(
                        "demo",
                        printer.job_id.as_deref().unwrap(),
                        printer.job_name.as_deref().unwrap(),
                        printer.job_path.as_deref(),
                    )
                    .await
                    .unwrap();
                "Stop was sent. Check the bed, then confirm it is clear."
            } else {
                safety.cancel("job").await.unwrap();
                "A started job was cancelled. Check the bed, then confirm it is clear."
            };
            let reports = safety.printers().await.unwrap();
            assert!(dutchman_print::text_report(&reports)
                .contains(&format!("Bed check needed: {expected}")));
            assert_eq!(
                serde_json::to_value(&reports).unwrap()[0]["needs_clearing_reason"],
                expected
            );
        }
    }

    #[tokio::test]
    async fn restarted_confirmation_keeps_its_message_in_cli_output() {
        use dutchman_print::confirmation::{Confirmations, Intent};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("confirmations.json");
        let safety = dutchman_print::safety::Safety::new(std::sync::Arc::new(
            dutchman_print::simulated::Simulated::new(
                toml::from_str("[backend]\nkind = \"simulated\"\n[[printers]]\nid = \"demo\"\nname = \"Demo\"\nmodel = \"Synthetic\"\n").unwrap(),
                std::sync::Arc::new(WallClock),
            ).unwrap(),
        ));
        let intent = Intent {
            action: "clear".into(),
            printer: "demo".into(),
            job: None,
        };
        let first = Confirmations::new(Some(path.clone()));
        let challenge = first
            .issue(
                &safety,
                intent.clone(),
                Duration::from_secs(1),
                Duration::from_secs(60),
            )
            .await
            .unwrap();
        drop(first);
        let error = Confirmations::new(Some(path))
            .consume(
                &safety,
                &challenge.id,
                &intent,
                None,
                Duration::from_secs(2),
            )
            .await
            .unwrap_err()
            .to_string();
        assert_eq!(error, "The service restarted. Ask for a new confirmation.");
        assert_eq!(terminal_text(&error), error);
        assert_eq!(
            serde_json::json!({"error": error})["error"],
            "The service restarted. Ask for a new confirmation."
        );
    }

    #[tokio::test]
    async fn listing_refuses_existing_cli_locks_without_removing_them() {
        for kind in ["simulated", "printers"] {
            let root = tempfile::tempdir().unwrap();
            let config = root.path().join("config.toml");
            std::fs::write(&config, format!("[backend]\nkind = \"{kind}\"\n")).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o600)).unwrap();
            }
            let data = root.path().join("data");
            dutchman_serve::prepare_data_dir(&data).unwrap();
            let mut state = state_path(&data, &config).unwrap();
            if kind == "printers" {
                state = state.with_extension("printers.json");
            }
            let lock = state.with_extension("lock");
            std::fs::create_dir(&lock).unwrap();
            let error = run(Args {
                config: Some(config.clone()),
                data_dir: Some(data),
                command: Command::Printers {
                    json: true,
                    slots: false,
                },
            })
            .await
            .unwrap_err();
            assert_eq!(
                error,
                format!(
                    "Another CLI command is using {}. Wait for it to finish.",
                    if kind == "simulated" {
                        "simulated jobs"
                    } else {
                        "these printers"
                    }
                )
            );
            assert!(lock.is_dir());
            let error = run(Args {
                config: Some(config),
                data_dir: None,
                command: Command::Check {
                    printer: "missing".into(),
                    prepare: None,
                    plate: None,
                    out: None,
                    json: false,
                },
            })
            .await
            .unwrap_err();
            assert_eq!(error, "Printer not found. Check its configured id.");
        }
    }

    #[test]
    fn confirmation_io_failures_are_specific() {
        struct Broken {
            fail_write: bool,
        }
        impl std::io::Write for Broken {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                if self.fail_write {
                    Err(std::io::Error::other("synthetic write failure"))
                } else {
                    Ok(bytes.len())
                }
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Err(std::io::Error::other("synthetic flush failure"))
            }
        }
        for fail_write in [true, false] {
            let mut input = std::io::Cursor::new("yes");
            assert_eq!(
                ask(&mut input, &mut Broken { fail_write }, "Start?").unwrap_err(),
                "Cannot show the confirmation prompt."
            );
            // An unshown question never consumes an answer.
            assert_eq!(input.position(), 0);
        }
        let mut input = std::io::BufReader::new(std::io::Read::take(std::io::repeat(255), 1));
        assert_eq!(
            ask(&mut input, &mut Vec::new(), "Start?").unwrap_err(),
            "Cannot read confirmation."
        );
    }

    #[tokio::test]
    async fn preparation_refusals_and_storage_limits_are_specific() {
        let root = tempfile::tempdir().unwrap();
        let config = toml::from_str("[backend]\nkind = \"simulated\"\n").unwrap();
        let backend = Simulated::new(config, Arc::new(WallClock)).unwrap();
        let dir = root.path().join("job");
        for (name, message) in [
            ("input.stl", "STL files need a slicer. Set backend.slice = true and a slicer in the configuration, or choose a .3mf file."),
            ("input.obj", "Choose a .3mf, .stl, .gcode, or .bgcode file."),
            ("input", "Choose a .3mf, .stl, .gcode, or .bgcode file."),
            ("missing.3mf", "Cannot read the 3MF file."),
        ] {
            let error = prepare_cli(
                &backend,
                "job",
                &root.path().join(name),
                "demo",
                Options::default(),
                &dir,
            )
            .await
            .unwrap_err();
            assert_eq!(error.to_string(), message);
            assert!(!dir.exists());
        }
        let file = root.path().join("large.3mf");
        std::fs::File::create(&file)
            .unwrap()
            .set_len(dutchman_print::StorageConfig::default().max_upload + 1)
            .unwrap();
        assert!(
            prepare_cli(&backend, "job", &file, "demo", Options::default(), &dir)
                .await
                .unwrap_err()
                .to_string()
                .contains("The 3MF file is too big.")
        );
        assert!(!dir.exists());
        assert!(hardening_storage(root.path(), 0, 0)
            .unwrap_err()
            .to_string()
            .contains("Too little job storage. Remove old simulated jobs."));
        let safety = dutchman_print::safety::Safety::new(Arc::new(backend));
        let error = command(
            Command::Check {
                printer: "demo".into(),
                prepare: None,
                plate: None,
                out: None,
                json: false,
            },
            &safety,
            root.path(),
        )
        .await
        .unwrap_err();
        assert_eq!(error, "Run check through its read-only entry point.");
        // Commands dispatched before this point do nothing here.
        command(
            Command::Printers {
                json: false,
                slots: false,
            },
            &safety,
            root.path(),
        )
        .await
        .unwrap();
        assert!(std::fs::read_dir(root.path()).unwrap().all(|entry| entry
            .unwrap()
            .file_name()
            .to_str()
            == Some("large.3mf")));

        // An existing job folder is never reused.
        let file = root.path().join("part.3mf");
        std::fs::write(&file, b"synthetic").unwrap();
        std::fs::create_dir(&dir).unwrap();
        let backend = safety;
        let error = prepare_cli(&backend, "job", &file, "demo", Options::default(), &dir)
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "Cannot create a job folder.");
        assert!(std::fs::read_dir(&dir).unwrap().next().is_none());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::remove_dir(&dir).unwrap();
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
            // Root can read the file regardless of its mode.
            if std::fs::File::open(&file).is_err() {
                let error = prepare_cli(&backend, "job", &file, "demo", Options::default(), &dir)
                    .await
                    .unwrap_err();
                assert_eq!(error.to_string(), "Cannot read the 3MF file.");
            }
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn preparation_reports_source_read_failure_before_backend_prepare() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("directory.3mf");
        std::fs::create_dir(&source).unwrap();
        let config = toml::from_str("[backend]\nkind = \"simulated\"\n").unwrap();
        let backend = Simulated::new(config, Arc::new(WallClock)).unwrap();
        let dir = root.path().join("job");
        // Unix opens directories as files, but reading their contents fails.
        let error = prepare_cli(&backend, "job", &source, "demo", Options::default(), &dir)
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "Cannot keep the 3MF file.");
        assert_eq!(std::fs::metadata(dir.join("input.3mf")).unwrap().len(), 0);
        assert!(!dir.join("check").exists());
    }

    #[tokio::test]
    async fn server_stop_disconnects_once_even_with_a_pending_request() {
        use tokio::io::AsyncWriteExt as _;
        let fake = shutdown_fake::Fake2::new(shutdown_fake::Approval::Immediate).await;
        let backend = Arc::new(dutchman_print::printers::Printers::new(fake.config()).unwrap());
        backend.printers().await.unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let entered = Arc::new(tokio::sync::Notify::new());
        let app = axum::Router::new().route(
            "/pending",
            axum::routing::get({
                let entered = entered.clone();
                move || {
                    let entered = entered.clone();
                    async move {
                        entered.notify_one();
                        std::future::pending::<()>().await;
                    }
                }
            }),
        );
        let (stop, signal) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            serve_until(listener, app, backend.as_ref(), async {
                let _ = signal.await;
            })
            .await
        });
        let mut socket = tokio::net::TcpStream::connect(address).await.unwrap();
        socket
            .write_all(b"GET /pending HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(30), entered.notified())
            .await
            .unwrap();
        let started = std::time::Instant::now();
        stop.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(30), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(started.elapsed() < Duration::from_secs(10));
        assert_eq!(fake.count("/api/v1/disconnect").await, 1);
    }

    #[tokio::test]
    async fn shutdown_answers_a_pending_stop_before_disconnecting() {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let fake = shutdown_fake::Fake2::new(shutdown_fake::Approval::Immediate).await;
        let backend = Arc::new(dutchman_print::printers::Printers::new(fake.config()).unwrap());
        backend.printers().await.unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let entered = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let app = axum::Router::new().route(
            "/stop",
            axum::routing::post({
                let entered = entered.clone();
                let release = release.clone();
                move || {
                    let entered = entered.clone();
                    let release = release.clone();
                    async move {
                        entered.notify_one();
                        release.notified().await;
                        "Stop was sent."
                    }
                }
            }),
        );
        let (stop, signal) = tokio::sync::oneshot::channel();
        let (seen, received) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            serve_until(listener, app, backend.as_ref(), async {
                let _ = signal.await;
                let _ = seen.send(());
            })
            .await
        });
        let mut socket = tokio::net::TcpStream::connect(address).await.unwrap();
        socket.write_all(b"POST /stop HTTP/1.1\r\nHost: localhost\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await.unwrap();
        tokio::time::timeout(Duration::from_secs(30), entered.notified())
            .await
            .unwrap();
        // The signal arrives while Stop is still being answered.
        stop.send(()).unwrap();
        received.await.unwrap();
        assert_eq!(fake.count("/api/v1/disconnect").await, 0);
        release.notify_one();
        let mut response = String::new();
        tokio::time::timeout(
            Duration::from_secs(30),
            socket.read_to_string(&mut response),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(response.contains("Stop was sent."));
        tokio::time::timeout(Duration::from_secs(30), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(fake.count("/api/v1/disconnect").await, 1);
    }

    #[test]
    fn confirmation_defaults_to_no_and_names_the_job_and_printer() {
        for (answer, expected) in [
            ("", false),
            ("\n", false),
            ("n\n", false),
            ("no\n", false),
            ("y\n", true),
            ("YES\n", true),
            ("anything\n", false),
        ] {
            let mut input = std::io::Cursor::new(answer);
            let mut output = Vec::new();
            assert_eq!(
                ask(&mut input, &mut output, "Start printing part.3mf on demo?").unwrap(),
                expected
            );
            assert_eq!(output, b"Start printing part.3mf on demo? [y/N] ");
        }
    }
}

#[path = "projects/cli.rs"]
mod project_cli;
mod queue_cli;
mod result_cli;

#[cfg(test)]
#[path = "../tests/helpers/docs_examples.rs"]
mod docs_examples;

#[cfg(test)]
mod shutdown_real_stop;

mod care_cli;
mod spool_cli;

#[path = "kept_cli.rs"]
mod kept_cli;
