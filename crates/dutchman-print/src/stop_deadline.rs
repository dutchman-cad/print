//! A Stop budget ends at the send boundary or dispatch completion, never during saving.
//! States: 0 waiting, 1 final send begun, 2 expired, 3 intermediate send in flight,
//! 4 dispatch returned. Only waiting may begin a send; repeated final-send checks
//! in state 1 preserve reconciliation. Dropping an intermediate send restores
//! waiting only from 3, never reopening expiry or dispatch completion. The deadline
//! waits for states 1 and 3; state 4 lets saving and cleanup finish without sending.
use crate::backend::Error;
use std::sync::{
    atomic::{AtomicU8, Ordering},
    Arc,
};
use tokio::time::{Duration, Instant};
#[derive(Clone)]
pub(crate) struct Budget {
    deadline: Instant,
    final_control: bool,
    shutdown: Option<tokio::sync::watch::Receiver<bool>>,
    state: Arc<AtomicU8>,
}
tokio::task_local! { static CURRENT: Budget; }
tokio::task_local! { pub(crate) static SHUTDOWN: tokio::sync::watch::Receiver<bool>; }
const STOPPING: &str = "Nothing was sent because the service is stopping. Restart the service, read fresh status and confirm again.";
impl Budget {
    fn stopping(&self) -> bool {
        self.shutdown
            .as_ref()
            .is_some_and(|signal| *signal.borrow())
    }
    fn refusal(&self) -> Error {
        if self.stopping() {
            Error::NotSent(STOPPING.into())
        } else {
            expired()
        }
    }
}

const EXPIRED: &str = "Nothing was sent because the printer could not take it within four seconds. Read fresh status and confirm again.";
fn expired() -> Error {
    Error::NotSent(EXPIRED.into())
}
pub(crate) fn current() -> Option<Budget> {
    CURRENT.try_with(Clone::clone).ok()
}
impl Budget {
    pub(crate) fn sending(&self) -> Result<(), Error> {
        if self.stopping() || Instant::now() >= self.deadline {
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
            _ => Err(self.refusal()),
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
        if b.stopping() || Instant::now() >= b.deadline {
            return Err(b.refusal());
        }
        b.state
            .compare_exchange(0, 3, Ordering::SeqCst, Ordering::SeqCst)
            .map_err(|_| expired())?;
    }
    Ok(InFlight(budget))
}
pub(crate) fn sending() -> Result<(), Error> {
    current().map_or(Ok(()), |budget| budget.sending())
}
pub(crate) async fn run<T>(
    future: impl std::future::Future<Output = Result<T, Error>>,
) -> Result<T, Error> {
    run_with(future, false).await
}
/// Pause/Resume share the caller's budget, including readiness reads.
pub(crate) async fn control<T>(
    future: impl std::future::Future<Output = Result<T, Error>>,
) -> Result<T, Error> {
    if current().is_some() {
        future.await
    } else {
        run_with(future, true).await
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
        shutdown: SHUTDOWN.try_with(Clone::clone).ok(),
        deadline: Instant::now() + Duration::from_secs(4),
        state: Arc::new(AtomicU8::new(0)),
    };
    CURRENT.scope(budget.clone(), async move {
        tokio::pin!(future);
        tokio::select! {
            biased;
            _ = async {
                if let Some(mut signal) = budget.shutdown.clone() {
                    if !*signal.borrow() {
                        tokio::select! {
                            _ = signal.changed() => {},
                            _ = tokio::time::sleep_until(budget.deadline) => {},
                        }
                    }
                } else {
                    tokio::time::sleep_until(budget.deadline).await;
                }
            } => {
                loop {
                    match budget.state.load(Ordering::SeqCst) {
                        0 => { if budget.state.compare_exchange(0, 2, Ordering::SeqCst, Ordering::SeqCst).is_ok() { break Err(budget.refusal()); } }
                        2 => break Err(budget.refusal()),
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
    }).await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test(start_paused = true)]
    async fn shutdown_refuses_waiting_commands_and_queued_workers() {
        for control in [false, true] {
            for held_lock in [false, true] {
                let (shutdown, receiver) = tokio::sync::watch::channel(false);
                let lock = tokio::sync::Mutex::new(());
                let held = if held_lock {
                    Some(lock.lock().await)
                } else {
                    None
                };
                let worker = std::sync::Mutex::new(None);
                let entered = tokio::sync::Notify::new();
                let command = SHUTDOWN.scope(
                    receiver,
                    run_with(
                        async {
                            *worker.lock().unwrap() = current();
                            entered.notify_one();
                            if held_lock {
                                let _guard = lock.lock().await;
                                sending()?;
                            } else {
                                std::future::pending::<()>().await;
                            }
                            Ok(())
                        },
                        control,
                    ),
                );
                let (result, ()) = tokio::join!(command, async {
                    entered.notified().await;
                    shutdown.send(true).unwrap();
                });
                assert!(matches!(result, Err(Error::NotSent(message)) if message == STOPPING));
                drop(held);
                assert!(matches!(
                    worker.lock().unwrap().as_ref().unwrap().sending(),
                    Err(Error::NotSent(_))
                ));
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn shutdown_preserves_written_replies_and_post_dispatch_saves() {
        for control in [false, true] {
            for saving in [false, true] {
                let (shutdown, receiver) = tokio::sync::watch::channel(false);
                let began = Instant::now();
                SHUTDOWN
                    .scope(
                        receiver,
                        run_with(
                            async {
                                sending()?;
                                if saving {
                                    dispatched();
                                }
                                shutdown.send(true).unwrap();
                                tokio::time::sleep(Duration::from_secs(1)).await;
                                // The reply and save finish even though shutdown is active.
                                Ok(())
                            },
                            control,
                        ),
                    )
                    .await
                    .unwrap();
                assert_eq!(began.elapsed(), Duration::from_secs(1));
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn shutdown_drains_intermediate_reply_without_sending_final_command() {
        let (shutdown, receiver) = tokio::sync::watch::channel(false);
        let answered = std::sync::atomic::AtomicBool::new(false);
        let result = SHUTDOWN
            .scope(
                receiver,
                run(async {
                    let intermediate = intermediate()?;
                    shutdown.send(true).unwrap();
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    answered.store(true, Ordering::SeqCst);
                    drop(intermediate);
                    sending()?;
                    Ok(())
                }),
            )
            .await;
        assert!(answered.load(Ordering::SeqCst));
        assert!(matches!(result, Err(Error::NotSent(message)) if message == STOPPING));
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
                            shutdown: None,
                            deadline: Instant::now() + Duration::from_secs(4),
                            state: Arc::new(AtomicU8::new(initial)),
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
