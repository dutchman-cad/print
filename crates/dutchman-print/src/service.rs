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
    let (shutdown, receiver) = tokio::sync::watch::channel(false);
    let app = app.layer(axum::middleware::from_fn(
        move |request, next: axum::middleware::Next| {
            let receiver = receiver.clone();
            async move {
                crate::stop_deadline::SHUTDOWN
                    .scope(receiver, next.run(request))
                    .await
            }
        },
    ));
    let (signal, stopped) = tokio::sync::oneshot::channel::<()>();
    let server = axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = stopped.await;
        })
        .into_future();
    tokio::pin!(server);
    let result = tokio::select! {
        result = &mut server => Some(result),
        () = stop => None,
    };
    let _ = shutdown.send(true);
    let _ = signal.send(());
    // Disconnecting a transport while its command is in flight can lose the
    // reply or force a reconnect. Drain first, then release printer resources.
    // Both share the three-second shutdown limit.
    let began = tokio::time::Instant::now();
    if result.is_none() {
        let _ = tokio::time::timeout(Duration::from_secs(2), &mut server).await;
    }
    let left = Duration::from_secs(3).saturating_sub(began.elapsed());
    let _ = tokio::time::timeout(left, backend.shutdown()).await;
    result.unwrap_or(Ok(()))
}
