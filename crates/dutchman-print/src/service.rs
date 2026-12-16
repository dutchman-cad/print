//! Bounded service shutdown. Requests retain their printer transports while draining.
//! Shutdown itself sends no machine action.
use crate::backend::Backend;
use std::time::Duration;

pub async fn serve_until(
    listener: tokio::net::TcpListener,
    app: axum::Router,
    backend: &dyn Backend,
    stop: impl std::future::Future<Output = ()>,
) -> Result<(), std::io::Error> {
    use std::future::IntoFuture as _;
    let (signal, stopped) = tokio::sync::oneshot::channel::<()>();
    let server = axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = stopped.await;
        })
        .into_future();
    tokio::pin!(server);
    let mut result = tokio::select! {
        result = &mut server => Some(result),
        () = stop => None,
    };
    // Keep accepting during the initial shutdown window. In particular a client
    // may need a fresh connection to obtain confirmation before sending Stop.
    if result.is_none() {
        tokio::select! {
            finished = &mut server => { result = Some(finished); },
            () = tokio::time::sleep(Duration::from_secs(1)) => {},
        }
    }
    let _ = signal.send(());
    // Disconnecting a transport while its command is in flight can lose the
    // reply or force a reconnect. Drain first, then release printer resources.
    if result.is_none() {
        let _ = tokio::time::timeout(Duration::from_secs(2), &mut server).await;
    }
    let _ = tokio::time::timeout(Duration::from_secs(3), backend.shutdown()).await;
    result.unwrap_or(Ok(()))
}
