//! Bounded byte decoder and pure navigation events. There are no machine actions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Next,
    Previous,
    Details,
    Help,
    StopCommand,
    Quit,
}
#[derive(Default)]
pub struct Decoder {
    escape: u8,
}
impl Decoder {
    pub fn feed(&mut self, byte: u8) -> Option<Event> {
        let escape = self.escape;
        self.escape = 0;
        if byte == 27 {
            self.escape = 1;
            return None;
        }
        if escape == 1 && matches!(byte, b'[' | b'O') {
            self.escape = 2;
            return None;
        }
        if escape == 2 {
            return match byte {
                b'A' | b'D' | b'Z' => Some(Event::Previous),
                b'B' | b'C' => Some(Event::Next),
                _ => None,
            };
        }
        if escape != 0 {
            return None;
        }
        match byte {
            b'\t' => Some(Event::Next),
            b'\r' | b'\n' => Some(Event::Details),
            b'?' => Some(Event::Help),
            b's' => Some(Event::StopCommand),
            b'q' | 3 => Some(Event::Quit),
            _ => None,
        }
    }
}
#[derive(Clone, Debug, Default)]
pub struct View {
    pub selected: usize,
    pub details: bool,
    pub help: bool,
    pub stop: bool,
}
impl View {
    /// True means leave. Selection wraps, including on a small screen with 64 printers.
    pub fn apply(&mut self, event: Event, count: usize) -> bool {
        self.selected = self.selected.min(count.saturating_sub(1));
        match event {
            Event::Quit => return true,
            Event::Next => {
                self.selected = if count == 0 {
                    0
                } else {
                    (self.selected + 1) % count
                }
            }
            Event::Previous => {
                self.selected = if self.selected == 0 {
                    count.saturating_sub(1)
                } else {
                    self.selected - 1
                }
            }
            Event::Details => self.details = !self.details,
            Event::Help => self.help = !self.help,
            Event::StopCommand => self.stop = !self.stop,
        }
        false
    }
}
