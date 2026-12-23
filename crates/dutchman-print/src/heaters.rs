//! Whether a file that was sliced elsewhere turns its heaters off again. A file cut short between
//! two commands reads as a shorter file, so this is the sign of a complete end that both text and
//! binary G-code have. It is only shown, never refused: a printer or a macro may turn the heaters
//! off itself.

use crate::gcode_lines;

/// Which heaters the commands read so far leave on.
#[derive(Default)]
pub(crate) struct Heaters {
    nozzle: bool,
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

impl Heaters {
    pub(crate) fn line(&mut self, line: &[u8]) {
        let word = gcode_lines::command(line);
        if word.eq_ignore_ascii_case(b"TURN_OFF_HEATERS") {
            *self = Self::default();
            return;
        }
        let Some((b'M' | b'm', number)) = word.split_first().map(|(a, b)| (*a, b)) else {
            return;
        };
        // Packed G-code may leave out the space, as in `M104S0`.
        let digits = number.iter().take_while(|b| b.is_ascii_digit()).count();
        let (heater, wait) = match number.get(..digits) {
            Some(b"104") => (&mut self.nozzle, false),
            Some(b"109") => (&mut self.nozzle, true),
            Some(b"140") => (&mut self.bed, false),
            Some(b"190") => (&mut self.bed, true),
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
        if let Some(value) = value {
            *heater = value > 0.0;
        }
    }

    /// What the estimate and the Start question say when a heater is left on.
    pub(crate) fn sentence(&self) -> Option<String> {
        let which = match (self.nozzle, self.bed) {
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
        (heaters.nozzle, heaters.bed)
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
            // A comment turns nothing on or off, and neither does a command without a target.
            ("; M104 S200", (false, false)),
            ("M104 S200 ; S0\n; M104 S0\nM104\nM104 T0", (true, false)),
            ("M104 S200\nM104 S", (true, false)),
            ("M1040 S200\nG1 S200", (false, false)),
        ] {
            assert_eq!(left(text), expected, "{text:?}");
        }
    }
}
