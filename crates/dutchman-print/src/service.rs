//! Bounded service shutdown. Requests retain their printer transports while draining.
//! Shutdown itself sends no machine action.
use crate::backend::Backend;
use std::time::Duration;

/// Longer than the four seconds a confirmed Stop or Cancel has to go out.
const DRAIN: Duration = Duration::from_secs(5);
// Windows console close/logoff/shutdown may force exit before this budget ends.
// Keep the drain budget for confirmed machine actions; it is not an OS guarantee.
const SHUTDOWN_LIMIT: Duration = Duration::from_secs(6);

#[derive(Clone)]
pub(crate) struct Stopping(pub(crate) tokio::sync::watch::Receiver<bool>);

pub async fn serve_until(
    listener: tokio::net::TcpListener,
    app: axum::Router,
    backend: &dyn Backend,
    stop: impl std::future::Future<Output = ()>,
) -> Result<(), std::io::Error> {
    use std::future::IntoFuture as _;
    let (signal, stopped) = tokio::sync::oneshot::channel::<()>();
    let (camera_stop, camera_stopped) = tokio::sync::watch::channel(false);
    let app = app.layer(axum::Extension(Stopping(camera_stopped)));
    let server = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(async {
        let _ = stopped.await;
    })
    .into_future();
    tokio::pin!(server);
    let result = tokio::select! {
        result = &mut server => Some(result),
        () = stop => None,
    };
    camera_stop.send_replace(true);
    let _ = signal.send(());
    // Disconnecting a transport while its command is in flight can lose the
    // reply or force a reconnect. Drain first, then release printer resources.
    // A confirmed Stop or Cancel has four seconds to go out, so draining allows
    // five; both share the six-second shutdown limit.
    let began = tokio::time::Instant::now();
    if result.is_none() {
        let _ = tokio::time::timeout(DRAIN, &mut server).await;
    }
    let left = SHUTDOWN_LIMIT.saturating_sub(began.elapsed());
    let _ = tokio::time::timeout(left, backend.shutdown()).await;
    result.unwrap_or(Ok(()))
}
