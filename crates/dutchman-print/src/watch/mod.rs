//! Read-only terminal client. No backend, machine action, or service lock is opened here.
use clap::Args;
use serde_json::Value;
use std::{
    io::{self, IsTerminal as _, Write as _},
    path::Path,
    time::Duration,
};

mod client;
pub mod events;
pub mod render;
pub mod shell;
pub(crate) mod terminal;

/// Flattened into the binary's real command list, keeping shared CLI changes small.
#[derive(clap::Subcommand)]
pub enum Commands {
    /// Watch the running farm without sending machine actions.
    Watch(Flags),
    /// Write shell completion setup; source it in your shell.
    Completions {
        #[arg(value_enum)]
        shell: shell::Shell,
    },
    /// Write a manual page from the current command list.
    Manpage,
    #[command(name = "_complete", hide = true)]
    Complete {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        words: Vec<String>,
    },
}
impl Commands {
    pub async fn run(
        &self,
        tree: clap::Command,
        config: Option<&Path>,
        data: Option<&Path>,
    ) -> std::process::ExitCode {
        let result = match self {
            Self::Watch(flags) => run(flags, config, data).await,
            Self::Completions { shell } => shell::completions(*shell).map(|()| 0),
            Self::Manpage => shell::manpage(tree).map(|()| 0),
            Self::Complete { words } => shell::complete(tree, words, config, data).map(|()| 0),
        };
        match result {
            Ok(code) => std::process::ExitCode::from(code),
            Err(message) => {
                crate::log_file::say(&format!(
                    "dutchman-print: {}",
                    crate::terminal_line(&message)
                ));
                std::process::ExitCode::FAILURE
            }
        }
    }
}

/// Failed reads in a row, five seconds apart, that end an `--until` watch.
const UNREAD_LIMIT: u8 = 3;

#[derive(Args)]
pub struct Flags {
    /// Running service on a trusted local network.
    #[arg(long, default_value = "http://127.0.0.1:8730")]
    pub server: String,
    #[arg(long, default_value = "dutchman")]
    pub user: String,
    /// Print changed snapshots as ordinary lines, for pipes and screen readers.
    #[arg(long)]
    pub plain: bool,
    #[arg(long)]
    pub no_color: bool,
    /// Exit when the farm is idle, or when a tracked job has a known ending.
    #[arg(long, value_parser = parse_until)]
    pub until: Option<Until>,
    /// Ring for new ended prints, and when an --until watch exits.
    #[arg(long)]
    pub bell: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Until {
    Idle,
    Done(String),
}
fn parse_until(value: &str) -> Result<Until, String> {
    if value == "idle" {
        return Ok(Until::Idle);
    }
    if let Some(id) = value.strip_prefix("done:") {
        crate::validate_job_id(id)?;
        return Ok(Until::Done(id.into()));
    }
    Err("Use --until idle or --until done:JOB with a service job id.".into())
}

/// A bounded snapshot of existing API reports. Unknown fields are harmless.
#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub printers: Vec<Value>,
    pub queue: Vec<Value>,
    pub history: Vec<Value>,
    pub messages: Vec<String>,
    pub read_at: i64,
    /// Seconds between UTC and this computer's time at the last read; 0 when it is unknown.
    pub utc_offset: i32,
    pub fresh: bool,
    pub queue_fresh: bool,
    pub history_fresh: bool,
    pub watched_job: Option<Value>,
}

impl Snapshot {
    pub fn active(&self) -> bool {
        self.printers
            .iter()
            .any(|p| !matches!(render::word(p, "state"), "idle" | "offline"))
    }
    /// The last read lacks what `until` needs, so it says nothing about the farm.
    pub fn unread(&self, until: &Until) -> bool {
        !self.fresh
            || match until {
                Until::Idle => !self.queue_fresh,
                Until::Done(_) => self.watched_job.is_none(),
            }
    }
    pub fn finished(&self, until: &Until) -> Option<u8> {
        if !self.fresh {
            return None;
        }
        match until {
            Until::Idle
                if self.queue_fresh
                    && self.queue.is_empty()
                    && !self.printers.is_empty()
                    && self
                        .printers
                        .iter()
                        .all(|p| render::word(p, "state") == "idle") =>
            {
                Some(0)
            }
            Until::Done(_) => match self.watched_job.as_ref().map(|j| render::word(j, "state")) {
                Some("done") => Some(0),
                Some("cancelled" | "failed" | "ended") => Some(1),
                _ => None,
            },
            _ => None,
        }
    }
}

pub async fn run(
    flags: &Flags,
    config: Option<&Path>,
    data_dir: Option<&Path>,
) -> Result<u8, String> {
    let interactive = !flags.plain && io::stdout().is_terminal() && io::stdin().is_terminal();
    let mut screen = terminal::Screen::new(
        interactive,
        !flags.no_color && std::env::var_os("NO_COLOR").is_none(),
    )?;
    let mut keys = terminal::keys(interactive)?;
    let mut decoder = events::Decoder::default();
    let mut view = events::View::default();
    let client = client::Client::new(&flags.server, &flags.user)?;
    let (send, mut snapshots) = tokio::sync::mpsc::channel(1);
    let until = flags.until.clone();
    let worker = tokio::spawn(async move {
        let mut previous = Snapshot::default();
        loop {
            let next = client.snapshot(&previous, until.as_ref()).await;
            let unread = until.as_ref().is_some_and(|until| next.unread(until));
            let pace = if next.active() || !next.fresh || unread {
                5
            } else {
                30
            };
            previous = next.clone();
            if send.send(next).await.is_err() {
                break;
            }
            tokio::time::sleep(Duration::from_secs(pace)).await;
        }
    });
    // Dropping this guard cancels pending reads even on an early output failure.
    struct Cancel(tokio::task::JoinHandle<()>);
    impl Drop for Cancel {
        fn drop(&mut self) {
            self.0.abort();
        }
    }
    let _worker = Cancel(worker);
    let mut tick = tokio::time::interval(Duration::from_millis(500));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut snapshot = Snapshot::default();
    let mut last_plain = Vec::new();
    let utf8 = crate::terminal_cells::Text::detect().utf8();
    let mut exit = None;
    let mut unread = 0u8;
    let mut known_endings: Option<Vec<String>> = None;
    let mut bell_pending = false;
    loop {
        tokio::select! {
            next = snapshots.recv() => {
                let Some(next) = next else { return Err("Status reader ended. Restart watch.".into()); };
                if next.history_fresh {
                    let endings = ending_keys(&next.history);
                    if let Some(known) = &known_endings {
                        bell_pending |= endings.iter().any(|key| !known.contains(key));
                    }
                    known_endings = Some(endings);
                }
                snapshot = next;
                if let Some(until) = &flags.until {
                    exit = snapshot.finished(until);
                    // One lost answer must not end a watch that may have run all night.
                    unread = if snapshot.unread(until) { unread.saturating_add(1) } else { 0 };
                    if unread >= UNREAD_LIMIT { exit = Some(1); }
                }
            }
            key = keys.recv(), if interactive => {
                if let Some(byte) = key {
                    if let Some(event) = decoder.feed(byte) {
                        if view.apply(event, snapshot.printers.len()) { return Ok(0); }
                    }
                } else { return Ok(0); }
            }
            _ = tick.tick() => {
                let size = if interactive { terminal::size() } else { render::Size { columns: 120, rows: 1000 } };
                let lines = render::draw(&snapshot, size, &view, config, data_dir, !interactive, utf8);
                if interactive { screen.draw(&lines, size)?; }
                else if lines != last_plain {
                    let mut out = io::stdout().lock();
                    for line in &lines { writeln!(out, "{line}").map_err(output_error)?; }
                    writeln!(out).and_then(|()| out.flush()).map_err(output_error)?;
                    last_plain = lines;
                }
                if flags.bell && (bell_pending || exit.is_some()) {
                    let mut out = io::stdout().lock();
                    out.write_all(b"\x07").and_then(|()| out.flush()).map_err(output_error)?;
                    bell_pending = false;
                }
                if let Some(code) = exit { return Ok(code); }
            }
        }
    }
}
fn ending_keys(history: &[Value]) -> Vec<String> {
    history
        .iter()
        .take(10)
        .filter(|h| {
            matches!(
                render::word(h, "outcome"),
                "done" | "failed" | "cancelled" | "stopped" | "ended" | "unresolved_after_restart"
            )
        })
        .map(|h| {
            ["job_id", "ended_at", "outcome"]
                .iter()
                .map(|field| render::word(h, field).chars().take(256).collect::<String>())
                .collect::<Vec<_>>()
                .join("\n")
        })
        .collect()
}

fn output_error(_: io::Error) -> String {
    "Cannot write the watch view. Check the output pipe or terminal.".into()
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod stack_tests;
