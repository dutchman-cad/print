//! Hides typed characters on a Windows console. The logic only needs something with an input
//! mode, so its tests run on every system.

use std::io;

const PROCESSED_INPUT: u32 = 0x1;
const LINE_INPUT: u32 = 0x2;
const ECHO_INPUT: u32 = 0x4;

/// Something whose console input mode can be read and set. Pipes, files, and `NUL` refuse.
pub(crate) trait Console: Clone {
    fn mode(&self) -> io::Result<u32>;
    fn set_mode(&self, mode: u32) -> io::Result<()>;
}

/// Without echo, but still a whole line at a time and with Ctrl-C as a signal.
fn quiet_mode(mode: u32) -> u32 {
    if crate::watch::terminal::active() {
        return (mode & !(ECHO_INPUT | LINE_INPUT)) | PROCESSED_INPUT | 0x200;
    }
    (mode & !ECHO_INPUT) | LINE_INPUT | PROCESSED_INPUT
}

/// Keeps a console quiet until dropped.
pub(crate) struct Quiet<C: Console> {
    console: C,
    saved: u32,
}

impl<C: Console> Quiet<C> {
    /// `None` leaves the console showing what is typed. `listen` receives the console and the
    /// mode to restore, and says whether an interrupt will restore it: without that, Ctrl-C
    /// would leave the user's window hiding everything typed after the program ends.
    pub(crate) fn new(console: C, listen: impl FnOnce(C, u32) -> bool) -> Option<Self> {
        let saved = console.mode().ok()?;
        if !listen(console.clone(), saved) {
            return None;
        }
        // Made before the change, so a change that fails halfway is undone too.
        let quiet = Self { console, saved };
        quiet.console.set_mode(quiet_mode(saved)).ok()?;
        Some(quiet)
    }
}

impl<C: Console> Drop for Quiet<C> {
    fn drop(&mut self) {
        let _ = self.console.set_mode(self.saved);
    }
}

/// Puts the saved mode back once `stop` finishes.
async fn restore_after(
    stop: impl std::future::Future<Output = ()>,
    console: impl Console,
    saved: u32,
) {
    stop.await;
    crate::watch::terminal::restore_display();
    let _ = console.set_mode(saved);
}

#[cfg(windows)]
pub(crate) use windows::{watch, EchoOff};

#[cfg(windows)]
mod windows {
    use super::{restore_after, Console, Quiet};
    use std::io::{self, Write as _};
    use winapi_util::HandleRef;

    impl Console for HandleRef {
        fn mode(&self) -> io::Result<u32> {
            winapi_util::console::mode(self)
        }

        fn set_mode(&self, mode: u32) -> io::Result<()> {
            winapi_util::console::set_mode(self, mode)
        }
    }

    /// Hides what is typed on standard input until dropped or stopped by Ctrl-C.
    pub(crate) struct EchoOff(#[allow(dead_code)] Quiet<HandleRef>);

    impl EchoOff {
        /// `None` when standard input is not a console or cannot be hidden safely.
        pub(crate) fn new() -> Option<Self> {
            Quiet::new(HandleRef::stdin(), listen).map(Self)
        }
    }

    impl Drop for EchoOff {
        fn drop(&mut self) {
            // The Enter that ended the answer was hidden as well.
            let _ = writeln!(io::stderr());
        }
    }

    /// Listens from here until exit, once for every hidden question. Ctrl-Break counts too: it
    /// would otherwise end the program at once.
    fn listen(console: HandleRef, saved: u32) -> bool {
        static LISTENING: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *LISTENING.get_or_init(|| {
            use tokio::signal::windows::{ctrl_break, ctrl_c};
            let (Ok(runtime), Ok(mut interrupt), Ok(mut end)) = (
                tokio::runtime::Handle::try_current(),
                ctrl_c(),
                ctrl_break(),
            ) else {
                return false;
            };
            runtime.spawn(async move {
                let stop = async {
                    tokio::select! { _ = interrupt.recv() => {} _ = end.recv() => {} }
                };
                restore_after(stop, console, saved).await;
                crate::private_write::stop(130);
            });
            true
        })
    }

    /// Stops through `private_write` on Ctrl-C or Ctrl-Break, for a write that follows no
    /// hidden question.
    pub(crate) fn watch() {
        static WATCHING: std::sync::Once = std::sync::Once::new();
        WATCHING.call_once(|| {
            use tokio::signal::windows::{ctrl_break, ctrl_c};
            let (Ok(runtime), Ok(mut interrupt), Ok(mut end)) = (
                tokio::runtime::Handle::try_current(),
                ctrl_c(),
                ctrl_break(),
            ) else {
                return;
            };
            runtime.spawn(async move {
                tokio::select! { _ = interrupt.recv() => {} _ = end.recv() => {} }
                crate::private_write::stop(130);
            });
        });
    }

    #[cfg(test)]
    mod tests {
        use super::super::{ECHO_INPUT, LINE_INPUT};
        use super::*;

        const CONSOLE_CHILD: &str = "console_echo::windows::tests::console_child";

        fn never_listens(_: HandleRef, _: u32) -> bool {
            panic!("Redirected input was treated as a console.")
        }

        #[test]
        fn redirected_input_is_not_a_console() {
            let file = tempfile::tempfile().unwrap();
            assert!(Quiet::new(HandleRef::from_file(&file), never_listens).is_none());
            let nul = std::fs::File::open("NUL").unwrap();
            assert!(Quiet::new(HandleRef::from_file(&nul), never_listens).is_none());
        }

        #[test]
        fn console_child() {
            if std::env::var_os("PRINT_CONSOLE_CHILD").is_none() {
                return;
            }
            let input = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open("CONIN$")
                .unwrap();
            let console = HandleRef::from_file(&input);
            let before = console.mode().unwrap() | ECHO_INPUT | LINE_INPUT;
            console.set_mode(before).unwrap();
            let quiet = Quiet::new(console.clone(), |_, _| true).unwrap();
            assert_eq!(console.mode().unwrap() & ECHO_INPUT, 0);
            drop(quiet);
            assert_eq!(console.mode().unwrap(), before);
            // Without a runtime nothing could restore the console after Ctrl-C.
            assert!(Quiet::new(console.clone(), listen).is_none());
            assert_eq!(console.mode().unwrap(), before);
        }

        // The child gets a windowless console of its own, so this needs none to start with and
        // never changes the console the tests run in.
        #[test]
        fn a_real_console_goes_quiet_and_comes_back() {
            use std::os::windows::process::CommandExt as _;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", CONSOLE_CHILD, "--nocapture"])
                .env("PRINT_CONSOLE_CHILD", "1")
                .stdin(std::process::Stdio::null())
                .creation_flags(CREATE_NO_WINDOW)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    // Echo, line, and processed input, plus mouse selection, which must survive.
    const USUAL: u32 = 0x1 | 0x2 | 0x4 | 0x40 | 0x80;

    /// Shares one mode between clones, as handles to one console do.
    #[derive(Clone)]
    struct Fake {
        mode: Rc<Cell<u32>>,
        console: bool,
        refuse_quiet: bool,
        log: Rc<RefCell<Vec<&'static str>>>,
    }

    impl Fake {
        fn new() -> Self {
            Self {
                mode: Rc::new(Cell::new(USUAL)),
                console: true,
                refuse_quiet: false,
                log: Rc::default(),
            }
        }

        fn echoes(&self) -> bool {
            self.mode.get() & ECHO_INPUT != 0
        }
    }

    impl Console for Fake {
        fn mode(&self) -> io::Result<u32> {
            if self.console {
                Ok(self.mode.get())
            } else {
                Err(io::Error::other("not a console"))
            }
        }

        fn set_mode(&self, mode: u32) -> io::Result<()> {
            self.log.borrow_mut().push("set");
            // A console may apply part of a mode that it refuses.
            self.mode.set(mode);
            if self.refuse_quiet && mode & ECHO_INPUT == 0 {
                return Err(io::Error::other("refused"));
            }
            Ok(())
        }
    }

    fn ask(console: &Fake, answer: Result<&str, &str>) -> Result<String, String> {
        let _quiet = Quiet::new(console.clone(), |_, _| true).unwrap();
        assert!(!console.echoes());
        Ok(answer?.to_owned())
    }

    #[test]
    fn echo_returns_after_an_answer_an_empty_line_and_an_error() {
        let console = Fake::new();
        for answer in [
            Ok("synthetic-answer"),
            Ok(""),
            Err("Cannot read your answer."),
        ] {
            assert_eq!(
                ask(&console, answer),
                answer.map(str::to_owned).map_err(str::to_owned)
            );
            assert_eq!(console.mode.get(), USUAL);
        }
    }

    #[test]
    fn only_echo_goes_and_line_input_and_interrupts_stay_on() {
        assert_eq!(quiet_mode(USUAL), USUAL & !ECHO_INPUT);
        assert_eq!(quiet_mode(0), LINE_INPUT | PROCESSED_INPUT);
    }

    #[tokio::test]
    async fn an_interrupt_restores_echo_while_the_question_is_open() {
        let console = Fake::new();
        let mut restore = None;
        let quiet = Quiet::new(console.clone(), |console, saved| {
            assert!(console.echoes(), "listening must start before hiding");
            restore = Some((console, saved));
            true
        })
        .unwrap();
        assert!(!console.echoes());
        let (handle, saved) = restore.unwrap();
        restore_after(async { assert!(!console.echoes()) }, handle, saved).await;
        assert_eq!(console.mode.get(), USUAL);
        drop(quiet);
        assert_eq!(console.mode.get(), USUAL);
    }

    #[test]
    fn redirected_input_is_left_alone() {
        let mut pipe = Fake::new();
        pipe.console = false;
        assert!(Quiet::new(pipe.clone(), |_, _| panic!("not a console")).is_none());
        assert!(pipe.log.borrow().is_empty());
    }

    #[test]
    fn a_failure_to_hide_leaves_the_console_as_it_was() {
        let console = Fake::new();
        assert!(Quiet::new(console.clone(), |_, _| false).is_none());
        assert!(console.log.borrow().is_empty());

        let mut refusing = Fake::new();
        refusing.refuse_quiet = true;
        assert!(Quiet::new(refusing.clone(), |_, _| true).is_none());
        assert_eq!(*refusing.log.borrow(), ["set", "set"]);
        assert_eq!(refusing.mode.get(), USUAL);
    }
}
