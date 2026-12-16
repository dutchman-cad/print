//! A Stop budget ends at the send boundary or dispatch completion, never during saving.
use crate::backend::Error;
use std::sync::{
    atomic::{AtomicU8, Ordering},
    Arc,
};
use tokio::time::{Duration, Instant};
#[derive(Clone)]
pub(crate) struct Budget {
    deadline: Instant,
    state: Arc<AtomicU8>,
}
tokio::task_local! { static CURRENT: Budget; }
const EXPIRED: &str = "Nothing was sent because the printer could not take it within four seconds. Read fresh status and confirm again.";
fn expired() -> Error {
    Error::Refused(EXPIRED.into())
}
/// Only this refusal guarantees that the deadline prevented the send.
pub(crate) fn not_sent(error: &Error) -> bool {
    matches!(error, Error::Refused(message) if message == EXPIRED)
}
pub(crate) fn current() -> Option<Budget> {
    CURRENT.try_with(Clone::clone).ok()
}
impl Budget {
    pub(crate) fn sending(&self) -> Result<(), Error> {
        if Instant::now() >= self.deadline {
            let _ = self
                .state
                .compare_exchange(0, 2, Ordering::SeqCst, Ordering::SeqCst);
        }
        match self
            .state
            .compare_exchange(0, 1, Ordering::SeqCst, Ordering::SeqCst)
        {
            // 4: the dispatch already returned, so a command still waiting in a
            // queue must never go out after the person was told the result.
            Ok(_) | Err(1) => Ok(()),
            _ => Err(expired()),
        }
    }
}
/// Dispatch has returned, including a refusal before sending. Saving and cleanup
/// must finish even if the original send deadline passes while they are pending.
pub(crate) fn dispatched() {
    if let Some(budget) = current() {
        budget.state.store(4, Ordering::SeqCst);
    }
}
pub(crate) struct InFlight(Option<Budget>);
impl Drop for InFlight {
    fn drop(&mut self) {
        if let Some(b) = &self.0 {
            let _ = b
                .state
                .compare_exchange(3, 0, Ordering::SeqCst, Ordering::SeqCst);
        }
    }
}
pub(crate) fn intermediate() -> Result<InFlight, Error> {
    let budget = current();
    if let Some(b) = &budget {
        if Instant::now() >= b.deadline {
            return Err(expired());
        }
        let _ = b
            .state
            .compare_exchange(0, 3, Ordering::SeqCst, Ordering::SeqCst);
    }
    Ok(InFlight(budget))
}
pub(crate) fn sending() -> Result<(), Error> {
    current().map_or(Ok(()), |budget| budget.sending())
}
pub(crate) async fn run<T>(
    future: impl std::future::Future<Output = Result<T, Error>>,
) -> Result<T, Error> {
    let budget = Budget {
        deadline: Instant::now() + Duration::from_secs(4),
        state: Arc::new(AtomicU8::new(0)),
    };
    CURRENT.scope(budget.clone(), async move {
        tokio::pin!(future);
        tokio::select! {
            result = &mut future => result,
            _ = tokio::time::sleep_until(budget.deadline) => {
                loop {
                    match budget.state.load(Ordering::SeqCst) {
                        0 => { if budget.state.compare_exchange(0, 2, Ordering::SeqCst, Ordering::SeqCst).is_ok() { break Err(expired()); } }
                        2 => break Err(expired()),
                        1 | 4 => break future.await,
                        _ => tokio::select! {
                            result = &mut future => break result,
                            _ = tokio::time::sleep(Duration::from_millis(1)) => {}
                        }
                    }
                }
            }
        }
    }).await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test(start_paused = true)]
    async fn held_lock_expires_without_taking_the_lock() {
        let lock = tokio::sync::Mutex::new(());
        let held = lock.lock().await;
        let result = run(async {
            let _guard = lock.lock().await;
            Ok(())
        })
        .await;
        assert!(
            matches!(result, Err(Error::Refused(message)) if message == "Nothing was sent because the printer could not take it within four seconds. Read fresh status and confirm again.")
        );
        assert!(lock.try_lock().is_err());
        drop(held);
    }
    #[tokio::test(start_paused = true)]
    async fn slow_identity_read_expires_before_send() {
        let result = run(async {
            tokio::time::sleep(Duration::from_secs(8)).await;
            sending()?;
            Ok(())
        })
        .await;
        assert!(matches!(result, Err(Error::Refused(_))));
    }
    #[tokio::test(start_paused = true)]
    async fn sent_command_keeps_its_reconciliation() {
        run(async {
            sending()?;
            tokio::time::sleep(Duration::from_secs(25)).await;
            Ok(())
        })
        .await
        .unwrap();
    }
    #[tokio::test(start_paused = true)]
    async fn queued_worker_cannot_send_after_expiry() {
        let token = std::sync::Mutex::new(None);
        let _: Result<(), Error> = run(async {
            *token.lock().unwrap() = current();
            std::future::pending().await
        })
        .await;
        assert!(token.lock().unwrap().as_ref().unwrap().sending().is_err());
    }
}
