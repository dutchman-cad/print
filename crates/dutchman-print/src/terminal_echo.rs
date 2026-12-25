//! Hides typed characters on a Unix terminal, and puts echo back however the program is
//! stopped. SIGKILL and SIGSTOP cannot be caught.

use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

use rustix::process::{getpgrp, getpid, getsid, kill_process, Signal};
use rustix::termios::{tcgetattr, tcgetpgrp, tcsetattr, LocalModes, OptionalActions, Termios};
use tokio::signal::unix::{signal, SignalKind};

/// The settings to put back, while a hidden question is open.
static HIDDEN: Mutex<Option<Termios>> = Mutex::new(None);

fn hidden() -> MutexGuard<'static, Option<Termios>> {
    HIDDEN.lock().unwrap_or_else(PoisonError::into_inner)
}

fn apply(settings: &Termios) -> bool {
    tcsetattr(std::io::stdin(), OptionalActions::Now, settings).is_ok()
}

fn quiet(saved: &Termios) -> Termios {
    let mut quiet = saved.clone();
    quiet.local_modes.remove(LocalModes::ECHO);
    quiet.local_modes.insert(LocalModes::ECHONL);
    if crate::watch::terminal::active() {
        quiet
            .local_modes
            .remove(LocalModes::ICANON | LocalModes::ECHONL);
    }
    quiet
}

/// False in the background, where the terminal belongs to the shell. Changing it there would
/// stop the program again.
fn foreground() -> bool {
    tcgetpgrp(std::io::stdin()).map_or(true, |group| group == getpgrp())
}

/// Hides typed characters until dropped or stopped by a signal.
pub(crate) struct EchoOff;

impl EchoOff {
    /// `None` when standard input is not a terminal or cannot be hidden safely.
    pub(crate) fn new() -> Option<Self> {
        let saved = tcgetattr(std::io::stdin()).ok()?;
        // Listening first: a signal between hiding and listening would leave echo off.
        if !listen() {
            return None;
        }
        let mut hidden = hidden();
        if apply(&quiet(&saved)) {
            *hidden = Some(saved);
            Some(Self)
        } else {
            apply(&saved);
            None
        }
    }
}

impl Drop for EchoOff {
    fn drop(&mut self) {
        if let Some(saved) = hidden().take() {
            apply(&saved);
        }
    }
}

/// Ctrl-Z: echo goes back on before the program stops.
fn suspend() {
    // Only a shell with job control can continue a stopped program. It runs each job in a
    // group of its own; otherwise Ctrl-Z does nothing, as it would without this listener.
    if getsid(None).is_ok_and(|session| session == getpgrp()) {
        return;
    }
    crate::watch::terminal::restore_display();
    if let Some(saved) = hidden().as_ref().filter(|_| foreground()) {
        apply(saved);
    }
    // SIGTSTP is being listened for, so only SIGSTOP stops the program now.
    let _ = kill_process(getpid(), Signal::STOP);
}

/// Continued: the shell may have turned echo back on.
fn resume() {
    if let Some(saved) = hidden().as_ref().filter(|_| foreground()) {
        apply(&quiet(saved));
        crate::watch::terminal::resume_display();
    }
}

/// Ends the program with the status shells give for this signal.
fn end(by: Signal) -> ! {
    crate::watch::terminal::restore_display();
    if let Some(saved) = hidden().take().filter(|_| foreground()) {
        apply(&saved);
    }
    crate::private_write::stop(128 + by.as_raw())
}

/// Listens from here until exit. Every signal is registered before this returns. False when
/// that is not possible, as outside a runtime.
pub(crate) fn listen() -> bool {
    static LISTENING: OnceLock<bool> = OnceLock::new();
    // Checked outside the cell, so a call with no runtime does not settle the answer.
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        return false;
    };
    *LISTENING.get_or_init(|| {
        let raw = |of: Signal| signal(SignalKind::from_raw(of.as_raw()));
        let (
            Ok(mut interrupt),
            Ok(mut quit),
            Ok(mut terminate),
            Ok(mut hangup),
            Ok(mut stopping),
            Ok(mut continued),
        ) = (
            signal(SignalKind::interrupt()),
            signal(SignalKind::quit()),
            signal(SignalKind::terminate()),
            signal(SignalKind::hangup()),
            raw(Signal::TSTP),
            raw(Signal::CONT),
        )
        else {
            return false;
        };
        runtime.spawn(async move {
            loop {
                tokio::select! {
                    _ = interrupt.recv() => end(Signal::INT),
                    _ = quit.recv() => end(Signal::QUIT),
                    _ = terminate.recv() => end(Signal::TERM),
                    _ = hangup.recv() => end(Signal::HUP),
                    _ = stopping.recv() => suspend(),
                    _ = continued.recv() => resume(),
                }
            }
        });
        true
    })
}
