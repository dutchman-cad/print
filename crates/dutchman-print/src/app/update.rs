//! Optional app news. This module has no printer handles and never holds an action lock.
use http_body_util::{BodyExt as _, Empty, Limited};
use hyper_util::rt::TokioIo;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const HOST: &str = "api.github.com";
const PATH: &str = "/repos/dutchman-cad/print/releases/latest";
const DAY: u64 = 24 * 60 * 60;
const LIMIT: usize = 256 * 1024;
const WAIT: Duration = Duration::from_secs(10);
const CACHE: &str = "app-update.json";

#[derive(Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Settings {
    pub(crate) check_for_updates: bool,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            check_for_updates: true,
        }
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Status {
    pub(crate) enabled: bool,
    /// Unix seconds of the last attempt, including failed attempts.
    pub(crate) last_checked: Option<u64>,
    /// Only canonical, checked X.Y.Z; never release-supplied text or links.
    pub(crate) latest: Option<String>,
    pub(crate) failed: bool,
}

#[derive(Clone)]
pub(crate) struct Updates(tokio::sync::watch::Sender<Status>);
impl Default for Updates {
    fn default() -> Self {
        Self(tokio::sync::watch::channel(Status::default()).0)
    }
}
impl Updates {
    pub(crate) fn status(&self) -> Status {
        self.0.borrow().clone()
    }
    fn publish(&self, status: Status) {
        self.0.send_replace(status);
    }
}

/// Aborting also drops any HTTP connection driver. Quit never joins an update request.
pub(crate) struct Task(tokio::task::JoinHandle<()>);
impl Task {
    /// Ends the check and waits until it is gone. Its file writes have their own thread.
    pub(crate) async fn stop(mut self) {
        self.0.abort();
        let _ = (&mut self.0).await;
    }
}
impl Drop for Task {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub(crate) fn start(updates: Updates, data: PathBuf, enabled: bool) -> Option<Task> {
    updates.publish(Status {
        enabled,
        ..Default::default()
    });
    enabled.then(|| Task(tokio::spawn(run(updates, data, github))))
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

async fn run<F, R>(updates: Updates, data: PathBuf, fetch: F)
where
    F: Fn() -> R,
    R: std::future::Future<Output = Result<Vec<u8>, ()>>,
{
    let mut status = load(&data, now()).await.unwrap_or(Status {
        enabled: true,
        ..Default::default()
    });
    updates.publish(status.clone());
    // Even a cached check that is almost due waits about a minute after opening.
    tokio::time::sleep(Duration::from_secs(60)).await;
    loop {
        let time = now();
        check(&updates, &data, &mut status, time, &fetch).await;
        let remaining =
            DAY.saturating_sub(time.saturating_sub(status.last_checked.unwrap_or(time)));
        tokio::time::sleep(Duration::from_secs(remaining.max(60))).await;
    }
}

async fn check<F, R>(updates: &Updates, data: &Path, status: &mut Status, time: u64, fetch: &F)
where
    F: Fn() -> R,
    R: std::future::Future<Output = Result<Vec<u8>, ()>>,
{
    if !status.enabled || !due(status, time) {
        return;
    }
    status.last_checked = Some(time);
    status.failed = true;
    // Save before networking: repeated opens, even after a failure, share the daily cap.
    if save(data, status).await.is_ok() {
        if let Ok(Ok(bytes)) = tokio::time::timeout(WAIT, fetch()).await {
            if bytes.len() <= LIMIT {
                if let Ok(latest) = read_release(&bytes, env!("CARGO_PKG_VERSION")) {
                    status.latest = latest;
                    status.failed = false;
                }
            }
        }
        let _ = save(data, status).await;
    }
    updates.publish(status.clone());
}

fn due(status: &Status, time: u64) -> bool {
    status
        .last_checked
        .is_none_or(|checked| time.saturating_sub(checked) >= DAY)
}

// Platform file I/O, like DNS, must not keep Tokio's blocking pool alive at quit.
async fn disk<T: Send + 'static>(operation: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (send, receive) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("update-file".into())
        .spawn(move || {
            let _ = send.send(operation());
        })
        .ok()?;
    receive.await.ok()
}

async fn load(data: &Path, time: u64) -> Option<Status> {
    let path = data.join(CACHE);
    disk(move || {
        use std::io::Read as _;
        let metadata = std::fs::symlink_metadata(&path).ok()?;
        if !metadata.is_file() || metadata.len() > 1024 {
            return None;
        }
        let mut bytes = Vec::new();
        std::fs::File::open(path)
            .ok()?
            .take(1025)
            .read_to_end(&mut bytes)
            .ok()?;
        let mut status: Status = serde_json::from_slice(&bytes).ok()?;
        let checked = status.last_checked?;
        if bytes.len() > 1024 || checked > time || !status.enabled {
            return None;
        }
        if let Some(latest) = &status.latest {
            let version = Version::parse(latest)?;
            if !version.newer_than(env!("CARGO_PKG_VERSION")) {
                status.latest = None;
            }
        }
        Some(status)
    })
    .await
    .flatten()
}

async fn save(data: &Path, status: &Status) -> Result<(), ()> {
    let path = data.join(CACHE);
    let staged = data.join("app-update.new");
    let bytes = serde_json::to_vec(status).map_err(|_| ())?;
    disk(move || {
        use std::io::Write as _;
        // Refuse special files and links. The app owns this already-private directory.
        for file in [&path, &staged] {
            if let Ok(metadata) = std::fs::symlink_metadata(file) {
                if !metadata.is_file() {
                    return Err(());
                }
            }
        }
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        let mut file = options.open(&staged).map_err(|_| ())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            file.set_permissions(std::fs::Permissions::from_mode(0o600))
                .map_err(|_| ())?;
        }
        file.write_all(&bytes).map_err(|_| ())?;
        file.sync_all().map_err(|_| ())?;
        drop(file);
        // A quit during result saving leaves the already-saved attempt intact. Never
        // truncate that timestamp: the next opener must still honor the daily cap.
        std::fs::rename(staged, path).map_err(|_| ())
    })
    .await
    .ok_or(())?
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Version(u64, u64, u64);
impl Version {
    fn parse(text: &str) -> Option<Self> {
        if text.len() > 62 {
            return None;
        }
        let mut parts = text.split('.');
        let mut number = || {
            let text = parts.next()?;
            if text.is_empty()
                || (text.len() > 1 && text.starts_with('0'))
                || !text.bytes().all(|b| b.is_ascii_digit())
            {
                return None;
            }
            text.parse().ok()
        };
        let version = Self(number()?, number()?, number()?);
        parts.next().is_none().then_some(version)
    }
    fn newer_than(&self, current: &str) -> bool {
        let (base, candidate) = current
            .split_once("-rc.")
            .map_or((current, false), |(base, n)| {
                (base, !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
            });
        Self::parse(base).is_some_and(|version| self > &version || (candidate && self == &version))
    }
}

/// A newer stable version, or none. An answer that cannot be read is an error, not "no news".
fn read_release(bytes: &[u8], current: &str) -> Result<Option<String>, ()> {
    #[derive(Deserialize)]
    struct Release {
        tag_name: String,
        draft: bool,
        prerelease: bool,
    }
    let release: Release = serde_json::from_slice(bytes).map_err(|_| ())?;
    if release.draft || release.prerelease {
        return Ok(None);
    }
    let text = release.tag_name.strip_prefix('v').ok_or(())?;
    let version = Version::parse(text).ok_or(())?;
    Ok(version.newer_than(current).then(|| text.to_owned()))
}

async fn github() -> Result<Vec<u8>, ()> {
    // System trust loading and DNS may block in platform code. A detached thread, unlike
    // Tokio's blocking pool, cannot keep the runtime waiting during quit. Its result is
    // bounded by the same ten-second request deadline, and it is never joined.
    let (send, receive) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("update-address".into())
        .spawn(move || {
            let prepare = || {
                use std::net::ToSocketAddrs as _;
                let addresses: Vec<_> = (HOST, 443)
                    .to_socket_addrs()
                    .map_err(|_| ())?
                    .take(16)
                    .collect();
                let mut roots = rustls::RootCertStore::empty();
                for cert in rustls_native_certs::load_native_certs().certs {
                    // One odd certificate on the computer must not end all checks.
                    let _ = roots.add(cert);
                }
                let tls = rustls::ClientConfig::builder_with_provider(crate::tls_provider())
                    .with_safe_default_protocol_versions()
                    .map_err(|_| ())?
                    .with_root_certificates(roots)
                    .with_no_client_auth();
                Ok::<_, ()>((addresses, tls))
            };
            let _ = send.send(prepare());
        })
        .map_err(|_| ())?;
    let (addresses, tls) = receive.await.map_err(|_| ())??;
    let socket = tokio::net::TcpStream::connect(addresses.as_slice())
        .await
        .map_err(|_| ())?;
    let name = rustls::pki_types::ServerName::try_from(HOST).map_err(|_| ())?;
    let stream = tokio_rustls::TlsConnector::from(Arc::new(tls))
        .connect(name, socket)
        .await
        .map_err(|_| ())?;
    request(stream).await
}

/// Shared with loopback-only tests. The production address and Host are never configurable.
async fn request<S>(stream: S) -> Result<Vec<u8>, ()>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let (mut sender, connection) = hyper::client::conn::http1::Builder::new()
        .max_buf_size(16 * 1024)
        .handshake(TokioIo::new(stream))
        .await
        .map_err(|_| ())?;
    let _driver = Task(tokio::spawn(async move {
        let _ = connection.await;
    }));
    let request = hyper::Request::builder()
        .uri(PATH)
        .header("Host", HOST)
        .header("User-Agent", "dutchman-print")
        .header("Accept", "application/json")
        .body(Empty::<hyper::body::Bytes>::new())
        .map_err(|_| ())?;
    let response = sender.send_request(request).await.map_err(|_| ())?;
    // No redirect, retry, cookies, proxy credentials, or server-supplied URLs.
    if response.status() != hyper::StatusCode::OK {
        return Err(());
    }
    Limited::new(response.into_body(), LIMIT)
        .collect()
        .await
        .map(|body| body.to_bytes().to_vec())
        .map_err(|_| ())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tower::ServiceExt as _;

    fn news(bytes: &[u8], current: &str) -> Option<String> {
        read_release(bytes, current).ok().flatten()
    }

    fn release(tag: &str) -> Vec<u8> {
        serde_json::to_vec(&serde_json::json!({
            "tag_name": tag, "draft": false, "prerelease": false,
            "html_url": "https://hostile.invalid", "body": "Untrusted release prose"
        }))
        .unwrap()
    }

    #[test]
    fn only_new_plain_stable_versions_are_news() {
        for (tag, expected) in [
            ("v1.2.4", Some("1.2.4")),
            ("v2.0.0", Some("2.0.0")),
            ("v1.2.3", None),
            ("v1.2.2", None),
            ("v1.2.4-rc.1", None),
            ("v01.2.4", None),
            ("v1.2", None),
            ("v1.2.4\n", None),
            ("v+1.2.4", None),
            ("v1.2.4<script>", None),
            ("v1.2.4/../../hostile", None),
            ("v18446744073709551616.0.0", None),
        ] {
            assert_eq!(news(&release(tag), "1.2.3").as_deref(), expected, "{tag}");
        }
        assert_eq!(
            news(&release("v1.2.3"), "1.2.3-rc.9").as_deref(),
            Some("1.2.3")
        );
        assert_eq!(news(&release("v1.2.2"), "1.2.3-rc.1"), None);
        for flag in ["draft", "prerelease"] {
            let mut body: serde_json::Value = serde_json::from_slice(&release("v2.0.0")).unwrap();
            body[flag] = true.into();
            assert_eq!(news(&serde_json::to_vec(&body).unwrap(), "1.2.3"), None);
        }
        for junk in [
            b"not json".as_slice(),
            b"{}",
            b"null",
            b"{\"tag_name\":\"v2.0.0\"}",
        ] {
            assert!(read_release(junk, "1.2.3").is_err());
        }
        assert!(read_release(&release("v1.2.4<script>"), "1.2.3").is_err());
        assert_eq!(read_release(&release("v1.2.3"), "1.2.3"), Ok(None));
    }

    #[tokio::test]
    async fn an_unreadable_answer_is_a_failed_check_and_keeps_known_news() {
        let root = tempfile::tempdir().unwrap();
        let updates = Updates::default();
        let mut status = Status {
            enabled: true,
            latest: Some("99.0.0".into()),
            ..Default::default()
        };
        check(&updates, root.path(), &mut status, now(), &|| async {
            Ok(b"<html>Please sign in to this network</html>".to_vec())
        })
        .await;
        assert!(updates.status().failed);
        assert_eq!(updates.status().latest.as_deref(), Some("99.0.0"));
    }

    // A synthetic HTTP peer. The production request path, headers, limits and redirect
    // policy are exercised without DNS, GitHub, a printer, or a configured service.
    async fn peer(response: Vec<u8>, delay: Duration) -> (Result<Vec<u8>, ()>, String) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut bytes = Vec::new();
            while !bytes.ends_with(b"\r\n\r\n") && bytes.len() < 4096 {
                bytes.push(socket.read_u8().await.unwrap());
            }
            tokio::time::sleep(delay).await;
            let _ = socket.write_all(&response).await;
            String::from_utf8(bytes).unwrap()
        });
        let socket = tokio::net::TcpStream::connect(address).await.unwrap();
        let wait = if delay.is_zero() {
            Duration::from_secs(2)
        } else {
            Duration::from_millis(50)
        };
        let result = tokio::time::timeout(wait, request(socket))
            .await
            .unwrap_or(Err(()));
        (result, server.await.unwrap())
    }

    #[tokio::test]
    async fn http_is_bounded_and_sends_only_fixed_public_headers() {
        let body = release("v99.0.0");
        let response = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len())
            .into_bytes()
            .into_iter()
            .chain(body.clone())
            .collect();
        let (result, headers) = peer(response, Duration::ZERO).await;
        assert_eq!(result.unwrap(), body);
        assert_eq!(
            headers.to_ascii_lowercase(),
            format!(
                "get {PATH} http/1.1\r\nhost: {HOST}\r\nuser-agent: dutchman-print\r\naccept: application/json\r\n\r\n"
            )
        );
        let oversized = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{}",
            LIMIT + 1,
            "x".repeat(LIMIT + 1)
        );
        assert!(peer(oversized.into_bytes(), Duration::ZERO)
            .await
            .0
            .is_err());
        let redirect = concat!(
            "HTTP/1.1 302 Found\r\n",
            "Location: https://hostile.invalid/private\r\n",
            "Content-Length: 0\r\n\r\n"
        )
        .as_bytes()
        .to_vec();
        assert!(peer(redirect, Duration::ZERO).await.0.is_err());
        assert!(peer(
            b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n".to_vec(),
            Duration::from_millis(100)
        )
        .await
        .0
        .is_err());
    }

    #[tokio::test]
    async fn cache_limits_reopens_including_failed_attempts_and_ignores_damage() {
        let root = tempfile::tempdir().unwrap();
        let time = now();
        for failed in [false, true] {
            let status = Status {
                enabled: true,
                last_checked: Some(time),
                latest: Some("99.0.0".into()),
                failed,
            };
            save(root.path(), &status).await.unwrap();
            for _ in 0..10 {
                let saved = load(root.path(), time + 100).await.unwrap();
                assert!(!due(&saved, time + DAY - 1));
                assert!(due(&saved, time + DAY));
                assert_eq!(saved.latest.as_deref(), Some("99.0.0"));
                assert_eq!(saved.failed, failed);
            }
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(
                std::fs::metadata(root.path().join(CACHE))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
        for bytes in [
            b"damaged".to_vec(),
            vec![b' '; 1025],
            serde_json::to_vec(&Status {
                enabled: true,
                last_checked: Some(time),
                latest: Some("99.0.0<script>".into()),
                failed: false,
            })
            .unwrap(),
        ] {
            tokio::fs::write(root.path().join(CACHE), bytes)
                .await
                .unwrap();
            assert!(load(root.path(), time).await.is_none());
        }
    }

    #[tokio::test]
    async fn actual_attempts_are_daily_even_across_reopens_and_failures() {
        let root = tempfile::tempdir().unwrap();
        let updates = Updates::default();
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let fetch = || async {
            calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Err(())
        };
        let time = now();
        let mut status = Status {
            enabled: true,
            ..Default::default()
        };
        check(&updates, root.path(), &mut status, time, &fetch).await;
        for _ in 0..10 {
            status = load(root.path(), time + 60).await.unwrap();
            check(&updates, root.path(), &mut status, time + 60, &fetch).await;
        }
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        check(&updates, root.path(), &mut status, time + DAY, &fetch).await;
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
        status.enabled = false;
        check(&updates, root.path(), &mut status, time + 2 * DAY, &fetch).await;
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert!(status.failed);
    }

    #[tokio::test]
    async fn cannot_save_attempt_means_no_request_and_a_quiet_failure() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join(CACHE)).unwrap();
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let updates = Updates::default();
        let mut status = Status {
            enabled: true,
            ..Default::default()
        };
        check(&updates, root.path(), &mut status, now(), &|| async {
            calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(release("v99.0.0"))
        })
        .await;
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert!(updates.status().failed);
    }

    #[tokio::test(start_paused = true)]
    async fn first_check_waits_a_minute_and_hanging_fetch_has_ten_seconds() {
        let root = tempfile::tempdir().unwrap();
        let updates = Updates::default();
        let opened = tokio::time::Instant::now();
        let mut changed = updates.0.subscribe();
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = calls.clone();
        let finished = updates.clone();
        let data = root.path().to_path_buf();
        let _task = Task(tokio::spawn(run(finished, data, move || {
            count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            async { std::future::pending::<Result<Vec<u8>, ()>>().await }
        })));
        changed.changed().await.unwrap(); // Cache loaded; the initial wait starts here.
        tokio::time::advance(Duration::from_secs(59)).await;
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0);
        // changed waits through the remaining initial delay, file save, and bounded check.
        changed.changed().await.unwrap();
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(updates.status().failed);
        assert!(updates.status().last_checked.is_some());
        let elapsed = tokio::time::Instant::now() - opened;
        assert!(elapsed >= Duration::from_secs(70));
        assert!(elapsed < Duration::from_secs(71));
    }

    #[test]
    fn app_config_defaults_on_and_refuses_unknown_fields_and_types() {
        for (table, enabled) in [
            ("", true),
            ("\n[app]\n", true),
            ("\n[app]\ncheck_for_updates=false\n", false),
        ] {
            let config = crate::config::Config::from_text(
                &format!("{}{table}", super::super::files::DEMO),
                None,
            )
            .unwrap();
            assert_eq!(config.server.app.check_for_updates, enabled);
        }
        for table in [
            "[app]\ncheck_for_updates='false'",
            "[app]\nunknown=true",
            "app=false",
            "[server]\napp=false",
        ] {
            assert!(crate::config::Config::from_text(
                &format!("{table}\n{}", super::super::files::DEMO),
                None
            )
            .is_err());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn disabled_does_not_read_cache_or_spawn_a_request() {
        let root = tempfile::tempdir().unwrap();
        let updates = Updates::default();
        assert!(start(updates.clone(), root.path().into(), false).is_none());
        tokio::time::advance(Duration::from_secs(2 * DAY)).await;
        assert!(!updates.status().enabled);
        assert!(!root.path().join(CACHE).exists());
    }

    fn router(data: PathBuf, session: Option<Arc<super::super::Session>>) -> axum::Router {
        let config = toml::from_str(super::super::files::DEMO).unwrap();
        let backend = Arc::new(
            crate::simulated::Simulated::new(config, Arc::new(crate::simulated::WallClock))
                .unwrap(),
        );
        let mut settings = crate::ServerConfig {
            app: session,
            ..Default::default()
        };
        settings.storage.data_dir = data;
        crate::router(backend, settings)
    }

    fn get(path: &str) -> hyper::Request<axum::body::Body> {
        hyper::Request::builder()
            .uri(path)
            .header("Host", "127.0.0.1:8730")
            .body(axum::body::Body::empty())
            .unwrap()
    }

    #[tokio::test]
    async fn hanging_check_never_delays_page_status_or_quit_and_is_aborted() {
        let root = tempfile::tempdir().unwrap();
        let (session, receiver) = super::super::Session::new(None, "a".repeat(32));
        let started = Arc::new(tokio::sync::Notify::new());
        let entered = started.clone();
        let held = Arc::new(tokio::sync::Notify::new());
        struct OnDrop(Arc<tokio::sync::Notify>);
        impl Drop for OnDrop {
            fn drop(&mut self) {
                self.0.notify_one();
            }
        }
        let held_in_check = held.clone();
        let updates = session.updates.clone();
        let data = root.path().to_path_buf();
        let check = Task(tokio::spawn(async move {
            let mut status = Status {
                enabled: true,
                ..Default::default()
            };
            check(&updates, &data, &mut status, now(), &|| async {
                let _guard = OnDrop(held_in_check.clone());
                entered.notify_one();
                std::future::pending::<Result<Vec<u8>, ()>>().await
            })
            .await;
        }));
        tokio::time::timeout(Duration::from_secs(1), started.notified())
            .await
            .unwrap();
        let app = router(root.path().join("data"), Some(session));
        for path in ["/farm", "/app/update"] {
            let response =
                tokio::time::timeout(Duration::from_millis(250), app.clone().oneshot(get(path)))
                    .await
                    .unwrap()
                    .unwrap();
            assert_eq!(response.status(), hyper::StatusCode::OK);
        }
        let request = hyper::Request::builder()
            .method("POST")
            .uri("/app/quit")
            .header("Host", "127.0.0.1:8730")
            .header("X-Dutchman-Print-App", "quit")
            .body(axum::body::Body::empty())
            .unwrap();
        assert_eq!(
            tokio::time::timeout(Duration::from_millis(250), app.oneshot(request))
                .await
                .unwrap()
                .unwrap()
                .status(),
            hyper::StatusCode::OK
        );
        assert!(*receiver.borrow());
        drop(check);
        tokio::time::timeout(Duration::from_millis(250), held.notified())
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn serve_has_no_update_routes_or_update_script() {
        let root = tempfile::tempdir().unwrap();
        let app = router(root.path().join("data"), None);
        for path in ["/app/update", "/update.js", "/farm"] {
            let response = app.clone().oneshot(get(path)).await.unwrap();
            let expected = if path == "/farm" {
                hyper::StatusCode::OK
            } else {
                hyper::StatusCode::NOT_FOUND
            };
            assert_eq!(response.status(), expected);
            let body = axum::body::to_bytes(response.into_body(), 64 * 1024)
                .await
                .unwrap();
            assert!(!String::from_utf8_lossy(&body).contains("update.js"));
        }
        assert!(!root.path().join("data").join(CACHE).exists());
    }
}
