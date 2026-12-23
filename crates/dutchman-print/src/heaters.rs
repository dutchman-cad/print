//! Whether a file that was sliced elsewhere turns its heaters off again. A file cut short between
//! two commands reads as a shorter file, so this is the sign of a complete end that both text and
//! binary G-code have. It is only shown, never refused: a printer or a macro may turn the heaters
//! off itself.

use crate::gcode_lines;

/// Which heaters the commands read so far leave on.
#[derive(Default)]
pub(crate) struct Heaters {
    /// The nozzles that a command with a `T` number left on, one bit each.
    numbered: u64,
    /// A command without a number left the selected nozzle on.
    selected: bool,
    bed: bool,
}

/// The temperature that this letter gives, such as `S200`.
fn target(params: &[u8], letter: u8) -> Option<f64> {
    let at = params
        .iter()
        .position(|b| b.eq_ignore_ascii_case(&letter))?;
    let value = params.get(at.checked_add(1)?..)?.trim_ascii_start();
    let length = value
        .iter()
        .take_while(|b| b.is_ascii_digit() || matches!(b, b'.' | b'-' | b'+'))
        .count();
    std::str::from_utf8(value.get(..length)?).ok()?.parse().ok()
}

/// The bit of the nozzle that `T` names.
fn tool(params: &[u8]) -> Option<u64> {
    let number = target(params, b'T').filter(|n| n.fract() == 0.0 && (0.0..64.0).contains(n))?;
    // In range, as checked above.
    1_u64.checked_shl(number as u32)
}

impl Heaters {
    /// One nozzle can serve several `T` numbers, so a command without a number turns all of them
    /// off, and one with a number also ends the heat that was set without one.
    fn nozzle(&mut self, tool: Option<u64>, on: bool) {
        match (tool, on) {
            (Some(tool), true) => self.numbered |= tool,
            (Some(tool), false) => {
                self.numbered &= !tool;
                self.selected = false;
            }
            (None, true) => self.selected = true,
            (None, false) => {
                self.numbered = 0;
                self.selected = false;
            }
        }
    }

    pub(crate) fn line(&mut self, line: &[u8]) {
        let word = gcode_lines::command(line);
        // The usual names of the Klipper macro that ends a print show a complete end, whatever it does.
        if ["TURN_OFF_HEATERS", "END_PRINT", "PRINT_END"]
            .iter()
            .any(|name| word.eq_ignore_ascii_case(name.as_bytes()))
        {
            *self = Self::default();
            return;
        }
        let Some((b'M' | b'm', number)) = word.split_first().map(|(a, b)| (*a, b)) else {
            return;
        };
        // Packed G-code may leave out the space, as in `M104S0`.
        let digits = number.iter().take_while(|b| b.is_ascii_digit()).count();
        let (bed, wait) = match number.get(..digits) {
            Some(b"104") => (false, false),
            Some(b"109") => (false, true),
            Some(b"140") => (true, false),
            Some(b"190") => (true, true),
            _ => return,
        };
        let code = line.split(|b| *b == b';').next().unwrap_or_default();
        let after = code
            .windows(word.len())
            .position(|found| found == word)
            .and_then(|at| at.checked_add(digits.checked_add(1)?))
            .and_then(|at| code.get(at..));
        let Some(params) = after else {
            return;
        };
        let value = target(params, b'S').or_else(|| wait.then(|| target(params, b'R')).flatten());
        match value {
            Some(value) if bed => self.bed = value > 0.0,
            Some(value) => self.nozzle(tool(params), value > 0.0),
            None => {}
        }
    }

    /// What the estimate and the Start question say when a heater is left on.
    pub(crate) fn sentence(&self) -> Option<String> {
        let which = match (self.selected || self.numbered != 0, self.bed) {
            (true, true) => "nozzle and bed",
            (true, false) => "nozzle",
            (false, true) => "bed",
            (false, false) => return None,
        };
        Some(format!(" The file does not show a complete end: no command after its last heating command turns off the {which} heat. It may be cut short, and then the heat stays on. Unless the printer turns it off by itself, export the file again."))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn left(text: &str) -> (bool, bool) {
        let mut heaters = Heaters::default();
        text.split(['\n', '\r'])
            .for_each(|line| heaters.line(line.as_bytes()));
        (heaters.selected || heaters.numbered != 0, heaters.bed)
    }

    #[test]
    fn the_last_target_of_each_heater_counts() {
        for (text, expected) in [
            ("M104 S200", (true, false)),
            ("m109 r180", (true, false)),
            ("M140 S60\nM190 S60", (false, true)),
            ("M104 S200\nM140 S60\nM104 S0\nM140 S0", (false, false)),
            ("M104 S200\nM109 R0", (false, false)),
            ("M104S200\nM104S0", (false, false)),
            ("N5 M104 T0 S215*33", (true, false)),
            ("M104 S200\nM190 S60\nTURN_OFF_HEATERS", (false, false)),
            ("M104 S200\nM140 S60\nEND_PRINT", (false, false)),
            ("M104 S200\nprint_end PARK=1", (false, false)),
            ("END_PRINT\nM104 S200\n; END_PRINT", (true, false)),
            // A comment turns nothing on or off, and neither does a command without a target.
            ("; M104 S200", (false, false)),
            ("M104 S200 ; S0\n; M104 S0\nM104\nM104 T0", (true, false)),
            ("M104 S200\nM104 S", (true, false)),
            ("M1040 S200\nG1 S200", (false, false)),
            // Turning off one nozzle does not hide that another one still heats.
            ("M104 T0 S200\nM104 T1 S200\nM104 T1 S0", (true, false)),
            (
                "M104 T0 S200\nM109 T1 S200\nM104 T1 S0\nM104 S0 T0",
                (false, false),
            ),
            // One nozzle with several filaments, turned on and off with and without a number.
            ("M104 S200\nT3\nM104 T0 S0", (false, false)),
            ("M104 T0 S200\nT3\nM109 S210\nM104 S0", (false, false)),
            ("M104 T64 S200\nM104 T-1 S0", (false, false)),
        ] {
            assert_eq!(left(text), expected, "{text:?}");
        }
    }
}
