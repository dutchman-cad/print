//! Only GET requests; bounded responses and deadlines, no printer connections.
use super::{Snapshot, Until};
use axum::body::Body;
use hyper::{Request, Uri};
use serde_json::Value;
use std::time::Duration;

pub(super) struct Client {
    base: String,
    user: String,
}
impl Client {
    pub fn new(base: &str, user: &str) -> Result<Self, String> {
        let uri: Uri = base
            .parse()
            .map_err(|_| "Use an HTTP service URL on a trusted local network.")?;
        if uri.scheme_str() != Some("http")
            || uri.authority().is_none()
            || uri.authority().is_some_and(|a| a.as_str().contains('@'))
            || uri.path() != "/"
            || uri.query().is_some()
            || base.len() > 2048
            || user.len() > 256
        {
            return Err(
                "Use an HTTP service URL without a path or credentials on a trusted local network."
                    .into(),
            );
        }
        Ok(Self {
            base: base.trim_end_matches('/').into(),
            user: user.into(),
        })
    }
    pub async fn get(&self, path: &str) -> Result<Value, String> {
        let task = async {
            let uri: Uri = format!("{}{path}", self.base)
                .parse()
                .map_err(|_| "Cannot form a status request. Check --server.")?;
            let host = crate::http_host(&uri).ok_or("Use a service hostname in --server.")?;
            let socket = tokio::net::TcpStream::connect((host, uri.port_u16().unwrap_or(80)))
                .await
                .map_err(|_| "Cannot connect to the service. Check --server and run serve.")?;
            let (mut sender, connection) =
                hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(socket))
                    .await
                    .map_err(|_| "Cannot read service HTTP. Check --server.")?;
            let connection = tokio::spawn(async {
                let _ = connection.await;
            });
            struct Abort(tokio::task::JoinHandle<()>);
            impl Drop for Abort {
                fn drop(&mut self) {
                    self.0.abort();
                }
            }
            let _connection = Abort(connection);
            let mut request = Request::builder()
                .method("GET")
                .uri(uri.path_and_query().map_or("/", |p| p.as_str()))
                .header(
                    "host",
                    uri.authority().ok_or("Use a service hostname.")?.as_str(),
                );
            if let Ok(password) = std::env::var("DUTCHMAN_PRINT_PASSWORD") {
                use base64::Engine as _;
                if password.len() > 4096 {
                    return Err(
                        "Service password is too long. Check DUTCHMAN_PRINT_PASSWORD.".into(),
                    );
                }
                request = request.header(
                    "authorization",
                    format!(
                        "Basic {}",
                        base64::engine::general_purpose::STANDARD
                            .encode(format!("{}:{password}", self.user))
                    ),
                );
            }
            let response = sender
                .send_request(
                    request
                        .body(Body::empty())
                        .map_err(|_| "Cannot form a status request. Check service settings.")?,
                )
                .await
                .map_err(|_| "Service read failed. Check serve and try again.")?;
            if !response.status().is_success() {
                return Err("Service refused a status read. Check its login and private storage; retry watch.".into());
            }
            let bytes = axum::body::to_bytes(Body::new(response.into_body()), 2 << 20)
                .await
                .map_err(|_| {
                    "Service report is too large or incomplete. Check serve and try again."
                })?;
            serde_json::from_slice(&bytes)
                .map_err(|_| "Service returned invalid JSON. Check --server and serve.".into())
        };
        tokio::time::timeout(Duration::from_secs(20), task)
            .await
            .map_err(|_| "Service read timed out. Check serve and try again.".to_owned())?
    }
    pub async fn snapshot(&self, previous: &Snapshot, until: Option<&Until>) -> Snapshot {
        let mut next = previous.clone();
        next.messages.clear();
        next.fresh = false;
        next.queue_fresh = false;
        next.history_fresh = false;
        next.watched_job = None;
        let (printers, queue, history) = tokio::join!(
            self.get("/api/v1/printers"),
            self.get("/api/v1/queue?details=true"),
            self.get("/api/v1/history?limit=10")
        );
        match rows(printers, 64) {
            Ok(p) => {
                next.printers = p;
                next.fresh = true;
                let now = time::OffsetDateTime::now_utc();
                next.read_at = now.unix_timestamp();
                next.utc_offset =
                    time::UtcOffset::local_offset_at(now).map_or(0, |o| o.whole_seconds());
            }
            Err(e) => next.messages.push(format!("Printers stale: {e}")),
        }
        match rows(queue, 10_000) {
            Ok(q) => {
                next.queue = q;
                next.queue_fresh = true;
            }
            Err(e) => next.messages.push(format!("Queue stale: {e}")),
        }
        match rows(history, 10) {
            Ok(h) => {
                next.history = h;
                next.history_fresh = true;
            }
            Err(e) => next.messages.push(format!("History stale: {e}")),
        }
        if let Some(Until::Done(id)) = until {
            match self.get(&format!("/api/v1/jobs/{id}")).await {
                Ok(job)
                    if job.is_object()
                        && super::render::word(&job, "id") == id
                        && matches!(
                            super::render::word(&job, "state"),
                            "ready"
                                | "printing"
                                | "paused"
                                | "done"
                                | "ended"
                                | "cancelled"
                                | "failed"
                        ) =>
                {
                    let state = super::render::word(&job, "state");
                    next.messages.push(format!("Watched job {id}: {state}."));
                    next.watched_job = Some(job)
                }
                Ok(_) => next.messages.push(
                    "Job report is incomplete. Check jobs and retry with a tracked job id.".into(),
                ),
                Err(e) => next.messages.push(format!("Job unavailable: {e}")),
            }
        }
        next
    }
}
fn rows(value: Result<Value, String>, limit: usize) -> Result<Vec<Value>, String> {
    let value = value?;
    let rows = value
        .as_array()
        .ok_or("Service report is not a list. Check --server and serve.")?;
    if rows.len() > limit || rows.iter().any(|v| !v.is_object()) {
        return Err(
            "Service report exceeds the view limit or has invalid rows. Check serve.".into(),
        );
    }
    Ok(rows.clone())
}
