//! Read-only, bounded camera transport. No camera observation authorizes a machine action.
use axum::body::Bytes;
use axum::http::{header, Request, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use http_body_util::{BodyExt as _, Full};
use hyper_util::rt::TokioIo;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::time::Instant;

mod framing;
const LIMIT: usize = 8 << 20;
const TIMEOUT: Duration = Duration::from_secs(5);
/// An older picture could show a bed that has changed since, so it is not handed out.
const OLDEST: Duration = Duration::from_secs(30);
const CONFIG_ERROR: &str = "Set camera_url to an http or https picture URL without credentials or a fragment, camera_rotate to 0, 90, 180, or 270, and both camera_user and camera_password for Basic authentication.";
const UNAVAILABLE: &str = "Camera picture is unavailable. Check the camera address, credentials, and connection, then try again.";

fn uri(config: &crate::config::Printer) -> Result<Uri, String> {
    let value = config.camera_url.as_deref().ok_or(CONFIG_ERROR)?;
    let uri: Uri = value.parse().map_err(|_| CONFIG_ERROR)?;
    if value.len() > 4096
        || value.contains(['#', '\\'])
        || !matches!(uri.scheme_str(), Some("http" | "https"))
        || uri.host().is_none()
        || uri.authority().is_none_or(|a| a.as_str().contains('@'))
        || uri.authority().is_some_and(|a| {
            let suffix = a.as_str().strip_prefix(a.host()).unwrap_or_default();
            !suffix.is_empty()
                && suffix
                    .strip_prefix(':')
                    .and_then(|p| p.parse::<u16>().ok())
                    .is_none_or(|p| p == 0)
        })
    {
        return Err(CONFIG_ERROR.into());
    }
    Ok(uri)
}
/// Validate without connecting or putting private values in a diagnostic.
pub fn validate(config: &crate::config::Printer) -> Result<(), String> {
    if !matches!(config.camera_rotate, 0 | 90 | 180 | 270)
        || config.camera_user.is_some() != config.camera_password.is_some()
        || config.camera_user.as_ref().is_some_and(|s| {
            s.is_empty() || s.len() > 1024 || s.contains(':') || s.chars().any(char::is_control)
        })
        || config
            .camera_password
            .as_ref()
            .is_some_and(|s| s.len() > 1024 || s.chars().any(char::is_control))
    {
        return Err(CONFIG_ERROR.into());
    }
    if config.camera_url.is_none() {
        return if config.camera_user.is_some() || config.camera_rotate != 0 {
            Err(CONFIG_ERROR.into())
        } else {
            Ok(())
        };
    }
    let _ = uri(config)?;
    // Apply the same CONNECT policy to the actual camera destination, not the printer URL.
    let mut transport = config.clone();
    transport.url.clone_from(&config.camera_url);
    if config.kind.as_deref() == Some("prusalink") {
        crate::proxy::validate_prusalink(&transport)
    } else {
        crate::proxy::validate(&transport)
    }
}

#[derive(Clone)]
pub struct Picture {
    pub bytes: Bytes,
    pub content_type: &'static str,
    pub rotate: u16,
    captured: Instant,
}
impl Picture {
    pub fn age_ms(&self) -> u128 {
        self.captured.elapsed().as_millis()
    }
}
impl IntoResponse for Picture {
    fn into_response(self) -> Response {
        let age = self.age_ms().to_string();
        (
            [
                (header::CONTENT_TYPE, self.content_type.to_owned()),
                (header::CACHE_CONTROL, "no-store".into()),
                (header::HeaderName::from_static("x-camera-age-ms"), age),
                (
                    header::HeaderName::from_static("x-camera-rotate"),
                    self.rotate.to_string(),
                ),
            ],
            self.bytes,
        )
            .into_response()
    }
}
#[derive(Default)]
struct Cache {
    picture: Option<Picture>,
    attempted: Option<Instant>,
    fetching: bool,
}
struct Camera {
    config: crate::config::Printer,
    cache: Mutex<Cache>,
}
impl Camera {
    /// The last picture, unless it is too old to stand for what the camera sees now.
    fn recent(cache: &Cache) -> Option<Picture> {
        cache
            .picture
            .clone()
            .filter(|picture| picture.captured.elapsed() <= OLDEST)
    }
    fn cache(&self) -> MutexGuard<'_, Cache> {
        self.cache.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
/// In-memory only: a damaged or missing saved file cannot disable printer controls.
#[derive(Clone, Default)]
pub struct Cameras(Arc<HashMap<String, Camera>>);
impl Cameras {
    pub fn new(config: &crate::config::Config) -> Self {
        Self(Arc::new(
            config
                .printers
                .iter()
                .take(crate::config::MAX_PRINTERS)
                .filter(|p| p.camera_url.is_some())
                .map(|p| {
                    (
                        p.id.clone(),
                        Camera {
                            config: p.clone(),
                            cache: Mutex::new(Cache::default()),
                        },
                    )
                })
                .collect(),
        ))
    }
    pub async fn picture(&self, id: &str) -> Result<Picture, (StatusCode, &'static str)> {
        let camera = self.0.get(id).ok_or((
            StatusCode::NOT_FOUND,
            "Camera is not configured. Set camera_url for this printer.",
        ))?;
        {
            let mut cache = camera.cache();
            if cache.fetching
                || cache
                    .attempted
                    .is_some_and(|t| t.elapsed() < Duration::from_secs(1))
            {
                return Camera::recent(&cache).ok_or((
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Camera picture is not ready. Try again in one second.",
                ));
            }
            cache.fetching = true;
            cache.attempted = Some(Instant::now());
        }
        // Cancellation, client disconnect, and shutdown release the slot too.
        struct Fetching<'a>(&'a Camera);
        impl Drop for Fetching<'_> {
            fn drop(&mut self) {
                self.0.cache().fetching = false;
            }
        }
        let _fetching = Fetching(camera);
        let result = tokio::time::timeout(TIMEOUT, fetch(&camera.config)).await;
        let mut cache = camera.cache();
        match result {
            Ok(Ok(picture)) => {
                cache.picture = Some(picture.clone());
                Ok(picture)
            }
            _ => Camera::recent(&cache).ok_or((StatusCode::SERVICE_UNAVAILABLE, UNAVAILABLE)),
        }
    }
}

async fn fetch(config: &crate::config::Printer) -> Result<Picture, ()> {
    validate(config).map_err(|_| ())?;
    let uri = uri(config).map_err(|_| ())?;
    let socket = crate::proxy::connect(config, &uri).await.map_err(|_| ())?;
    let stream: crate::proxy::Tunnel = if uri.scheme_str() == Some("https") {
        // Native trust loading can touch disk; keep it off the async control workers.
        let tls = tokio::task::spawn_blocking(|| {
            let mut roots = rustls::RootCertStore::empty();
            for cert in rustls_native_certs::load_native_certs().certs {
                roots.add(cert).map_err(|_| ())?;
            }
            if roots.is_empty() {
                return Err(());
            }
            let tls = rustls::ClientConfig::builder_with_provider(crate::tls_provider())
                .with_safe_default_protocol_versions()
                .map_err(|_| ())?
                .with_root_certificates(roots)
                .with_no_client_auth();
            Ok(Arc::new(tls))
        })
        .await
        .map_err(|_| ())??;
        let host = crate::http_host(&uri).ok_or(())?;
        let name = rustls::pki_types::ServerName::try_from(host.to_owned()).map_err(|_| ())?;
        Box::new(
            tokio_rustls::TlsConnector::from(tls)
                .connect(name, socket)
                .await
                .map_err(|_| ())?,
        )
    } else {
        socket
    };
    let (mut sender, connection) = hyper::client::conn::http1::Builder::new()
        .max_buf_size(16 << 10)
        .handshake(TokioIo::new(stream))
        .await
        .map_err(|_| ())?;
    struct Driver(tokio::task::JoinHandle<()>);
    impl Drop for Driver {
        fn drop(&mut self) {
            self.0.abort();
        }
    }
    let _driver = Driver(tokio::spawn(async move {
        let _ = connection.await;
    }));
    let mut request = Request::builder()
        .method("GET")
        .uri(uri.path_and_query().map_or("/", |p| p.as_str()))
        .header(header::HOST, uri.authority().ok_or(())?.as_str())
        .header(
            header::ACCEPT,
            "image/jpeg, image/png, multipart/x-mixed-replace",
        )
        .header(header::CONNECTION, "close");
    if let (Some(user), Some(password)) = (&config.camera_user, &config.camera_password) {
        request = request.header(
            header::AUTHORIZATION,
            format!(
                "Basic {}",
                base64::engine::general_purpose::STANDARD.encode(format!("{user}:{password}"))
            ),
        );
    }
    let response = sender
        .send_request(request.body(Full::new(Bytes::new())).map_err(|_| ())?)
        .await
        .map_err(|_| ())?;
    // No redirects, even on the same host. Never forward credentials to a Location.
    if response.status() != StatusCode::OK {
        return Err(());
    }
    let mut body = response.into_body();
    let mut data = Vec::new();
    let mut parser = framing::Parser::new();
    while let Some(frame) = body.frame().await {
        let frame = frame.map_err(|_| ())?;
        let Ok(bytes) = frame.into_data() else {
            continue;
        };
        if bytes.len() > LIMIT.saturating_sub(data.len()) {
            return Err(());
        }
        data.extend_from_slice(&bytes);
        if let Some((range, content_type)) = parser.picture(&data)? {
            return Ok(Picture {
                bytes: Bytes::copy_from_slice(data.get(range).ok_or(())?),
                content_type,
                rotate: config.camera_rotate,
                captured: Instant::now(),
            });
        }
    }
    Err(())
}

/// Save privately. Without force, create_new also protects against races and symlinks.
pub async fn run(
    config: &crate::config::Config,
    id: &str,
    output: &Path,
    force: bool,
) -> Result<(), String> {
    let picture = Cameras::new(config)
        .picture(id)
        .await
        .map_err(|(_, message)| message.to_owned())?;
    let output = output.to_owned();
    tokio::task::spawn_blocking(move || save(&output, &picture.bytes, force))
        .await
        .map_err(|_| "Cannot save the camera picture. Check the output folder.".to_owned())?
}
fn save(output: &Path, bytes: &[u8], force: bool) -> Result<(), String> {
    use std::io::Write as _;
    if bytes.len() > LIMIT {
        return Err(UNAVAILABLE.into());
    }
    // Force replaces the directory entry, never follows a link or truncates a hard-linked file.
    let temporary = output.with_extension(format!("camera-{}", crate::new_job_id()?));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options
        .open(&temporary)
        .map_err(|_| "Cannot create a private camera picture. Choose a writable output folder.")?;
    let result = (|| {
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        if force {
            std::fs::rename(&temporary, output)
        } else {
            std::fs::hard_link(&temporary, output)
        }
    })();
    let _ = std::fs::remove_file(&temporary);
    result.map_err(|_| {
        "Cannot save the camera picture. Choose a new output file or use --force to replace it."
            .into()
    })
}

pub(crate) fn is_request(request: &axum::extract::Request) -> bool {
    matches!(
        *request.method(),
        axum::http::Method::GET | axum::http::Method::HEAD
    ) && request.uri().path().starts_with("/api/v1/printers/")
        && request.uri().path().ends_with("/camera")
}
pub(crate) async fn route(
    axum::Extension(cameras): axum::Extension<Cameras>,
    axum::extract::Path(id): axum::extract::Path<String>,
    stopping: Option<axum::Extension<crate::service::Stopping>>,
) -> Response {
    let stopped = async move {
        match stopping {
            Some(axum::Extension(crate::service::Stopping(mut receiver))) => {
                let already_stopped = *receiver.borrow();
                if !already_stopped {
                    let _ = receiver.changed().await;
                }
            }
            None => std::future::pending::<()>().await,
        }
    };
    tokio::select! {
        picture = cameras.picture(&id) => picture.into_response(),
        () = stopped => (StatusCode::SERVICE_UNAVAILABLE, "Camera read stopped because the service is shutting down.").into_response(),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    #[tokio::test(start_paused = true)]
    async fn an_old_picture_is_not_handed_out() {
        let cache = Cache {
            picture: Some(Picture {
                bytes: Bytes::from_static(b"picture"),
                content_type: "image/png",
                rotate: 0,
                captured: Instant::now(),
            }),
            ..Cache::default()
        };
        tokio::time::advance(OLDEST).await;
        assert!(Camera::recent(&cache).is_some());
        tokio::time::advance(Duration::from_millis(1)).await;
        assert!(Camera::recent(&cache).is_none());
    }
}
