//! Thin client of the running server; queue commands never open backend connections.
use super::{confirm, output, CliError};
use axum::body::Body;
use clap::{Args, Subcommand};
use dutchman_print::upload::ModelKind;
use hyper::{Method, Request, Uri};
use serde_json::{json, Value};
use std::{path::PathBuf, time::Duration};

mod plan_text;
mod text;

const SERVER: &str = "http://127.0.0.1:8730";
const USER: &str = "dutchman";

#[derive(Args)]
pub(super) struct Flags {
    #[arg(long, default_value = SERVER)]
    server: String,
    #[arg(long, default_value = USER)]
    user: String,
    /// Print the server's reply as JSON instead of text.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Command,
}
#[derive(Args)]
pub(super) struct JobsFlags {
    #[arg(long, default_value = SERVER)]
    server: String,
    #[arg(long, default_value = USER)]
    user: String,
    /// Print the server's reply as JSON instead of text.
    #[arg(long)]
    json: bool,
    /// Only the jobs prepared for this printer.
    #[arg(long)]
    printer: Option<String>,
}
#[derive(Subcommand)]
enum Command {
    /// Upload and prepare a 3MF, an STL, or an already sliced file, then append it to the queue.
    /// With --job, append a job the service already has.
    Add {
        #[arg(required_unless_present = "job", conflicts_with = "job")]
        file: Option<PathBuf>,
        /// Printer whose presets are used for the initial preparation.
        #[arg(long, required_unless_present = "job", conflicts_with = "job")]
        printer: Option<String>,
        /// Queue a waiting job by its id, as `dutchman-print jobs` lists it.
        #[arg(long)]
        job: Option<String>,
        /// Printer that may print it, or any. Without this, a model may go to any matching
        /// printer, and an already sliced file goes to --printer. Another printer takes an
        /// already sliced file only if the file names that printer's model.
        #[arg(long)]
        target: Option<String>,
        #[arg(long)]
        profile: Option<String>,
        #[arg(long)]
        kind: Option<String>,
        /// The plate to print from an already sliced 3MF with several, for Bambu printers.
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..), conflicts_with = "job")]
        plate: Option<u32>,
        /// Queue this many copies, 1 to 100, from one upload. Each copy is its own entry.
        #[arg(long, value_parser = clap::value_parser!(u8).range(1..=100))]
        copies: Option<u8>,
    },
    /// Show the queue in order: position, part, target, state, estimated time and entry id.
    List,
    /// Forecast queue completion without changing the queue.
    Plan {
        #[arg(long, default_value_t = 10)]
        clear_minutes: u32,
        #[arg(long)]
        away: Option<String>,
        #[arg(long)]
        suggest: bool,
    },
    /// Take an entry out of the queue. This stops no print.
    Remove {
        id: String,
        /// Remove every copy queued with this entry, except those that may have been started.
        #[arg(long)]
        unstarted_copies: bool,
    },
    /// Move an entry to a zero-based position.
    Move { id: String, position: usize },
    /// Show which part would go to which printer, and the command that dispatches it.
    Proposals,
    /// Review and start one entry on a printer.
    Dispatch {
        id: String,
        #[arg(long)]
        printer: String,
        /// Separately confirm bed clearance before requesting Start.
        #[arg(long)]
        bed_clear: bool,
        #[arg(long)]
        yes: bool,
    },
}

/// The file's name as the job name, so the Start question says which part it is. Cut to the
/// service's 256-byte field limit, keeping the ending.
fn job_name(file: &std::path::Path) -> String {
    let full = file.file_name().unwrap_or_default().to_string_lossy();
    let (stem, ending) = dutchman_print::upload::split_ending(&full);
    let mut name = dutchman_serve::upload::safe_name(stem);
    while name.len() + ending.len() > 256 {
        name.pop();
    }
    name.push_str(ending);
    name
}

fn segment(text: &str) -> String {
    text.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-_".contains(&b) {
                char::from(b).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}
struct Client {
    server: String,
    user: String,
}
impl Client {
    async fn request(
        &self,
        method: Method,
        path: &str,
        body: Vec<u8>,
        upload: Option<ModelKind>,
        confirmed: bool,
    ) -> Result<Value, CliError> {
        let uri: Uri = format!("{}{path}", self.server.trim_end_matches('/'))
            .parse()
            .map_err(|_| "Use an HTTP server URL.")?;
        if uri.scheme_str() != Some("http") || uri.authority().is_none() {
            return Err("Use an HTTP server URL on a trusted local network.".into());
        }
        let host = uri.host().ok_or("Use a server hostname.")?;
        let port = uri.port_u16().unwrap_or(80);
        let response_cap = if path.starts_with("/api/v1/results") {
            64 << 20
        } else {
            16 << 20
        };
        let task = async {
            let socket = tokio::net::TcpStream::connect((host, port))
                .await
                .map_err(|_| "Cannot connect to the queue server.")?;
            let (mut sender, connection) =
                hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(socket))
                    .await
                    .map_err(|_| "Cannot connect to the queue server.")?;
            let connection = tokio::spawn(async {
                let _ = connection.await;
            });
            let result = async {
                let mut request = Request::builder()
                    .method(method)
                    .uri(uri.path_and_query().map_or("/", |p| p.as_str()))
                    .header(
                        "host",
                        uri.authority().ok_or("Use a server hostname.")?.as_str(),
                    )
                    .header(
                        "content-type",
                        upload.map_or("application/json", ModelKind::content_type),
                    );
                if let Ok(password) = std::env::var("DUTCHMAN_PRINT_PASSWORD") {
                    use base64::Engine as _;
                    request = request.header(
                        "authorization",
                        format!(
                            "Basic {}",
                            base64::engine::general_purpose::STANDARD
                                .encode(format!("{}:{password}", self.user))
                        ),
                    );
                }
                if confirmed {
                    request = request.header(
                        "Plugin-Confirmation",
                        format!(
                            "{}{}",
                            dutchman_print::new_job_id()?,
                            dutchman_print::new_job_id()?
                        ),
                    );
                }
                let response = sender
                    .send_request(
                        request
                            .body(Body::from(body))
                            .map_err(|_| "Cannot create the queue request.")?,
                    )
                    .await
                    .map_err(|_| "Queue request failed. Read status before another dispatch.")?;
                let status = response.status();
                let bytes = axum::body::to_bytes(Body::new(response.into_body()), response_cap)
                    .await
                    .map_err(|_| "Cannot read the queue response.")?;
                let value: Value = if bytes.is_empty() {
                    Value::Null
                } else {
                    serde_json::from_slice(&bytes).map_err(|_| "Cannot read queue JSON.")?
                };
                if !status.is_success() {
                    return Err(CliError::from_queue(&value));
                }
                Ok(value)
            }
            .await;
            connection.abort();
            result
        };
        tokio::time::timeout(Duration::from_secs(900), task)
            .await
            .map_err(|_| {
                CliError::from("Queue request timed out. Read status before another dispatch.")
            })?
    }
    async fn json(
        &self,
        method: Method,
        path: &str,
        value: Value,
        confirmed: bool,
    ) -> Result<Value, CliError> {
        self.request(
            method,
            path,
            // A request without fields has no body.
            if value.is_null() {
                Vec::new()
            } else {
                serde_json::to_vec(&value).map_err(|_| "Cannot encode queue fields.")?
            },
            None,
            confirmed,
        )
        .await
    }
}
/// Write readable text. A reader that closed the pipe early, such as `head`, is not an error.
pub(super) fn show(text: &str) -> Result<(), CliError> {
    use std::io::Write as _;
    let mut stdout = std::io::stdout().lock();
    match stdout
        .write_all(text.as_bytes())
        .and_then(|()| stdout.flush())
    {
        Err(error) if error.kind() != std::io::ErrorKind::BrokenPipe => {
            Err("Cannot write the result. Read the queue before another dispatch.".into())
        }
        _ => Ok(()),
    }
}
pub(super) async fn run(flags: Flags) -> Result<(), CliError> {
    let json = flags.json;
    let command = text::command(
        (flags.server != SERVER).then_some(flags.server.as_str()),
        (flags.user != USER).then_some(flags.user.as_str()),
    );
    // Only the text form asks for names, estimates and bed checks: `--json` stays the plain reply.
    let details = if json { "" } else { "?details=true" };
    let declined = || -> Result<(), CliError> {
        if json {
            output(&Value::Null).map_err(Into::into)
        } else {
            show(text::declined())
        }
    };
    let client = Client {
        server: flags.server,
        user: flags.user,
    };
    let (result, readable) = match flags.command {
        Command::Plan {
            clear_minutes,
            away,
            suggest,
        } => {
            let mut path =
                format!("/api/v1/queue/plan?clear_minutes={clear_minutes}&suggest={suggest}");
            if let Some(away) = away {
                path.push_str(&format!("&away={}", segment(&away)));
            }
            let reply = client.json(Method::GET, &path, Value::Null, false).await?;
            let readable = plan_text::render(&reply);
            (reply, readable)
        }
        Command::List => {
            let path = format!("/api/v1/queue{details}");
            let reply = client.json(Method::GET, &path, Value::Null, false).await?;
            if json {
                (reply, String::new())
            } else {
                let readable = text::list(&reply, text::terminal_width())?;
                (reply, readable)
            }
        }
        Command::Proposals => {
            let path = format!("/api/v1/queue/proposals{details}");
            let reply = client.json(Method::GET, &path, Value::Null, false).await?;
            if json {
                (reply, String::new())
            } else {
                let readable = text::proposals(&reply, &command)?;
                (reply, readable)
            }
        }
        Command::Remove {
            id,
            unstarted_copies,
        } => {
            let query = if unstarted_copies {
                "?copies=unstarted"
            } else {
                ""
            };
            let reply = client
                .json(
                    Method::DELETE,
                    &format!("/api/v1/queue/{}{query}", segment(&id)),
                    Value::Null,
                    false,
                )
                .await?;
            let readable = text::removed(&id, &reply, unstarted_copies);
            (reply, readable)
        }
        Command::Move { id, position } => {
            let reply = client
                .json(
                    Method::POST,
                    &format!("/api/v1/queue/{}/move", segment(&id)),
                    json!({"position":position}),
                    false,
                )
                .await?;
            let readable = text::moved(&id, position, &reply);
            (reply, readable)
        }
        Command::Add {
            file,
            printer,
            job: stored,
            target,
            profile,
            kind,
            plate,
            copies,
        } => {
            let (job, printer) = if let Some(id) = stored {
                let path = format!("/api/v1/jobs/{}", segment(&id));
                let job = client.json(Method::GET, &path, Value::Null, false).await?;
                let printer = job
                    .get("printer")
                    .and_then(Value::as_str)
                    .ok_or("Cannot read the job's printer.")?
                    .to_owned();
                (job, printer)
            } else {
                // clap asks for both without --job.
                let (Some(file), Some(printer)) = (file, printer) else {
                    return Err("Choose a file and --printer, or --job.".into());
                };
                let job = {
                    use tokio::io::AsyncReadExt as _;
                    // Any other unknown name is sent as a 3MF, and the server says what is wrong with it.
                    let name = job_name(&file);
                    // The server checks the contents against the type sent here.
                    let model = ModelKind::from_name(&file).unwrap_or(ModelKind::ThreeMf);
                    // Refused here as well as by the server, so that nothing is uploaded first.
                    if matches!(model, ModelKind::Gcode | ModelKind::Bgcode) && profile.is_some() {
                        return Err("This file is already sliced, so a slicer profile does not apply to it. Leave out --profile.".into());
                    }
                    if plate.is_some() && model != ModelKind::ThreeMf {
                        return Err("A plate can only be chosen for an already sliced 3MF on a Bambu printer. Leave out --plate.".into());
                    }
                    let plate = plate.map_or_else(String::new, |plate| format!("&plate={plate}"));
                    let label = model.label();
                    let mut bytes = Vec::new();
                    tokio::fs::File::open(file)
                        .await
                        .map_err(|_| format!("Cannot open the {label} file."))?
                        .take((200 << 20) + 1)
                        .read_to_end(&mut bytes)
                        .await
                        .map_err(|_| format!("Cannot read the {label} file."))?;
                    if bytes.len() > 200 << 20 {
                        return Err(
                            format!("Choose {} file of at most 200 MiB.", model.a_label()).into(),
                        );
                    }
                    // A .bgcode file that cannot be read is named here, before anything is sent.
                    if model == ModelKind::Bgcode {
                        dutchman_print::upload::check_bgcode_bytes(&bytes)?;
                    }
                    if matches!(model, ModelKind::Gcode | ModelKind::Bgcode)
                        && target.as_ref().is_some_and(|target| *target != printer)
                        && dutchman_print::upload::names_no_printer(&bytes)
                    {
                        return Err(format!(
                            "This file is already sliced and names no printer model, so Print cannot tell whether it fits another printer. Use --target {printer}, or leave --target out."
                        )
                        .into());
                    }
                    client
                        .request(
                            Method::POST,
                            &format!(
                                "/api/v1/jobs?printer={}&name={}{plate}",
                                segment(&printer),
                                segment(&name)
                            ),
                            bytes,
                            Some(model),
                            false,
                        )
                        .await?
                };
                (job, printer)
            };
            // Only the server can tell whether a 3MF is already sliced for its printer.
            let sliced = job.pointer("/estimate/sliced") == Some(&Value::Bool(true));
            let placed = job
                .pointer("/estimate/parts")
                .and_then(Value::as_u64)
                .is_some();
            let target = target.unwrap_or_else(|| {
                if sliced || placed {
                    printer.clone()
                } else {
                    "any".into()
                }
            });
            let mut entry = json!({"job":job.get("id").ok_or("Cannot read the prepared job id.")?,"target":target,"profile":profile,"kind":kind});
            if let Some(copies) = copies.filter(|count| *count > 1 || placed) {
                if let Some(fields) = entry.as_object_mut() {
                    fields.insert("copies".into(), copies.into());
                }
            }
            let reply = client
                .json(Method::POST, "/api/v1/queue", entry, false)
                .await?;
            let readable = text::added(&job, &reply, &target, &command);
            (reply, readable)
        }
        Command::Dispatch {
            id,
            printer,
            bed_clear,
            yes,
        } => {
            if bed_clear {
                let challenge = client
                    .json(
                        Method::POST,
                        "/api/v1/confirmations",
                        json!({"action":"clear","printer":printer}),
                        false,
                    )
                    .await?;
                let summary = challenge
                    .get("summary")
                    .and_then(Value::as_str)
                    .ok_or("Cannot read confirmation summary.")?;
                if yes {
                    eprintln!("{}", dutchman_print::terminal_text(summary));
                }
                if !confirm(summary, yes)? {
                    return declined();
                }
                client.json(Method::POST, &format!("/api/v1/printers/{}/clear", segment(&printer)), json!({"confirmation":challenge.get("id").ok_or("Cannot read the confirmation id.")?}), true).await?;
            }
            let path = format!("/api/v1/queue/{}", segment(&id));
            let challenge = client
                .json(
                    Method::POST,
                    &format!("{path}/confirmations"),
                    json!({"printer":printer}),
                    false,
                )
                .await?;
            let summary = challenge
                .get("summary")
                .and_then(Value::as_str)
                .ok_or("Cannot read confirmation summary.")?;
            if yes {
                eprintln!("{}", dutchman_print::terminal_text(summary));
            }
            if !confirm(summary, yes)? {
                return declined();
            }
            let job = client.json(Method::POST, &format!("{path}/dispatch"), json!({"confirmation":challenge.get("id").ok_or("Cannot read the confirmation id.")?}), true).await?;
            let readable = text::dispatched(&job);
            (job, readable)
        }
    };
    if json {
        output(&result).map_err(Into::into)
    } else {
        show(&readable)
    }
}

/// The running service's jobs that wait for a person.
pub(super) async fn jobs(flags: JobsFlags) -> Result<(), CliError> {
    let command = text::command(
        (flags.server != SERVER).then_some(flags.server.as_str()),
        (flags.user != USER).then_some(flags.user.as_str()),
    );
    let client = Client {
        server: flags.server,
        user: flags.user,
    };
    let path = flags.printer.as_ref().map_or_else(
        || "/api/v1/jobs".into(),
        |printer| format!("/api/v1/jobs?printer={}", segment(printer)),
    );
    let reply = client.json(Method::GET, &path, Value::Null, false).await?;
    if flags.json {
        return output(&reply).map_err(Into::into);
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    show(&text::jobs(
        &reply,
        flags.printer.as_deref(),
        now,
        text::terminal_width(),
        &command,
    )?)
}

/// Read public health with the same response cap and deadline as queue reads.
pub(super) async fn health(server: &str) -> Result<Value, String> {
    Client {
        server: server.into(),
        user: "dutchman".into(),
    }
    .request(Method::GET, "/healthz", Vec::new(), None, false)
    .await
    .map_err(|error| error.message)
}

// Projects share the ordinary authenticated, capped service client.
pub(super) async fn project_request(
    server: &str,
    user: &str,
    method: Method,
    path: &str,
    body: Value,
) -> Result<Value, CliError> {
    Client {
        server: server.into(),
        user: user.into(),
    }
    .json(method, path, body, false)
    .await
}

// Reuse the service login, bounded HTTP transport and error contract for result commands.
pub(super) async fn result_request(
    server: String,
    user: String,
    method: &str,
    path: &str,
    body: Value,
) -> Result<Value, CliError> {
    Client { server, user }
        .json(
            if method == "POST" {
                Method::POST
            } else {
                Method::GET
            },
            path,
            body,
            false,
        )
        .await
}

#[cfg(test)]
mod coverage_tests {
    use super::*;

    #[tokio::test]
    async fn refused_connection_reports_queue_server_unavailable() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let client = Client {
            server: format!("http://{address}"),
            user: "test".into(),
        };
        assert_eq!(
            client
                .request(Method::GET, "/api/v1/queue", Vec::new(), None, false)
                .await
                .unwrap_err(),
            "Cannot connect to the queue server."
        );
    }

    #[tokio::test]
    async fn stalled_reply_requires_status_before_another_dispatch() {
        use tokio::io::AsyncReadExt as _;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (received, ready) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                request.push(socket.read_u8().await.unwrap());
                assert!(request.len() < 65536);
            }
            received.send(()).unwrap();
            let mut remainder = Vec::new();
            socket.read_to_end(&mut remainder).await.unwrap();
            assert!(remainder.is_empty());
        });
        let request = tokio::spawn(async move {
            let client = Client {
                server: format!("http://{address}"),
                user: "test".into(),
            };
            client
                .request(Method::GET, "/api/v1/queue", Vec::new(), None, false)
                .await
        });
        tokio::time::timeout(Duration::from_secs(30), ready)
            .await
            .unwrap()
            .unwrap();
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(901)).await;
        assert_eq!(
            request.await.unwrap().unwrap_err(),
            "Queue request timed out. Read status before another dispatch."
        );
        server.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::job_name;
    use std::path::Path;

    #[test]
    fn job_names_fit_the_field_limit_and_keep_their_ending() {
        let long = format!("{}.3mf", "\u{4e00}".repeat(100));
        let name = job_name(Path::new(&long));
        assert_eq!(name, format!("{}.3mf", "\u{4e00}".repeat(84)));
        assert_eq!(name.len(), 256);
        assert_eq!(job_name(Path::new("a\tb.3mf")), "a_b.3mf");
        assert_eq!(job_name(Path::new("part")), "part");
        let long = format!("{}.gcode.3mf", "a".repeat(300));
        let name = job_name(Path::new(&long));
        assert!(name.len() <= 256 && name.ends_with("a.gcode.3mf"), "{name}");
        assert_eq!(job_name(Path::new("a\tb.GCODE")), "a_b.GCODE");
    }
}

#[derive(Args)]
pub(super) struct AgainFlags {
    id: String,
    #[arg(long)]
    printer: Option<String>,
    #[arg(long, value_parser = clap::value_parser!(u8).range(1..=100))]
    copies: Option<u8>,
    #[arg(long)]
    queue: bool,
    #[arg(long, default_value = SERVER)]
    server: String,
    #[arg(long, default_value = USER)]
    user: String,
    #[arg(long)]
    json: bool,
}
pub(super) async fn again(flags: AgainFlags) -> Result<(), CliError> {
    let client = Client {
        server: flags.server,
        user: flags.user,
    };
    let result = client
        .json(
            Method::POST,
            &format!("/api/v1/history/{}/again", segment(&flags.id)),
            json!({"printer": flags.printer, "copies": flags.copies, "queue": flags.queue}),
            false,
        )
        .await?;
    if flags.json {
        output(&result)?;
    } else {
        show(&format!("{}\nPrepared from history. Review the new job, then queue and dispatch it with fresh confirmations.\n", dutchman_print::terminal_json(&serde_json::to_string_pretty(&result).map_err(|_| "Cannot write the prepared job.")?)))?;
    }
    Ok(())
}

#[derive(Args)]
pub(super) struct FoldersFlags {
    #[arg(long, default_value = SERVER)]
    server: String,
    #[arg(long, default_value = USER)]
    user: String,
    #[arg(long)]
    json: bool,
}
pub(super) async fn folders(flags: FoldersFlags) -> Result<(), CliError> {
    let reply = Client {
        server: flags.server,
        user: flags.user,
    }
    .json(Method::GET, "/api/v1/folders", Value::Null, false)
    .await?;
    if flags.json {
        return output(&reply).map_err(Into::into);
    }
    let reports: Vec<dutchman_print::inbox::Report> = serde_json::from_value(reply)
        .map_err(|_| "Cannot read the folder report. Try folders --json.")?;
    let mut text = String::new();
    for report in reports {
        text.push_str(&format!(
            "{}: {} (last look: {})\n",
            report.folder,
            dutchman_print::terminal_line(&report.name),
            report
                .last_look
                .map_or("not checked yet".into(), |t| t.to_string())
        ));
        for (state, files) in [("waiting", report.waiting), ("queued", report.queued)] {
            for name in files {
                let reason = report
                    .waiting_reasons
                    .iter()
                    .find(|r| state == "waiting" && r.name == name)
                    .map_or(String::new(), |r| {
                        format!(": {}", dutchman_print::terminal_line(&r.reason))
                    });
                text.push_str(&format!(
                    "  {state}: {}{reason}\n",
                    dutchman_print::terminal_line(&name)
                ));
            }
        }
        for refusal in report.refused {
            text.push_str(&format!(
                "  refused: {}: {}\n",
                dutchman_print::terminal_line(&refusal.name),
                dutchman_print::terminal_line(&refusal.reason)
            ));
        }
        if let Some(message) = report.message {
            text.push_str(&format!("  {}\n", dutchman_print::terminal_line(&message)));
        }
    }
    show(&text)
}
