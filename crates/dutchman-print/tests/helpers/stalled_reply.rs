//! A response body that optionally yields a prefix and then never completes.
use axum::body::{Body, Bytes};
use axum::response::Response;
#[allow(dead_code)]
pub fn response(partial: bool) -> Response {
    response_signaled(partial, None)
}

pub fn response_signaled(
    partial: bool,
    signal: Option<std::sync::Arc<tokio::sync::Notify>>,
) -> Response {
    struct Stalled(bool, Option<std::sync::Arc<tokio::sync::Notify>>);
    impl hyper::body::Body for Stalled {
        type Data = Bytes;
        type Error = std::io::Error;
        fn poll_frame(
            mut self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Option<Result<hyper::body::Frame<Bytes>, Self::Error>>> {
            if self.0 {
                self.0 = false;
                std::task::Poll::Ready(Some(Ok(hyper::body::Frame::data(Bytes::from_static(b"{")))))
            } else {
                if let Some(signal) = self.1.take() {
                    signal.notify_one();
                }
                std::task::Poll::Pending
            }
        }
    }
    Response::builder()
        .header("content-length", "4")
        .body(Body::new(Stalled(partial, signal)))
        .unwrap()
}
