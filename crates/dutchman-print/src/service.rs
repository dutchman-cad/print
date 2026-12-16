//! Bounded service shutdown without completing pending machine actions.
use crate::backend::Backend;
use axum::response::IntoResponse as _;
use std::time::Duration;

pub async fn serve_until(
    listener: tokio::net::TcpListener,
    app: axum::Router,
    backend: &dyn Backend,
    stop: impl std::future::Future<Output = ()>,
) -> Result<(), std::io::Error> {
    use std::future::IntoFuture as _;
    let (cancel, _) = tokio::sync::watch::channel(false);
    let app = app.layer(axum::middleware::from_fn({
        let cancel = cancel.clone();
        move |request: axum::extract::Request, next: axum::middleware::Next| {
            let mut cancelled = cancel.subscribe();
            async move {
                if *cancelled.borrow() {
                    return axum::http::StatusCode::SERVICE_UNAVAILABLE.into_response();
                }
                tokio::select! {
                    biased;
                    _ = cancelled.changed() => axum::http::StatusCode::SERVICE_UNAVAILABLE.into_response(),
                    response = next.run(request) => response,
                }
            }
        }
    }));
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
    cancel.send_replace(true);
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
