//! A Stop budget ends at the send boundary or dispatch completion, never during saving.
//! States: 0 waiting, 1 final send begun, 2 expired, 3 intermediate send in flight,
//! 4 dispatch returned. Only waiting may begin a send; repeated final-send checks
//! in state 1 preserve reconciliation. Dropping an intermediate send restores
//! waiting only from 3, never reopening expiry or dispatch completion. The deadline
//! waits for states 1 and 3; state 4 lets saving and cleanup finish without sending.
use crate::backend::Error;
use std::sync::{
    atomic::{AtomicBool, AtomicU8, Ordering},
    Arc,
};
use tokio::time::{Duration, Instant};
#[derive(Clone)]
pub(crate) struct Budget {
    deadline: Instant,
    final_control: bool,
    state: Arc<AtomicU8>,
    intermediate_written: Arc<AtomicBool>,
}
tokio::task_local! { static CURRENT: Budget; }
/// The only preliminary command under a Stop or Cancel budget is Duet's pause.
pub(crate) const PAUSE_SENT: &str = "A pause was sent to the printer, but the command that ends the print was not. The printer may still be running, may already be paused, or may pause later, for example when heating ends. Read fresh status and confirm again, or use the printer's own controls.";
const EXPIRED: &str = "Nothing was sent because the printer could not take it within four seconds. Read fresh status and confirm again.";
fn expired() -> Error {
    Error::NotSent(EXPIRED.into())
}
/// A read made before any command is written: it gets the same four seconds, and a
/// failure to reach the printer means nothing was sent.
pub(crate) async fn before_send<T>(
    read: impl std::future::Future<Output = Result<T, Error>>,
) -> Result<T, Error> {
    let began = Instant::now();
    let result = tokio::time::timeout(Duration::from_secs(4), read).await;
    // A read that used up the budget before failing did not answer in time.
    let spent = began.elapsed() >= Duration::from_millis(3500);
    match result {
        Err(_) => Err(expired()),
        Ok(Err(Error::Unavailable)) if spent => Err(expired()),
        Ok(Err(Error::Unavailable)) => Err(Error::NotSent(
            "Cannot connect to the printer. Nothing was sent; read fresh status and confirm again."
                .into(),
        )),
        Ok(Err(Error::Authentication)) => Err(Error::NotSent(
            "The printer did not accept the sign-in. Nothing was sent; check its access key, then confirm again."
                .into(),
        )),
        Ok(other) => other,
    }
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
        b.state
            .compare_exchange(0, 3, Ordering::SeqCst, Ordering::SeqCst)
            .map_err(|_| expired())?;
    }
    Ok(InFlight(budget))
}
// Record the conservative write boundary of a preliminary machine command.
pub(crate) fn intermediate_writing() {
    if let Some(budget) = current() {
        budget.intermediate_written.store(true, Ordering::SeqCst);
    }
}
pub(crate) fn sending() -> Result<(), Error> {
    // Removing a finished job's staged file is not a command the budget governs.
    if CLEANUP.try_with(|_| ()).is_ok() {
        return Ok(());
    }
    current().map_or(Ok(()), |budget| budget.sending())
}
tokio::task_local! { static CLEANUP: (); }
/// Runs the removal of a finished job's staged file. It happens after the command
/// that ended the job has been answered, so the send budget no longer applies to it.
pub(crate) async fn cleanup<T>(future: impl std::future::Future<Output = T>) -> T {
    CLEANUP.scope((), future).await
}
/// The command future is boxed at the call, so a caller's own future stays small
/// however deep the printer's command path is (debug builds on Windows overflowed).
pub(crate) fn run<'a, T: 'a>(
    future: impl std::future::Future<Output = Result<T, Error>> + 'a,
) -> impl std::future::Future<Output = Result<T, Error>> + 'a {
    run_with(Box::pin(future), false)
}
/// Pause/Resume share the caller's budget, including readiness reads.
pub(crate) fn control<'a, T: 'a>(
    future: impl std::future::Future<Output = Result<T, Error>> + 'a,
) -> impl std::future::Future<Output = Result<T, Error>> + 'a {
    let future = Box::pin(future);
    async move {
        if current().is_some() {
            future.await
        } else {
            run_with(future, true).await
        }
    }
}
pub(crate) fn final_control() -> bool {
    current().is_some_and(|b| b.final_control)
}
async fn run_with<T>(
    future: impl std::future::Future<Output = Result<T, Error>>,
    final_control: bool,
) -> Result<T, Error> {
    let budget = Budget {
        final_control,
        deadline: Instant::now() + Duration::from_secs(4),
        state: Arc::new(AtomicU8::new(0)),
        intermediate_written: Arc::new(AtomicBool::new(false)),
    };
    let written = budget.intermediate_written.clone();
    let result = CURRENT.scope(budget.clone(), async move {
        tokio::pin!(future);
        tokio::select! {
            biased;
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
            result = &mut future => result,
        }
    }).await;
    match result {
        Err(Error::NotSent(_)) if written.load(Ordering::SeqCst) => {
            Err(Error::Refused(PAUSE_SENT.into()))
        }
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn preliminary_write_then_expiry_is_uncertain() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut bytes = [0; 3];
            socket.read_exact(&mut bytes).await.unwrap();
            assert_eq!(&bytes, b"M25");
        });
        let result: Result<(), Error> = run(async {
            let mut socket = tokio::net::TcpStream::connect(address)
                .await
                .map_err(|_| Error::Unavailable)?;
            let guard = intermediate()?;
            intermediate_writing();
            socket
                .write_all(b"M25")
                .await
                .map_err(|_| Error::Unavailable)?;
            drop(guard);
            tokio::time::sleep(Duration::from_secs(6)).await;
            sending()?;
            Ok(())
        })
        .await;
        assert!(matches!(result, Err(Error::Refused(_))));
        tokio::time::timeout(Duration::from_secs(30), server)
            .await
            .unwrap()
            .unwrap();
    }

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
            matches!(result, Err(Error::NotSent(message)) if message == "Nothing was sent because the printer could not take it within four seconds. Read fresh status and confirm again.")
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
        assert!(matches!(result, Err(Error::NotSent(_))));
    }
    // The inner status timeout and the send budget can become ready together.
    // A status timeout must not disguise the guaranteed no-send deadline.
    #[tokio::test(start_paused = true)]
    async fn identity_timeout_at_send_deadline_reports_no_send() {
        for _ in 0..32 {
            let result: Result<(), Error> = run(async {
                tokio::time::sleep(Duration::from_secs(4)).await;
                Err(Error::Unavailable)
            })
            .await;
            assert!(matches!(result, Err(Error::NotSent(_))));
        }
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

    // Exercise both linearizations of every event pair from every reachable state,
    // both before and at the deadline. The worker uses a cloned token, without
    // relying on the task-local context being present in its eventual queue.
    #[tokio::test(start_paused = true)]
    async fn ordered_event_pairs_preserve_send_boundaries() {
        #[derive(Clone, Copy, Debug)]
        enum Event {
            Deadline,
            Sending,
            Intermediate,
            DropIntermediate,
            Dispatched,
            WorkerSending,
        }
        let events = [
            Event::Deadline,
            Event::Sending,
            Event::Intermediate,
            Event::DropIntermediate,
            Event::Dispatched,
            Event::WorkerSending,
        ];
        for initial in 0..=4 {
            for at_deadline in [false, true] {
                for first in events {
                    for second in events {
                        let budget = Budget {
                            final_control: false,
                            deadline: Instant::now() + Duration::from_secs(4),
                            state: Arc::new(AtomicU8::new(initial)),
                            intermediate_written: Arc::new(AtomicBool::new(false)),
                        };
                        let worker = budget.clone();
                        let mut guard = (initial == 3).then(|| InFlight(Some(budget.clone())));
                        let mut expected = initial;
                        let mut elapsed = at_deadline;
                        if at_deadline {
                            tokio::time::advance(Duration::from_secs(4)).await;
                        }
                        CURRENT.scope(budget.clone(), async {
                            for event in [first, second] {
                                let context = format!("{initial}, {at_deadline}, {first:?}, {second:?}, {event:?}");
                                match event {
                                    Event::Deadline => {
                                        tokio::time::advance(Duration::from_secs(4)).await;
                                        elapsed = true;
                                    }
                                    Event::Sending | Event::WorkerSending => {
                                        let allowed = expected == 1 || (expected == 0 && !elapsed);
                                        if expected == 0 {
                                            expected = if elapsed { 2 } else { 1 };
                                        }
                                        let result = if matches!(event, Event::Sending) {
                                            sending()
                                        } else {
                                            worker.sending()
                                        };
                                        assert_eq!(result.is_ok(), allowed, "{context}");
                                    }
                                    Event::Intermediate => {
                                        let allowed = expected == 0 && !elapsed;
                                        let result = intermediate();
                                        assert_eq!(result.is_ok(), allowed, "{context}");
                                        if let Ok(new_guard) = result {
                                            assert!(guard.is_none(), "{context}");
                                            guard = Some(new_guard);
                                            expected = 3;
                                        }
                                    }
                                    Event::DropIntermediate => {
                                        if guard.take().is_some() && expected == 3 {
                                            expected = 0;
                                        }
                                    }
                                    Event::Dispatched => {
                                        dispatched();
                                        expected = 4;
                                    }
                                }
                                assert_eq!(budget.state.load(Ordering::SeqCst), expected, "{context}");
                            }
                        }).await;
                    }
                }
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn intermediate_send_finishes_but_final_send_expires() {
        let finished = std::sync::atomic::AtomicBool::new(false);
        let result = run(async {
            let guard = intermediate()?;
            tokio::time::sleep(Duration::from_secs(8)).await;
            finished.store(true, Ordering::SeqCst);
            drop(guard);
            sending()?;
            Ok(())
        })
        .await;
        assert!(finished.load(Ordering::SeqCst));
        assert!(matches!(result, Err(Error::NotSent(_))));
    }

    #[tokio::test(start_paused = true)]
    async fn saving_after_dispatch_finishes_from_every_state() {
        for initial in 0..=3 {
            run(async {
                let budget = current().unwrap();
                budget.state.store(initial, Ordering::SeqCst);
                let guard = (initial == 3).then(|| InFlight(Some(budget.clone())));
                dispatched();
                drop(guard);
                tokio::time::sleep(Duration::from_secs(25)).await;
                assert!(sending().is_err());
                assert!(intermediate().is_err());
                assert!(budget.sending().is_err());
                assert_eq!(budget.state.load(Ordering::SeqCst), 4);
                Ok(())
            })
            .await
            .unwrap();
        }
    }

    #[tokio::test(start_paused = true)]
    async fn intermediate_drop_before_deadline_allows_final_send_to_finish() {
        run(async {
            let guard = intermediate()?;
            tokio::time::sleep(Duration::from_secs(1)).await;
            drop(guard);
            sending()?;
            tokio::time::sleep(Duration::from_secs(25)).await;
            sending()?;
            Ok(())
        })
        .await
        .unwrap();
    }
}

#[cfg(test)]
mod control_tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn control_send_and_saving_finish_after_deadline() {
        control(async {
            assert!(final_control());
            sending()?;
            tokio::time::sleep(Duration::from_secs(12)).await;
            dispatched();
            tokio::time::sleep(Duration::from_secs(12)).await;
            Ok(())
        })
        .await
        .unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn nested_control_readiness_does_not_restart_budget() {
        let began = Instant::now();
        let result = control(async {
            tokio::time::sleep(Duration::from_secs(3)).await;
            control(async {
                tokio::time::sleep(Duration::from_secs(2)).await;
                sending()?;
                Ok(())
            })
            .await
        })
        .await;
        assert!(matches!(result, Err(Error::NotSent(_))));
        assert_eq!(began.elapsed(), Duration::from_secs(4));
    }
}
