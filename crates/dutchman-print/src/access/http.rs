//! Runs inside server so integration stays in one small block.
use super::*;
use crate::access::{self, Principal, Requirement};
use axum::extract::ConnectInfo;
use std::net::SocketAddr;

fn refused(attempt_possible: bool) -> Response {
    (
        StatusCode::FORBIDDEN,
        ProblemMessage {
            message: access::REFUSAL.into(),
            not_sent: !attempt_possible,
        },
    )
        .into_response()
}
pub(super) fn denied(request: &Request) -> Response {
    let path = request.uri().path();
    if access::requirement(request.method().as_str(), path).is_none() {
        let methods = [
            "GET", "HEAD", "POST", "DELETE", "PUT", "PATCH", "OPTIONS", "TRACE",
        ]
        .into_iter()
        .filter(|method| access::requirement(method, path).is_some())
        .collect::<Vec<_>>();
        if !methods.is_empty() {
            return (
                StatusCode::METHOD_NOT_ALLOWED,
                [(header::ALLOW, methods.join(","))],
                "Method Not Allowed",
            )
                .into_response();
        }
    }
    refused(
        path.starts_with("/api/v1/jobs/")
            || path.starts_with("/api/v1/queue/")
            || path == "/api/v1/confirmations",
    )
}
pub(super) fn hidden() -> Problem {
    (
        StatusCode::NOT_FOUND,
        ProblemMessage {
            message: "Not found. List the resources available to this login.".into(),
            not_sent: false,
        },
    )
}
fn segment(value: &str) -> Option<String> {
    if value.len() > 1024 {
        return None;
    }
    let mut result = Vec::new();
    let mut bytes = value.bytes();
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            let hi = char::from(bytes.next()?).to_digit(16)?;
            let lo = char::from(bytes.next()?).to_digit(16)?;
            result.push(u8::try_from(hi * 16 + lo).ok()?);
        } else {
            result.push(byte);
        }
    }
    String::from_utf8(result).ok()
}
/// Who asks: the address and the name and password they sent.
pub(super) struct Caller {
    address: Option<std::net::IpAddr>,
    credentials: Option<(String, String)>,
}
impl Caller {
    pub(super) fn of(request: &Request) -> Self {
        Self {
            address: request
                .extensions()
                .get::<ConnectInfo<SocketAddr>>()
                .map(|ip| ip.0.ip()),
            credentials: hardening::credentials(request.headers()),
        }
    }
}
/// Who signed in, or nobody.
pub(super) async fn login(app: &Shared, caller: Caller) -> Option<Principal> {
    let Caller {
        address,
        credentials,
    } = caller;
    if let Some((user, password)) = credentials.as_ref() {
        if app.config.login.as_ref().is_some_and(|(u, p)| {
            hardening::same(user.as_bytes(), u.as_bytes())
                & hardening::same(password.as_bytes(), p.as_bytes())
        }) {
            app.config.access.signed_in(address);
            let mut principal = Principal::unrestricted();
            principal.name = Some("legacy".into());
            return Some(principal);
        }
    }
    if !app.config.access.configured() && app.config.login.is_none() {
        return Some(Principal::unrestricted());
    }
    if let Some((user, password)) = credentials {
        if let Some(principal) = app.config.access.cached(&user, &password) {
            app.config.access.signed_in(address);
            return Some(principal);
        }
        if user.len() <= 64 && password.len() <= 1024 {
            let access = app.config.access.clone();
            if let Ok(Some(principal)) =
                tokio::task::spawn_blocking(move || access.authenticate(&user, &password)).await
            {
                app.config.access.signed_in(address);
                return Some(principal);
            }
        }
    }
    if app.config.access.failed(address, std::time::Instant::now()) {
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    None
}
pub(super) fn sign_in() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        [(
            header::WWW_AUTHENTICATE,
            "Basic realm=\"Dutchman Print\", charset=\"UTF-8\"",
        )],
        "Sign in to use Dutchman Print.",
    )
        .into_response()
}
/// Called after initialization. No access files or rate-limit locks span the next handler.
pub(super) async fn run(
    app: &Shared,
    mut request: Request,
    next: Next,
    principal: Principal,
    slicer_key: bool,
) -> Response {
    let path = request.uri().path().to_owned();
    let rule = access::requirement(request.method().as_str(), &path);
    if !slicer_key
        // A route without a rule has no printer check either, so a login limited to some
        // printers never gets it.
        && !rule.is_some_and(|rule| access::allows(principal.role, rule, principal.view_may_stop))
    {
        return refused(
            path.starts_with("/api/v1/jobs/")
                || path.starts_with("/api/v1/queue/")
                || path == "/api/v1/confirmations",
        );
    }
    let mut json = None;
    if request.method() == Method::POST
        && (rule == Some(Requirement::Confirmation)
            || path.starts_with("/api/v1/queue") && !path.ends_with("/dispatch"))
    {
        let (parts, body) = request.into_parts();
        let bytes = match tokio::time::timeout(
            Duration::from_secs(10),
            axum::body::to_bytes(body, 4096),
        )
        .await
        {
            Ok(Ok(bytes)) => bytes,
            Ok(Err(error))
                if std::error::Error::source(&error)
                    .is_some_and(|cause| cause.is::<http_body_util::LengthLimitError>()) =>
            {
                return (
                        StatusCode::PAYLOAD_TOO_LARGE,
                        "This request is over the length limit of 4096 bytes. Send a smaller JSON body.",
                    )
                        .into_response();
            }
            _ => return bad("Use a small JSON request body.").into_response(),
        };
        json = serde_json::from_slice::<serde_json::Value>(&bytes).ok();
        request = Request::from_parts(parts, axum::body::Body::from(bytes));
    }
    if rule == Some(Requirement::Confirmation) {
        if let Some(action) = json
            .as_ref()
            .and_then(|v| v.get("action"))
            .and_then(serde_json::Value::as_str)
        {
            let rule = if matches!(action, "stop" | "cancel") {
                Requirement::Stop
            } else {
                Requirement::Operate
            };
            if !access::allows(principal.role, rule, principal.view_may_stop) {
                return refused(
                    path.starts_with("/api/v1/jobs/")
                        || path.starts_with("/api/v1/queue/")
                        || path == "/api/v1/confirmations",
                );
            }
        }
    }
    if principal.printers.is_some() {
        if let Err(problem) = scope(app, request.uri(), json.as_ref(), &principal).await {
            return problem.into_response();
        }
    }
    let actor = if request.method() == Method::POST {
        path.rsplit('/')
            .next()
            .filter(|action| matches!(*action, "start" | "dispatch" | "stop" | "cancel" | "clear"))
            .and_then(|action| {
                principal.name.clone().map(|name| access::audit::Actor {
                    name,
                    action: if action == "dispatch" {
                        "start"
                    } else {
                        action
                    }
                    .into(),
                })
            })
    } else {
        None
    };
    access::CURRENT
        .scope(
            principal.clone(),
            access::audit::scope(actor, async {
                let response = next.run(request).await;
                if principal.printers.is_none() || !response.status().is_success() {
                    return response;
                }
                let content_json = response
                    .headers()
                    .get(header::CONTENT_TYPE)
                    .is_some_and(|v| v.as_bytes().starts_with(b"application/json"));
                if !content_json {
                    return response;
                }
                let (mut parts, body) = response.into_parts();
                let bytes = match axum::body::to_bytes(body, 32 << 20).await {
                    Ok(bytes) => bytes,
                    Err(_) => return internal("access response limit").into_response(),
                };
                let Ok(mut value) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
                    return internal("access response JSON").into_response();
                };
                if principal.printers.is_some() {
                    if let Some(rows) = value.as_array_mut() {
                        let mut kept = Vec::new();
                        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
                        for mut row in std::mem::take(rows) {
                            let allowed = if path == "/api/v1/printers" {
                                row.get("id")
                                    .and_then(serde_json::Value::as_str)
                                    .is_some_and(|id| principal.permits(id))
                            } else if path.starts_with("/api/v1/queue") {
                                match tokio::time::timeout_at(
                                    deadline,
                                    queue_row(app, &row, &principal),
                                )
                                .await
                                {
                                    Ok(allowed) => allowed,
                                    Err(_) => break,
                                }
                            } else {
                                row.get("printer")
                                    .and_then(serde_json::Value::as_str)
                                    .is_some_and(|id| principal.permits(id))
                            };
                            if allowed {
                                if path.starts_with("/api/v1/queue") {
                                    if let Some(object) = row.as_object_mut() {
                                        object.insert("reason".into(), serde_json::Value::Null);
                                    }
                                }
                                kept.push(row);
                            }
                        }
                        *rows = kept;
                    }
                }
                parts.headers.remove(header::CONTENT_LENGTH);
                let mut response = Json(value).into_response();
                *response.status_mut() = parts.status;
                response.headers_mut().extend(parts.headers);
                response
            }),
        )
        .await
}
async fn job_scope(app: &Shared, job: &str, principal: &Principal) -> Result<(), Problem> {
    let printer = tokio::time::timeout(Duration::from_secs(1), app.stateless.job_printer(job))
        .await
        .map_err(|_| hidden())?
        .map_err(|_| hidden())?;
    if !principal.permits(&printer) {
        return Err(hidden());
    }
    Ok(())
}
async fn queue_scope(app: &Shared, id: &str, principal: &Principal) -> Result<(), Problem> {
    let entry = tokio::time::timeout(Duration::from_secs(1), app.queue.lock())
        .await
        .map_err(|_| hidden())?
        .iter()
        .find(|entry| entry.id == id)
        .cloned()
        .ok_or_else(hidden)?;
    if !principal.permits(&entry.target) {
        return Err(hidden());
    }
    job_scope(app, &entry.job, principal).await?;
    if let Some(job) = entry.prepared {
        job_scope(app, &job, principal).await?;
    }
    Ok(())
}
async fn queue_row(app: &Shared, row: &serde_json::Value, principal: &Principal) -> bool {
    let Some(id) = row.get("id").and_then(serde_json::Value::as_str) else {
        return false;
    };
    queue_scope(app, id, principal).await.is_ok()
        && row
            .get("printer")
            .and_then(serde_json::Value::as_str)
            .is_none_or(|id| principal.permits(id))
}
async fn scope(
    app: &Shared,
    uri: &axum::http::Uri,
    json: Option<&serde_json::Value>,
    principal: &Principal,
) -> Result<(), Problem> {
    let path = uri.path();
    // Aggregate stores and project file imports cannot be safely narrowed by a printer id.
    // Refuse these for scoped logins until their complete reports support that scope.
    if path == "/metrics"
        || [
            "/api/v1/projects",
            "/api/v1/results",
            "/api/v1/statistics",
            "/api/v1/spools",
            "/api/v1/care",
            "/api/v1/folders",
            "/api/v1/queue/plan",
            "/api/v1/history/",
        ]
        .iter()
        .any(|prefix| path.starts_with(prefix))
    {
        return Err(hidden());
    }

    let query = Query::<Vec<(String, String)>>::try_from_uri(uri)
        .map_err(|_| hidden())?
        .0;
    for (key, id) in query {
        if key == "printer" && !principal.permits(&id) {
            return Err(hidden());
        }
    }
    if let Some(id) = path.split('/').nth(4).and_then(segment) {
        if path.starts_with("/api/v1/printers/") && !principal.permits(&id) {
            return Err(hidden());
        }
        if path.starts_with("/api/v1/jobs/") {
            job_scope(app, &id, principal).await?;
        }
        if path.starts_with("/api/v1/queue/") && id != "proposals" {
            queue_scope(app, &id, principal).await?;
        }
    }
    if let Some(json) = json {
        if let Some(printer) = json.get("printer").and_then(serde_json::Value::as_str) {
            if !principal.permits(printer) {
                return Err(hidden());
            }
        }
        if let Some(job) = json.get("job").and_then(serde_json::Value::as_str) {
            job_scope(app, job, principal).await?;
        }
        if let Some(target) = json.get("target").and_then(serde_json::Value::as_str) {
            if !principal.permits(target) {
                return Err(hidden());
            }
        }
    }
    Ok(())
}
