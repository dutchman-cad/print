//! A response body that optionally yields a prefix and then never completes.
use axum::body::{Body, Bytes};
use axum::response::Response;
pub fn response(partial: bool) -> Response {
    struct Stalled(bool);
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
                std::task::Poll::Pending
            }
        }
    }
    Response::builder()
        .header("content-length", "4")
        .body(Body::new(Stalled(partial)))
        .unwrap()
}
