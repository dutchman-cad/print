//! Hold protocol deadlines still while real loopback I/O proves independence.
//! A runnable task prevents Tokio's paused clock from automatically advancing.
//! After a generous real-time watchdog, allow deadlines to advance so a broken
//! test still fails instead of hanging forever.
pub struct FrozenTime(tokio::task::JoinHandle<()>);

impl FrozenTime {
    pub fn new() -> Self {
        tokio::time::pause();
        Self(tokio::spawn(async {
            let began = std::time::Instant::now();
            while began.elapsed() < std::time::Duration::from_secs(60) {
                tokio::task::yield_now().await;
            }
        }))
    }
}

impl Drop for FrozenTime {
    fn drop(&mut self) {
        self.0.abort();
        tokio::time::resume();
    }
}
