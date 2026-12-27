//! Display lifetime, with the same echo and signal restoration as hidden CLI questions.
use super::{output_error, render::Size};
use std::{
    io::{self, Read as _, Write as _},
    sync::atomic::{AtomicBool, Ordering},
};
static ACTIVE: AtomicBool = AtomicBool::new(false);
static DIRTY: AtomicBool = AtomicBool::new(false);
#[cfg(windows)]
static OUTPUT_MODE: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
pub(crate) fn active() -> bool {
    ACTIVE.load(Ordering::SeqCst)
}
// Called by the existing echo guards before suspension and signal exit.
pub(crate) fn restore_display() {
    if active() {
        let mut out = io::stdout().lock();
        let _ = out
            .write_all(b"\x1b[0m\x1b[?25h\x1b[?1049l")
            .and_then(|()| out.flush());
        #[cfg(windows)]
        if let Some(mode) = OUTPUT_MODE.get().copied() {
            let _ = winapi_util::console::set_mode(winapi_util::HandleRef::stdout(), mode);
        }
    }
}
#[cfg(unix)]
pub(crate) fn resume_display() {
    if active() {
        DIRTY.store(true, Ordering::SeqCst);
    }
}

pub(super) struct Screen {
    interactive: bool,
    color: bool,
    previous: Vec<String>,
    size: Option<Size>,
    #[cfg(unix)]
    _echo: Option<crate::terminal_echo::EchoOff>,
    #[cfg(windows)]
    _echo: Option<crate::console_echo::EchoOff>,
    #[cfg(windows)]
    output_mode: Option<u32>,
}
impl Screen {
    pub fn new(interactive: bool, color: bool) -> Result<Self, String> {
        ACTIVE.store(interactive, Ordering::SeqCst);
        if !interactive {
            #[cfg(unix)]
            let _ = crate::terminal_echo::listen();
            #[cfg(windows)]
            crate::console_echo::watch();
        }
        #[cfg(unix)]
        let echo = interactive
            .then(crate::terminal_echo::EchoOff::new)
            .flatten();
        #[cfg(windows)]
        let echo = interactive
            .then(crate::console_echo::EchoOff::new)
            .flatten();
        #[cfg(any(unix, windows))]
        if interactive && echo.is_none() {
            ACTIVE.store(false, Ordering::SeqCst);
            return Err("Cannot prepare terminal input. Run watch --plain.".into());
        }
        #[cfg(not(any(unix, windows)))]
        if interactive {
            ACTIVE.store(false, Ordering::SeqCst);
            return Err("Interactive watch is not supported yet here. Run watch --plain.".into());
        }
        let screen = Self {
            interactive,
            color,
            previous: Vec::new(),
            size: None,
            #[cfg(any(unix, windows))]
            _echo: echo,
            #[cfg(windows)]
            output_mode: None,
        };
        #[cfg(windows)]
        let mut screen = screen;
        #[cfg(windows)]
        if interactive {
            let handle = winapi_util::HandleRef::stdout();
            let mode = winapi_util::console::mode(&handle)
                .map_err(|_| "Cannot read console mode. Run watch --plain.")?;
            screen.output_mode = Some(mode);
            let _ = OUTPUT_MODE.set(mode);
            winapi_util::console::set_mode(&handle, mode | 0x4)
                .map_err(|_| "Cannot enable console drawing. Run watch --plain.")?;
        }
        if interactive {
            io::stdout()
                .write_all(b"\x1b[?1049h\x1b[?25l")
                .map_err(output_error)?;
        }
        Ok(screen)
    }
    pub fn draw(&mut self, lines: &[String], size: Size) -> Result<(), String> {
        let reset = DIRTY.swap(false, Ordering::SeqCst) || self.size != Some(size);
        let mut out = io::stdout().lock();
        let bytes = redraw(&self.previous, lines, self.color, reset);
        out.write_all(&bytes)
            .and_then(|()| out.flush())
            .map_err(output_error)?;
        self.previous = lines.to_vec();
        self.size = Some(size);
        Ok(())
    }
}
impl Drop for Screen {
    fn drop(&mut self) {
        if self.interactive {
            restore_display();
        }
        #[cfg(windows)]
        if let Some(mode) = self.output_mode {
            let _ = winapi_util::console::set_mode(winapi_util::HandleRef::stdout(), mode);
        }
        ACTIVE.store(false, Ordering::SeqCst);
    }
}
// A resize or resume discards the old layout and clears the entire display, including
// rows and trailing wide cells no longer covered by the new frame.
pub(super) fn redraw(previous: &[String], lines: &[String], color: bool, reset: bool) -> Vec<u8> {
    let mut bytes = Vec::new();
    if reset {
        bytes.extend_from_slice(b"\x1b[?1049h\x1b[?25l\x1b[2J");
    }
    bytes.extend(changed_lines(
        if reset { &[] } else { previous },
        lines,
        color,
    ));
    bytes
}
/// Changed rows only; a shrinking view clears rows that disappeared.
pub(super) fn changed_lines(previous: &[String], lines: &[String], color: bool) -> Vec<u8> {
    let mut bytes = Vec::new();
    for row in 0..previous.len().max(lines.len()).min(1000) {
        if previous.get(row) == lines.get(row) {
            continue;
        }
        bytes.extend_from_slice(format!("\x1b[{};1H\x1b[2K", row + 1).as_bytes());
        if color && row == 0 {
            bytes.extend_from_slice(b"\x1b[36m");
        }
        if let Some(line) = lines.get(row) {
            bytes.extend_from_slice(line.as_bytes());
        }
        if color && row == 0 {
            bytes.extend_from_slice(b"\x1b[0m");
        }
    }
    bytes
}
pub(super) fn size() -> Size {
    #[cfg(unix)]
    if let Ok(size) = rustix::termios::tcgetwinsize(io::stdout()) {
        return Size {
            columns: usize::from(size.ws_col),
            rows: usize::from(size.ws_row),
        };
    }
    #[cfg(windows)]
    if let Ok(info) = winapi_util::console::screen_buffer_info(winapi_util::HandleRef::stdout()) {
        let (x, y) = info.size();
        return Size {
            columns: usize::try_from(x).unwrap_or(80),
            rows: usize::try_from(y).unwrap_or(24),
        };
    }
    Size {
        columns: 80,
        rows: 24,
    }
}
pub(super) fn keys(enabled: bool) -> Result<tokio::sync::mpsc::Receiver<u8>, String> {
    let (sender, receiver) = tokio::sync::mpsc::channel(64);
    if enabled {
        // A detached OS thread avoids an uncancellable Tokio stdin task on exit.
        // One byte at a time and a bounded channel cap pasted/hostile input.
        std::thread::Builder::new()
            .name("watch-keys".into())
            .spawn(move || {
                let mut input = io::stdin().lock();
                let mut byte = [0u8; 1];
                while input.read_exact(&mut byte).is_ok() {
                    if let Some(byte) = byte.first() {
                        if sender.blocking_send(*byte).is_err() {
                            break;
                        }
                    }
                }
            })
            .map_err(|_| "Cannot listen for keys. Run watch --plain.".to_owned())?;
    }
    Ok(receiver)
}
