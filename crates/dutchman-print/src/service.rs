//! Bounded service shutdown. Requests already being answered, above all Stop and Cancel,
//! keep the shared deadline to finish; shutdown itself sends no machine action.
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
    let result = tokio::select! {
        result = &mut server => Some(result),
        () = stop => None,
    };
    let _ = signal.send(());
    // Durable start attempts and existing job/safety checkpoints remain intact.
    // Drain HTTP requests alongside disconnects, sharing one overall deadline.
    let _ = tokio::time::timeout(Duration::from_secs(3), async {
        tokio::join!(
            async {
                let _ = tokio::time::timeout(Duration::from_secs(3), backend.shutdown()).await;
            },
            async {
                if result.is_none() {
                    let _ = (&mut server).await;
                }
            }
        );
    })
    .await;
    result.unwrap_or(Ok(()))
}
