//! Wait for synthetic peer progress without adding a fixed delay per observation.
pub async fn until<F, Fut>(what: &str, mut check: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        let mut immediate = 32;
        while !check().await {
            if immediate > 0 {
                immediate -= 1;
                tokio::task::yield_now().await;
            } else {
                // Long reconnect and freshness waits must not spin on a busy runner.
                tokio::time::sleep(std::time::Duration::from_millis(1)).await;
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
}

#[cfg(test)]
mod tests {
    #[tokio::test(start_paused = true)]
    async fn readiness_adds_no_clock_delay() {
        let start = tokio::time::Instant::now();
        let mut observations = 0;
        super::until("third observation", || {
            observations += 1;
            std::future::ready(observations == 3)
        })
        .await;
        assert_eq!(observations, 3);
        assert_eq!(start.elapsed(), std::time::Duration::ZERO);
    }
}
