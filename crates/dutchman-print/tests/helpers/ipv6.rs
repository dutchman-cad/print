//! IPv6 fixtures use only OS loopback and verify the authority on every request.
#![allow(dead_code)]
pub async fn listener() -> Option<tokio::net::TcpListener> {
    match tokio::net::TcpListener::bind("[::1]:0").await {
        Ok(listener) => Some(listener),
        Err(error) => {
            eprintln!("Skipping IPv6 loopback test: OS cannot bind [::1]: {error}");
            None
        }
    }
}
pub fn check_host(app: axum::Router, listener: &tokio::net::TcpListener) -> axum::Router {
    let address = listener.local_addr().unwrap();
    app.layer(axum::middleware::from_fn(
        move |request: axum::extract::Request, next: axum::middleware::Next| async move {
            if address.is_ipv6() {
                assert_eq!(
                    request.headers().get("host").unwrap().to_str().unwrap(),
                    address.to_string()
                );
            }
            next.run(request).await
        },
    ))
}
