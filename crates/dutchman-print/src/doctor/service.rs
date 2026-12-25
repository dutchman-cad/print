use super::{
    Check, Flags,
    ResultKind::{Broken, Fine},
};
use http_body_util::{BodyExt as _, Empty, Limited};
use hyper_util::rt::TokioIo;
use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
    time::Duration,
};

pub(super) async fn check(flags: &Flags, config: &Path) -> Vec<Check> {
    let (mut checks, discovered_log) = manager(config).await;
    checks.extend(connection(flags.listen).await);
    checks.extend(log(flags.log_file.as_deref().or(discovered_log.as_deref())));
    checks
}

async fn manager(config: &Path) -> (Vec<Check>, Option<PathBuf>) {
    #[cfg(target_os = "linux")]
    {
        let output = super::process::run(
            Path::new("systemctl"),
            &[
                "--user",
                "show",
                "dutchman-print.service",
                "--property=LoadState,UnitFileState,ActiveState,MainPID",
            ],
        )
        .await;
        if let Ok(text) = output {
            let value = |key| text.lines().find_map(|line| line.strip_prefix(key));
            let loaded = value("LoadState=") == Some("loaded");
            let enabled = matches!(value("UnitFileState="), Some("enabled" | "enabled-runtime"));
            let running = value("ActiveState=") == Some("active");
            let mut checks = vec![
                Check::new(
                    "service.installed",
                    if loaded {
                        Fine
                    } else {
                        super::ResultKind::LookAtThis
                    },
                    if loaded {
                        "The systemd user service is installed."
                    } else {
                        "The systemd user service is not installed."
                    },
                    if loaded {
                        "No change needed."
                    } else {
                        "Use service-file and the background service guide if you want a background service."
                    },
                ),
                Check::new(
                    "service.enabled",
                    if enabled {
                        Fine
                    } else {
                        super::ResultKind::LookAtThis
                    },
                    if enabled {
                        "The background service is enabled."
                    } else {
                        "The background service is not enabled."
                    },
                    if enabled {
                        "No change needed."
                    } else {
                        "Follow the service-file instructions to enable it if desired."
                    },
                ),
                Check::new(
                    "service.running",
                    if running {
                        Fine
                    } else {
                        super::ResultKind::LookAtThis
                    },
                    if running {
                        "The background service is active."
                    } else {
                        "The background service is not active."
                    },
                    if running {
                        "No change needed."
                    } else {
                        "Read its log, then follow the background service guide to start it."
                    },
                ),
            ];
            let args = value("MainPID=")
                .and_then(|p| p.parse::<u32>().ok())
                .filter(|p| *p > 0)
                .and_then(|p| {
                    super::computer::read(Path::new(&format!("/proc/{p}/cmdline")), 65536).ok()
                });
            let (check, log) = command_config(args.as_deref(), config);
            checks.push(check);
            return (checks, log);
        }
    }
    #[cfg(target_os = "macos")]
    {
        let uid = rustix::process::geteuid().as_raw();
        let job = format!("gui/{uid}/dutchman-print");
        if let Ok(text) = super::process::run(Path::new("launchctl"), &["print", &job]).await {
            return (
                vec![
                    Check::new(
                        "service.installed",
                        Fine,
                        "The launchd user job is loaded.",
                        "No change needed.",
                    ),
                    Check::new(
                        "service.running",
                        if text.lines().any(|l| l.trim() == "state = running") {
                            Fine
                        } else {
                            super::ResultKind::LookAtThis
                        },
                        "launchd returned the job's state.",
                        "Use launchctl print to inspect the job's current state.",
                    ),
                    Check::unknown(
                        "service.enabled",
                        "Automatic launch and disabled overrides cannot be established here.",
                        "Check launchctl print-disabled and the installed launch agent.",
                    ),
                    Check::unknown(
                        "service.config",
                        "Reading the running launchd process's config is not supported yet.",
                        "Compare its program arguments with the config passed to doctor.",
                    ),
                ],
                None,
            );
        }
    }
    #[cfg(windows)]
    {
        if let Ok(text) = super::process::run(
            Path::new("schtasks"),
            &["/Query", "/TN", "dutchman-print", "/XML"],
        )
        .await
        {
            return (vec![Check::new("service.installed", Fine, "The Dutchman Print scheduled task is installed.", "No change needed."),
                Check::new("service.enabled", if text.contains("<Enabled>true</Enabled>") { Fine } else { super::ResultKind::LookAtThis }, "The scheduled task's settings were read.", "Check Enabled in Task Scheduler."),
                Check::unknown("service.running", "Reading a locale-independent scheduled task runtime state is not supported yet.", "Check the task's running state in Task Scheduler."),
                Check::unknown("service.config", "Reading the running task's config is not supported yet.", "Compare the task's arguments with the config passed to doctor.")], None);
        }
    }
    let _ = config;
    (["installed", "enabled", "running", "config"].iter().map(|key| Check::unknown(format!("service.{key}"),
        "The background service manager could not be queried on this system or account.", "Use the background service guide and inspect the user service manager; a foreground serve may still work.")).collect(), None)
}

#[cfg(any(target_os = "linux", test))]
pub(super) fn command_config(args: Option<&str>, config: &Path) -> (Check, Option<PathBuf>) {
    let Some(args) = args else {
        return (Check::unknown("service.config", "The running service's command arguments are unavailable.", "Compare the service's --config or DUTCHMAN_PRINT_CONFIG with the config passed to doctor."), None);
    };
    let words: Vec<_> = args.split('\0').take(256).collect();
    let argument = |flag: &str| {
        words.iter().enumerate().find_map(|(i, word)| {
            if *word == flag {
                words.get(i.saturating_add(1)).copied()
            } else {
                word.strip_prefix(flag).and_then(|s| s.strip_prefix('='))
            }
        })
    };
    let log = argument("--log-file")
        .filter(|p| Path::new(p).is_absolute())
        .map(PathBuf::from);
    let selected = argument("--config").filter(|p| Path::new(p).is_absolute());
    let check = match selected {
        Some(path) => {
            let matches = std::fs::canonicalize(path).ok().zip(std::fs::canonicalize(config).ok()).is_some_and(|(a,b)| a == b);
            Check::new("service.config", if matches { Fine } else { Broken },
                if matches { "The running service explicitly selects this config file." } else { "The running service selects a different or inaccessible config file." },
                if matches { "No change needed; saved config changes still require a service restart." } else { "Compare the service's --config with doctor; keep the service available for Stop and Cancel." })
        }
        None => Check::unknown("service.config", "The service uses a relative, environment or default config path that cannot be verified here.", "Set an explicit absolute --config in the service file and compare it with doctor."),
    };
    (check, log)
}

pub(super) async fn connection(listen: Option<SocketAddr>) -> Vec<Check> {
    let Some(listen) = listen.filter(|a| a.ip().is_loopback() && a.port() != 0) else {
        return vec![Check::unknown(
            "service.port",
            "The service probe requires a loopback address and a nonzero port.",
            "Set --listen to the local address used by serve.",
        )];
    };
    let reply = tokio::time::timeout(Duration::from_secs(3), health(listen)).await;
    match reply {
        Ok(Ok(value)) if value.get("service").and_then(|v| v.as_str()) == Some("dutchman-print") && value.get("api").and_then(|v| v.as_u64()) == Some(1) => {
            let mut checks = vec![Check::new("service.port", Fine, "A Dutchman Print API v1 service answers on this local port.", "No change needed.")];
            checks.push(match value.get("version").and_then(|v| v.as_str()) {
                Some(version) if version == env!("CARGO_PKG_VERSION") => Check::new("service.version", Fine, "The running service version matches this command.", "No change needed."),
                Some(_) => Check::unknown("service.version", "The running service version differs from this command.", "Use the same installed version for the service and command line."),
                None => Check::unknown("service.version", "This service does not report its version.", "Update the service or check the executable selected by its service file."),
            });
            if value.get("last_save_failed_at").is_some() { checks.push(Check::new("service.storage", Broken, "The running service reports a state save failure.", "Check the service's data folder, permissions and free space; keep it running for Stop and Cancel.")); }
            checks
        }
        Ok(Err(Probe::Connect)) => vec![Check::unknown("service.port", "No connection to the local service port was possible.", "Check the service's listen address and running state.")],
        _ => vec![Check::unknown("service.port", "The port is occupied by an unrecognized or unresponsive service.", "Use the system's port or process viewer to identify its owner; detailed port ownership is not supported yet.")],
    }
}

enum Probe {
    Connect,
    Reply,
}
async fn health(listen: SocketAddr) -> Result<serde_json::Value, Probe> {
    let stream = tokio::net::TcpStream::connect(listen)
        .await
        .map_err(|_| Probe::Connect)?;
    let (mut sender, connection) = hyper::client::conn::http1::Builder::new()
        .max_buf_size(16 * 1024)
        .handshake(TokioIo::new(stream))
        .await
        .map_err(|_| Probe::Reply)?;
    let task = tokio::spawn(connection);
    // Dropping this guard on deadline aborts the connection as well as the response read.
    struct Connection(tokio::task::JoinHandle<Result<(), hyper::Error>>);
    impl Drop for Connection {
        fn drop(&mut self) {
            self.0.abort();
        }
    }
    let _connection = Connection(task);
    let request = hyper::Request::builder()
        .uri("/healthz")
        .header("Host", listen.to_string())
        .body(Empty::<axum::body::Bytes>::new())
        .map_err(|_| Probe::Reply)?;
    let response = sender
        .send_request(request)
        .await
        .map_err(|_| Probe::Reply)?;
    if response.status() != hyper::StatusCode::OK {
        return Err(Probe::Reply);
    }
    let bytes = Limited::new(response.into_body(), 16384)
        .collect()
        .await
        .map_err(|_| Probe::Reply)?
        .to_bytes();
    serde_json::from_slice(&bytes).map_err(|_| Probe::Reply)
}

pub(super) fn log(path: Option<&Path>) -> Vec<Check> {
    let Some(path) = path else {
        return vec![Check::unknown(
            "service-log",
            "No service log path was selected or discovered.",
            "Pass --log-file to read a bounded tail of the service's log.",
        )];
    };
    match log_tail(path) {
        Ok(text) => {
            let mut checks = vec![Check::new(
                "service-log.readable",
                Fine,
                "The last 64 KiB of the service log are readable; text is withheld for privacy.",
                "No change needed.",
            )];
            let mut counts = [0usize; 5];
            for line in text.lines().rev().take(4096) {
                let line = line.to_ascii_lowercase();
                if !["error", "failed", "refused", "uncertain", "timed out"]
                    .iter()
                    .any(|word| line.contains(*word))
                {
                    continue;
                }
                let kind = if line.contains("auth") || line.contains("password") {
                    0
                } else if line.contains("storage") || line.contains("save") || line.contains("disk")
                {
                    1
                } else if line.contains("slic") || line.contains("preset") {
                    2
                } else if line.contains("connect")
                    || line.contains("timed out")
                    || line.contains("offline")
                {
                    3
                } else {
                    4
                };
                if let Some(count) = counts.get_mut(kind) {
                    *count = count.saturating_add(1);
                }
            }
            for (kind, count) in ["authentication", "storage", "slicer", "connection", "other"]
                .iter()
                .zip(counts)
            {
                checks.push(Check::new(format!("service-log.{kind}"), if count == 0 { Fine } else { super::ResultKind::LookAtThis },
                    format!("{count} recent log lines mention {kind} errors."),
                    if count == 0 { "No change needed; rotated logs were not read." } else { "Inspect recent errors locally and fix the earliest cause; these are text categories, not confirmed active failures." }));
            }
            checks
        }
        Err(()) => vec![Check::unknown(
            "service-log.readable",
            "The service log could not be read as a regular file.",
            "Check --log-file and its permissions; pipes and symbolic links are refused.",
        )],
    }
}
fn log_tail(path: &Path) -> Result<String, ()> {
    use std::io::{Read as _, Seek as _};
    if !super::computer::regular(path) {
        return Err(());
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.custom_flags(
            (rustix::fs::OFlags::NONBLOCK | rustix::fs::OFlags::NOFOLLOW).bits() as i32,
        );
    }
    let mut file = options.open(path).map_err(|_| ())?;
    let metadata = file.metadata().map_err(|_| ())?;
    if !metadata.is_file() {
        return Err(());
    }
    let offset = metadata.len().saturating_sub(65536);
    file.seek(std::io::SeekFrom::Start(offset))
        .map_err(|_| ())?;
    let mut bytes = Vec::new();
    file.take(65536).read_to_end(&mut bytes).map_err(|_| ())?;
    let text = String::from_utf8_lossy(&bytes);
    // If seeking into a line, omit the fragment rather than classifying half a message.
    Ok(if offset > 0 {
        text.split_once('\n')
            .map_or("", |(_, tail)| tail)
            .to_owned()
    } else {
        text.into_owned()
    })
}
