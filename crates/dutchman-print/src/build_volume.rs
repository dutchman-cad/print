//! The build volume a printer is set up with, compared with the extruding moves of a file. Lines
//! come one at a time from the scan that also reads the printer model, so the file is read once.
//! A move is refused only when its place is certain. Whatever cannot be followed is told instead.

use std::f64::consts::{FRAC_PI_2, TAU};

use crate::config::Printer;

/// How far past a limit a move may reach, in mm. Slicers round, and lines have a width.
const MARGIN: f64 = 0.5;
/// How far below Z 0 a move may reach. A slicer's Z offset can put a first layer slightly below it.
const BELOW_BED: f64 = 0.1;
/// How many states saved with `M120` are remembered.
const SAVED: usize = 32;
/// How far past the sides a move near the bed may reach. Many printers prime there on purpose.
const PURGE_MARGIN: f64 = 10.0;
/// The height up to which a move counts as near the bed.
const PURGE_HEIGHT: f64 = 1.0;
/// The largest size or offset that is accepted.
const LARGEST: f64 = 10_000.0;

const UNREAD: &str = "has a command that Print cannot read";
const COORDINATES: &str =
    "changes the coordinates or the kind of move in a way that Print does not follow";
const UNKNOWN: &str = "extrudes where the G-code before it does not say the position";
const BRANCHES: &str =
    "starts a loop or a condition, so Print cannot tell which lines run and how often";
const SECOND_HEAD: &str = "may let a second print head move too, which Print does not follow";
const UNSURE: &str = "may extrude outside it, but a macro, a tool change, or an unclear extrusion mode before it makes that uncertain";

#[derive(Clone, Copy, Debug, PartialEq)]
struct Side {
    name: char,
    low: f64,
    high: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Volume([Side; 3]);

/// A length as it is shown, without digits that only come from rounding.
fn mm(value: f64) -> f64 {
    (value * 1000.0).round() / 1000.0 + 0.0
}

impl Volume {
    /// The volume in this printer's settings, if it has one.
    pub(crate) fn of(printer: &Printer) -> Result<Option<Self>, String> {
        let id = &printer.id;
        let Some(size) = &printer.build_volume else {
            if printer.build_volume_origin.is_some() {
                return Err(format!(
                    "Printer {id} sets build_volume_origin without build_volume. Set build_volume too, or remove it."
                ));
            }
            return Ok(None);
        };
        let [x, y, z] = size.as_slice() else {
            return Err(size_error(id));
        };
        if [x, y, z]
            .iter()
            .any(|v| !(v.is_finite() && **v > 0.0 && **v <= LARGEST))
        {
            return Err(size_error(id));
        }
        let origin = printer
            .build_volume_origin
            .as_deref()
            .unwrap_or(&[0.0, 0.0]);
        let (left, front) = match origin {
            [left, front] if left.abs() <= LARGEST && front.abs() <= LARGEST => (*left, *front),
            _ => {
                return Err(format!(
                    "Printer {id} needs two numbers in build_volume_origin: the lowest X and Y of the bed in mm, such as [-125, -125]."
                ))
            }
        };
        let side = |name, low: f64, size: &f64| Side {
            name,
            low,
            high: low + size,
        };
        Ok(Some(Self([
            side('X', left, x),
            side('Y', front, y),
            side('Z', 0.0, z),
        ])))
    }

    pub(crate) fn bounds(&self) -> ([f64; 3], [f64; 3]) {
        (self.0.map(|side| side.low), self.0.map(|side| side.high))
    }

    pub(crate) fn describe(&self) -> String {
        let [x, y, z] = self.0.map(|side| mm(side.high - side.low));
        let [left, front, _] = self.0.map(|side| mm(side.low));
        let mut text = format!("{x} x {y} x {z} mm");
        if left != 0.0 || front != 0.0 {
            text.push_str(&format!(" from X {left}, Y {front}"));
        }
        text
    }

    /// Whether zero is inside the bed, as on Delta printers. Their beds are usually round.
    fn centered(&self) -> bool {
        let [x, y, _] = self.0;
        [x, y].iter().all(|side| side.low < 0.0 && side.high > 0.0)
    }
}

fn size_error(id: &str) -> String {
    format!(
        "Printer {id} needs three numbers in build_volume: the width, depth, and height in mm, each over 0 and at most 10000, such as [250, 210, 220]."
    )
}

/// The letters and numbers after a command. Text that is neither gives one error and ends it.
struct Words<'a>(&'a [u8]);

struct Unread;

impl Iterator for Words<'_> {
    type Item = Result<(u8, Option<f64>), Unread>;

    fn next(&mut self) -> Option<Self::Item> {
        let mut text = std::mem::take(&mut self.0);
        loop {
            text = text.trim_ascii_start();
            let (first, rest) = text.split_first()?;
            match first {
                // A comment, or a checksum.
                b';' | b'*' => return None,
                b'(' => {
                    // Printers disagree on where a comment without its end stops.
                    let Some(end) = rest.iter().position(|byte| *byte == b')') else {
                        return Some(Err(Unread));
                    };
                    text = rest.get(end + 1..).unwrap_or_default();
                }
                letter if letter.is_ascii_alphabetic() => {
                    return Some(number(rest).map(|(value, rest)| {
                        self.0 = rest;
                        (letter.to_ascii_uppercase(), value)
                    }));
                }
                _ => return Some(Err(Unread)),
            }
        }
    }
}

/// A plain decimal number at the start, if there is one, and what follows it. `E` is never an
/// exponent in G-code.
fn number(bytes: &[u8]) -> Result<(Option<f64>, &[u8]), Unread> {
    let text = bytes.trim_ascii_start();
    let (negative, text) = match text.split_first() {
        Some((b'-', rest)) => (true, rest),
        Some((b'+', rest)) => (false, rest),
        _ => (false, text),
    };
    let (mut value, mut scale) = (0.0_f64, 1.0_f64);
    let (mut whole, mut parts, mut used) = (0, 0, 0);
    let mut point = false;
    for byte in text {
        match byte {
            b'0'..=b'9' if point => {
                parts += 1;
                // Later digits are far below anything a printer resolves.
                if parts <= 9 {
                    value = value * 10.0 + f64::from(byte - b'0');
                    scale *= 10.0;
                }
            }
            b'0'..=b'9' => {
                whole += 1;
                value = value * 10.0 + f64::from(byte - b'0');
            }
            b'.' if !point => point = true,
            _ => break,
        }
        used += 1;
    }
    if whole + parts == 0 {
        // A sign or a point alone is not a value.
        return if used > 0 || negative {
            Err(Unread)
        } else {
            Ok((None, bytes))
        };
    }
    if whole > 9 {
        return Err(Unread);
    }
    let value = value / scale;
    let value = if negative { -value } else { value };
    Ok((Some(value), text.get(used..).unwrap_or_default()))
}

/// The number of a command such as `G29.1`, and what follows it.
fn code(digits: &[u8]) -> Option<(u32, u32, &[u8])> {
    fn take(bytes: &[u8]) -> Option<(u32, &[u8])> {
        let count = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
        let (digits, rest) = bytes.split_at_checked(count)?;
        let value = std::str::from_utf8(digits).ok()?.parse().ok()?;
        Some((value, rest))
    }
    let (major, rest) = take(digits)?;
    match rest.strip_prefix(b".") {
        Some(rest) => take(rest).map(|(minor, rest)| (major, minor, rest)),
        None => Some((major, 0, rest)),
    }
}

/// Where the G-code says one axis is.
#[derive(Clone, Copy)]
struct Axis {
    /// The position in the file's coordinates, in mm. Unknown after homing.
    at: Option<f64>,
    /// What `G92` added between the file's coordinates and the machine's.
    shift: Option<f64>,
    /// Something Print cannot see into may have moved the axis since.
    assumed: bool,
}

const UNPLACED: Axis = Axis {
    at: None,
    shift: Some(0.0),
    assumed: false,
};

#[derive(Clone, Copy, PartialEq)]
enum Extrudes {
    Yes,
    No,
    Unclear,
}

/// What a move covers on one axis, in machine coordinates.
#[derive(Clone, Copy)]
struct Span {
    low: f64,
    high: f64,
    sure: bool,
}

/// What `M120` saves and `M121` brings back on a Duet.
#[derive(Clone, Copy, PartialEq)]
struct Modes {
    unit: f64,
    relative: bool,
    stated: Option<bool>,
    followed: Option<bool>,
}

/// Follows the position through the lines of a file.
pub(crate) struct Track {
    volume: Volume,
    printer: String,
    axes: [Axis; 3],
    /// Millimetres in a unit of the file.
    unit: f64,
    relative: bool,
    /// Whether E is relative as `M82` and `M83` last said, on firmware where only they count.
    stated: Option<bool>,
    /// The same on firmware where `G90` and `G91` set it too.
    followed: Option<bool>,
    extruded: Option<f64>,
    saved: Vec<Modes>,
    /// The first line that kept the comparison from being certain, and why.
    doubt: Option<(u64, &'static str)>,
    /// Nothing after this can be placed any more.
    lost: bool,
    seen: bool,
    purged: bool,
}

impl Track {
    pub(crate) fn new(printer: &Printer) -> Result<Option<Self>, String> {
        Ok(Volume::of(printer)?.map(|volume| Self {
            volume,
            printer: printer.id.clone(),
            axes: [UNPLACED; 3],
            unit: 1.0,
            relative: false,
            stated: None,
            followed: None,
            extruded: None,
            saved: Vec::new(),
            doubt: None,
            lost: false,
            seen: false,
            purged: false,
        }))
    }

    fn doubt(&mut self, line: u64, why: &'static str) {
        self.doubt.get_or_insert((line, why));
    }

    fn lose(&mut self, line: u64, why: &'static str) {
        self.doubt(line, why);
        self.lost = true;
    }

    /// Reads one line. `cut` says that its end is missing. The error is a refusal.
    pub(crate) fn line(&mut self, line: &[u8], number: u64, cut: bool) -> Result<(), String> {
        if self.lost {
            return Ok(());
        }
        let content = crate::gcode_lines::content(line);
        let Some((first, rest)) = content.split_first() else {
            return Ok(());
        };
        if *first == b';' {
            return Ok(());
        }
        if cut {
            // Klipper's outlines of round parts are long, and they move nothing.
            if !word(content).starts_with(b"EXCLUDE_OBJECT") {
                self.lose(number, UNREAD);
            }
            return Ok(());
        }
        if *first == b'(' {
            self.lose(number, UNREAD);
            return Ok(());
        }
        let numbered = rest.first().is_some_and(u8::is_ascii_digit);
        match first.to_ascii_uppercase() {
            letter @ (b'G' | b'M') if numbered => {
                let Some((major, minor, rest)) = code(rest) else {
                    self.lose(number, UNREAD);
                    return Ok(());
                };
                if letter == b'G' {
                    return self.g(major, minor, rest, number);
                }
                self.m(major, rest, number);
            }
            // `G 1`, or a move that leaves out its command.
            b'G' | b'M' if rest.first().is_none_or(u8::is_ascii_whitespace) => {
                self.lose(number, UNREAD);
            }
            b'X' | b'Y' | b'Z' | b'E'
                if rest
                    .first()
                    .is_some_and(|b| !b.is_ascii_alphabetic() && *b != b'_') =>
            {
                self.lose(number, UNREAD);
            }
            _ => self.name(content, number),
        }
        Ok(())
    }

    /// A command with a name: a macro, or one of Klipper's own.
    fn name(&mut self, content: &[u8], line: u64) {
        match word(content).as_slice() {
            b"SET_GCODE_OFFSET"
            | b"SET_KINEMATIC_POSITION"
            | b"RESTORE_GCODE_STATE"
            | b"SET_SKEW" => {
                self.lose(line, COORDINATES);
            }
            b"SET_DUAL_CARRIAGE" => self.lose(line, SECOND_HEAD),
            // Duet's own language.
            b"WHILE" | b"IF" | b"ELIF" | b"ELSE" => self.lose(line, BRANCHES),
            // These move nothing.
            b"TEMPERATURE_WAIT" | b"RESPOND" | b"SAVE_GCODE_STATE" | b"VAR" | b"GLOBAL"
            | b"SET" | b"ECHO" => {}
            name if name.starts_with(b"SET_") || name.starts_with(b"EXCLUDE_OBJECT") => {}
            _ => self.unseen(),
        }
    }

    /// After something that may move the printer without the file saying where to. It is taken to
    /// leave the position and extrusion modes as they were.
    fn unseen(&mut self) {
        for axis in &mut self.axes {
            axis.assumed = axis.at.is_some();
        }
        self.extruded = None;
    }

    fn modes(&self) -> Modes {
        Modes {
            unit: self.unit,
            relative: self.relative,
            stated: self.stated,
            followed: self.followed,
        }
    }

    fn m(&mut self, major: u32, rest: &[u8], line: u64) {
        let places = || {
            Words(rest)
                .flatten()
                .any(|(letter, _)| matches!(letter, b'X'..=b'Z'))
        };
        match major {
            // Text for a person, or names.
            16 | 23 | 28 | 30 | 32 | 117 | 118 | 486 | 862 => return,
            82 | 83 => self.extrusion(|track| {
                track.stated = Some(major == 83);
                track.followed = track.stated;
            }),
            120 => {
                if self.saved.len() >= SAVED {
                    return self.lose(line, COORDINATES);
                }
                self.saved.push(self.modes());
            }
            // Other firmware takes this for its end stops, so it is only certain if both agree.
            121 => {
                if self.saved.pop().is_some_and(|saved| saved != self.modes()) {
                    return self.lose(line, COORDINATES);
                }
            }
            605 => return self.lose(line, SECOND_HEAD),
            808 => return self.lose(line, BRANCHES),
            92 | 206 | 428 | 579 if places() => return self.lose(line, COORDINATES),
            98 | 125 | 600 | 601 | 602 | 701 | 702 => return self.unseen(),
            _ => {}
        }
        if another(rest) {
            self.lose(line, COORDINATES);
        }
    }

    fn g(&mut self, major: u32, minor: u32, rest: &[u8], line: u64) -> Result<(), String> {
        match (major, minor) {
            (0 | 1, 0) => return self.travel(None, rest, line),
            (2 | 3, 0) => return self.travel(Some(major == 2), rest, line),
            (92, 0) => {
                if self.place(rest).is_err() {
                    self.lose(line, UNREAD);
                }
                return Ok(());
            }
            _ if another(rest) => self.lose(line, COORDINATES),
            // Waiting, unretracting, the usual arc plane, and the usual arc centers.
            (4 | 11 | 17, _) | (50 | 69, _) | (91, 1) | (93 | 94, _) => {}
            // Retracting, or setting an offset.
            (10, _) => {
                if Words(rest)
                    .any(|word| !matches!(word, Ok((letter, _)) if !b"XYZL".contains(&letter)))
                {
                    self.lose(line, COORDINATES);
                }
            }
            (20, 0) => self.unit = 25.4,
            (21, 0) => self.unit = 1.0,
            (28, _) => self.home(rest, line),
            (90 | 91, 0) => {
                self.extrusion(|track| {
                    track.relative = major == 91;
                    track.followed = Some(major == 91);
                });
            }
            (0..=3 | 5 | 6 | 18 | 19 | 51..=59 | 68 | 90 | 92, _) => {
                self.lose(line, COORDINATES);
            }
            _ => self.unseen(),
        }
        Ok(())
    }

    fn home(&mut self, rest: &[u8], line: u64) {
        let mut named = [false; 3];
        for word in Words(rest) {
            let Ok((letter, _)) = word else {
                return self.lose(line, UNREAD);
            };
            for (named, axis) in named.iter_mut().zip(b"XYZ") {
                *named |= letter == *axis;
            }
        }
        let all = !named.contains(&true);
        for (axis, named) in self.axes.iter_mut().zip(named) {
            if all || named {
                *axis = UNPLACED;
            }
        }
    }

    /// `G92`: the nozzle stays, and the file calls its place something else.
    fn place(&mut self, rest: &[u8]) -> Result<(), Unread> {
        let mut any = false;
        for word in Words(rest) {
            let (letter, value) = word?;
            let value = value.ok_or(Unread)? * self.unit;
            let axis = match letter {
                b'E' => {
                    self.extruded = Some(value);
                    any = true;
                    continue;
                }
                b'X' => self.axes.first_mut(),
                b'Y' => self.axes.get_mut(1),
                b'Z' => self.axes.get_mut(2),
                _ => return Err(Unread),
            };
            let axis = axis.ok_or(Unread)?;
            axis.shift = match (axis.at, axis.shift) {
                (Some(at), Some(shift)) if !axis.assumed => Some(shift + at - value),
                _ => None,
            };
            axis.at = Some(value);
            any = true;
        }
        any.then_some(()).ok_or(Unread)
    }

    /// Which readings of an E number are possible: relative, and absolute.
    fn readings(&self) -> (bool, bool) {
        let both = [self.stated, self.followed];
        (
            both.iter().any(|mode| *mode != Some(false)) || self.relative,
            both.iter().any(|mode| *mode != Some(true)),
        )
    }

    /// Changes the extrusion mode. An E position that was followed in an unclear mode is dropped.
    fn extrusion(&mut self, change: impl FnOnce(&mut Self)) {
        let unclear = self.readings() == (true, true);
        change(self);
        if unclear && self.readings() != (true, true) {
            self.extruded = None;
        }
    }

    fn extrudes(&mut self, value: Option<f64>) -> Extrudes {
        let Some(value) = value.map(|value| value * self.unit) else {
            return Extrudes::No;
        };
        let (relative, absolute) = self.readings();
        let last = self.extruded;
        self.extruded = if absolute {
            Some(value)
        } else {
            last.map(|last| last + value)
        };
        let forward = relative.then_some(value > 0.0);
        let further = last.map(|last| value > last);
        match (forward, further) {
            (Some(forward), _) if !absolute => either(forward),
            (None, Some(further)) => either(further),
            (Some(forward), Some(further)) if forward == further => either(forward),
            _ => Extrudes::Unclear,
        }
    }

    /// `G0` and `G1`, or an arc that turns clockwise or not.
    fn travel(&mut self, arc: Option<bool>, rest: &[u8], line: u64) -> Result<(), String> {
        let mut to = [None; 3];
        let [mut e, mut i, mut j, mut r, mut turns, mut motors] = [None; 6];
        for word in Words(rest) {
            let (letter, value) = match word {
                Ok((b'G' | b'M' | b'T', _)) | Err(Unread) => {
                    self.lose(line, UNREAD);
                    return Ok(());
                }
                Ok(word) => word,
            };
            let [x, y, z] = &mut to;
            let slot = match letter {
                b'X' => x,
                b'Y' => y,
                b'Z' => z,
                b'E' => &mut e,
                b'I' if arc.is_some() => &mut i,
                b'J' if arc.is_some() => &mut j,
                b'R' if arc.is_some() => &mut r,
                b'P' if arc.is_some() => &mut turns,
                b'H' => &mut motors,
                _ => continue,
            };
            if value.is_none() || slot.is_some() {
                self.lose(line, UNREAD);
                return Ok(());
            }
            *slot = value;
        }
        let extrudes = self.extrudes(e);
        if motors.is_some_and(|value| value != 0.0) {
            // Moves single motors, or until a switch.
            for (axis, _) in self.axes.iter_mut().zip(to).filter(|(_, to)| to.is_some()) {
                axis.at = None;
            }
            return Ok(());
        }
        let from = self.axes;
        let mut moved = arc.is_some();
        for (axis, to) in self.axes.iter_mut().zip(to) {
            let Some(to) = to.map(|to| to * self.unit) else {
                continue;
            };
            let start = axis.at.filter(|_| !axis.assumed);
            if self.relative {
                axis.at = axis.at.map(|at| at + to);
            } else {
                axis.at = Some(to);
                axis.assumed = false;
            }
            moved |= start.is_none() || start != axis.at;
        }
        // Priming on the spot, often over a waste chute beside the bed, moves nothing.
        if extrudes == Extrudes::No || !moved {
            return Ok(());
        }
        self.seen = true;
        let mut spans = [None; 3];
        for ((span, start), end) in spans.iter_mut().zip(from).zip(self.axes) {
            let (Some(at), Some(shift)) = (end.at, end.shift) else {
                continue;
            };
            let start = start.at.filter(|_| !start.assumed).unwrap_or(at);
            *span = Some(Span {
                low: at.min(start) + shift,
                high: at.max(start) + shift,
                sure: !end.assumed,
            });
        }
        if let Some(clockwise) = arc {
            let scaled = |value: Option<f64>| value.map(|value| value * self.unit);
            let shape = Arc {
                clockwise,
                center: (scaled(i), scaled(j)),
                radius: scaled(r),
                turns: turns.is_some_and(|turns| turns != 0.0),
            };
            if self.curve(&shape, &from, &mut spans, line).is_err() {
                self.lose(line, UNREAD);
                return Ok(());
            }
        }
        self.compare(spans, extrudes, line)
    }

    /// Widens the spans of X and Y to all that an arc covers.
    fn curve(
        &mut self,
        arc: &Arc,
        from: &[Axis; 3],
        spans: &mut [Option<Span>; 3],
        line: u64,
    ) -> Result<(), Unread> {
        let (from, to) = (*from, self.axes);
        let ([x0, y0, _], [x1, y1, _]) = (from, to);
        let sure = !(x0.assumed || y0.assumed);
        let (Some(start), Some(end)) = (x0.at.zip(y0.at), x1.at.zip(y1.at)) else {
            self.doubt(line, UNKNOWN);
            return Ok(());
        };
        let (across, along) = arc.covers(start, end)?;
        let [x, y, _] = spans;
        for (span, range, shift) in [(x, across, x1.shift), (y, along, y1.shift)] {
            if let (Some(span), Some(shift)) = (span, shift) {
                span.low = span.low.min(range.0 + shift);
                span.high = span.high.max(range.1 + shift);
                span.sure &= sure;
            }
        }
        Ok(())
    }

    fn compare(
        &mut self,
        spans: [Option<Span>; 3],
        extrudes: Extrudes,
        line: u64,
    ) -> Result<(), String> {
        let [_, _, height] = spans;
        let near = height.is_none_or(|z| z.high <= PURGE_HEIGHT);
        for (side, span) in self.volume.0.into_iter().zip(spans) {
            let Some(span) = span else {
                self.doubt(line, UNKNOWN);
                continue;
            };
            let (below, above) = (side.low - span.low, span.high - side.high);
            let over = below.max(above);
            let margin = if side.name == 'Z' && below > above {
                BELOW_BED
            } else {
                MARGIN
            };
            if over <= margin {
                continue;
            }
            let purge = side.name != 'Z' && over <= PURGE_MARGIN;
            if purge && near {
                self.purged = true;
                continue;
            }
            // Whether the wider margin applies is only as certain as the height.
            let sure = span.sure && (!purge || height.is_some_and(|z| z.sure));
            if extrudes != Extrudes::Yes || !sure {
                self.doubt(line, UNSURE);
                continue;
            }
            let (at, ends, limit) = if below > above {
                (span.low, "starts", side.low)
            } else {
                (span.high, "ends", side.high)
            };
            let (name, at, limit, id) = (side.name, mm(at), mm(limit), &self.printer);
            return Err(format!(
                "Line {line} of the G-code extrudes at {name} {at} mm, but this printer's build volume {ends} at {name} {limit} mm, so the file was not prepared. Slice it with a profile for this printer. If the printer can print there, correct build_volume or build_volume_origin for printer {id} in the configuration file, restart Print, and add the file again."
            ));
        }
        Ok(())
    }

    /// What the estimate and the Start question say.
    pub(crate) fn sentence(&self) -> String {
        let not = " The file could not be compared with this printer's build volume:";
        if let Some((line, why)) = self.doubt {
            return format!("{not} line {line} {why}.");
        }
        if !self.seen {
            return format!("{not} Print sees no extruding moves in it.");
        }
        let mut text = format!(
            " Its extruding moves fit this printer's build volume of {}.",
            self.volume.describe()
        );
        if self.purged {
            text.push_str(
                " Some within 1 mm of the bed reach up to 10 mm past its edge, as purge lines do.",
            );
        }
        if self.volume.centered() {
            text.push_str(
                " It was compared with a box: on a round bed, a move past the edge in the corners is not noticed.",
            );
        }
        text.push_str(" Travel moves and the printer's own macros were not compared.");
        text
    }
}

/// The name that a line starts with, in capitals.
fn word(content: &[u8]) -> Vec<u8> {
    let end = content
        .iter()
        .position(|b| b.is_ascii_whitespace() || b";({".contains(b))
        .unwrap_or(content.len());
    content.get(..end).unwrap_or_default().to_ascii_uppercase()
}

fn either(extrudes: bool) -> Extrudes {
    if extrudes {
        Extrudes::Yes
    } else {
        Extrudes::No
    }
}

/// Whether a second command follows on the line. Some printers run it, and some do not.
fn another(rest: &[u8]) -> bool {
    let end = rest.iter().position(|byte| *byte == b';');
    rest.get(..end.unwrap_or(rest.len()))
        .unwrap_or_default()
        .split(u8::is_ascii_whitespace)
        .any(|word| match word.split_first() {
            // A word such as `g29_done` is a name.
            Some((b'G' | b'g' | b'M' | b'm', rest)) => {
                let mut after = rest.iter().skip_while(|b| b.is_ascii_digit());
                rest.first().is_some_and(u8::is_ascii_digit)
                    && after
                        .next()
                        .is_none_or(|b| *b == b'.' || b.is_ascii_alphabetic())
            }
            _ => false,
        })
}

struct Arc {
    clockwise: bool,
    center: (Option<f64>, Option<f64>),
    radius: Option<f64>,
    /// Whether it goes around in full before it ends.
    turns: bool,
}

type Range = (f64, f64);

impl Arc {
    /// The X and Y ranges of the arc, not only of its ends.
    fn covers(&self, from: (f64, f64), to: (f64, f64)) -> Result<(Range, Range), Unread> {
        self.measure(from, to).map(|(x, y, _)| (x, y))
    }

    fn measure(&self, from: (f64, f64), to: (f64, f64)) -> Result<(Range, Range, f64), Unread> {
        let (dx, dy) = (to.0 - from.0, to.1 - from.1);
        let chord = dx.hypot(dy);
        let center = match (self.center, self.radius) {
            ((None, None), Some(radius)) => {
                let half = chord / 2.0;
                // Ends that are a rounding error too far apart are joined by a half circle.
                if half <= 0.0 || radius.abs() < half - 0.01 {
                    return Err(Unread);
                }
                let height = (radius * radius - half * half).max(0.0).sqrt();
                // The short way around, or the long one for a negative radius.
                let left = self.clockwise == (radius < 0.0);
                let height = if left { height } else { -height };
                (
                    from.0 + dx / 2.0 - dy / chord * height,
                    from.1 + dy / 2.0 + dx / chord * height,
                )
            }
            ((None, None), None) | (_, Some(_)) => return Err(Unread),
            ((i, j), None) => (from.0 + i.unwrap_or(0.0), from.1 + j.unwrap_or(0.0)),
        };
        let start = (from.0 - center.0, from.1 - center.1);
        let end = (to.0 - center.0, to.1 - center.1);
        let radius = start.0.hypot(start.1).max(end.0.hypot(end.1));
        if radius <= 0.0 {
            return Err(Unread);
        }
        // Angles along the way the arc turns, from its start.
        let first = start.1.atan2(start.0);
        let along = |angle: f64| {
            let turned = if self.clockwise {
                first - angle
            } else {
                angle - first
            };
            turned.rem_euclid(TAU)
        };
        let sweep = if self.turns || chord < 1e-6 {
            TAU
        } else {
            along(end.1.atan2(end.0))
        };
        let mut across = (from.0.min(to.0), from.0.max(to.0));
        let mut up = (from.1.min(to.1), from.1.max(to.1));
        for (angle, limit) in [
            (0.0, &mut across.1),
            (FRAC_PI_2, &mut up.1),
            (2.0 * FRAC_PI_2, &mut across.0),
            (3.0 * FRAC_PI_2, &mut up.0),
        ] {
            if along(angle) <= sweep {
                let (x, y) = (
                    center.0 + radius * angle.cos(),
                    center.1 + radius * angle.sin(),
                );
                *limit = if angle.sin().abs() < 0.5 { x } else { y };
            }
        }
        Ok((across, up, radius * sweep))
    }
}

/// The same XY arc geometry used for preparation, with helical Z distance.
pub(crate) fn arc_motion(
    from: [f64; 3],
    to: [f64; 3],
    clockwise: bool,
    center: (Option<f64>, Option<f64>),
    radius: Option<f64>,
) -> Option<(f64, [f64; 3], [f64; 3])> {
    let [x0, y0, z0] = from;
    let [x1, y1, z1] = to;
    // Only a remark for the reader: preparation accepts such an arc and takes the larger radius.
    if radius.is_none() {
        let (x, y) = (x0 + center.0.unwrap_or(0.0), y0 + center.1.unwrap_or(0.0));
        if ((x0 - x).hypot(y0 - y) - (x1 - x).hypot(y1 - y)).abs() > 0.01 {
            return None;
        }
    }
    let (x, y, length) = Arc {
        clockwise,
        center,
        radius,
        turns: false,
    }
    .measure((x0, y0), (x1, y1))
    .ok()?;
    Some((
        length.hypot(z1 - z0),
        [x.0, y.0, z0.min(z1)],
        [x.1, y.1, z0.max(z1)],
    ))
}

#[cfg(test)]
#[path = "build_volume_tests.rs"]
mod tests;
