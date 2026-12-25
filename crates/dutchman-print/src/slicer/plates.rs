//! The plates of an OrcaSlicer project, read before slicing.
//!
//! Seen with the Flatpak of OrcaSlicer 2.3.0: `--slice=0` refuses the whole project when one plate
//! has nothing to print, and `--slice=2` slices plate 2 only, whatever the others hold. Its sliced
//! 3MF then has only the parts of that plate, so the parts are counted here.

use std::collections::HashMap;
use std::io::Read;
use std::path::Path;

use super::parts::{is, named, tags, MAX_MODEL, MODEL};

const SETTINGS: &str = "Metadata/model_settings.config";
const MAX_SETTINGS: u64 = 64 << 20;
/// The most plates or parts of a project that are looked at.
const MAX_COUNT: usize = 100_000;

/// The one plate to slice in a project that has a plate with nothing to print.
#[derive(Debug, PartialEq)]
pub(super) struct Choice {
    pub(super) plate: u32,
    /// How many plates have something to print.
    pub(super) plates: usize,
    /// The parts that the sliced file should have: those of the plate, and those on no plate.
    pub(super) wanted: usize,
}

/// Nothing when every plate has a part, when none has one, or when that is not clear. The slicer
/// then gets the whole project.
pub(super) fn choose(project: &Path) -> Option<Choice> {
    let mut zip = super::output::open_zip(project).ok()?;
    let plates = plates(zip.by_name(SETTINGS).ok()?.take(MAX_SETTINGS))?;
    let items = items(zip.by_name(MODEL).ok()?.take(MAX_MODEL))?;
    pick(&plates, &items)
}

/// A part of the model: the number of its object, and which copy of that object it is.
type Part = (u32, u32);

fn pick(plates: &[(u32, Vec<Part>)], items: &HashMap<Part, bool>) -> Option<Choice> {
    let mut counts = Vec::new();
    for (plate, parts) in plates {
        let mut count = 0usize;
        for part in parts {
            // A part that is not in the model means that this file is read wrongly here.
            count = count.checked_add(usize::from(*items.get(part)?))?;
        }
        counts.push((*plate, count));
    }
    let full: Vec<_> = counts.iter().filter(|(_, count)| *count > 0).collect();
    if full.len() == counts.len() {
        return None;
    }
    let (plate, count) = **full.iter().min_by_key(|(plate, _)| *plate)?;
    let placed = counts
        .iter()
        .try_fold(0usize, |sum, (_, count)| sum.checked_add(*count))?;
    let printed = items.values().filter(|printed| **printed).count();
    Some(Choice {
        plate,
        plates: full.len(),
        wanted: count.checked_add(printed.checked_sub(placed)?)?,
    })
}

fn number(tag: &[u8], name: &str) -> Option<u32> {
    let text = String::from_utf8_lossy(tag);
    let word = text
        .split_ascii_whitespace()
        .find_map(|word| word.strip_prefix(name)?.strip_prefix('='))?;
    word.trim_end_matches('/')
        .trim_matches(['"', '\''])
        .parse()
        .ok()
}

/// The number of each plate, and the parts on it.
fn plates(settings: impl Read) -> Option<Vec<(u32, Vec<Part>)>> {
    let mut plates = Vec::new();
    let mut plate: Option<(Option<u32>, Vec<Part>)> = None;
    let mut part: Option<(Option<u32>, Option<u32>)> = None;
    let mut parts = 0usize;
    let mut clear = true;
    tags(settings, |tag| {
        if named(tag, b"plate") {
            clear &= plate.is_none();
            plate = Some((None, Vec::new()));
        } else if named(tag, b"/plate") {
            match plate.take() {
                Some((Some(number), parts)) if number > 0 && plates.len() < MAX_COUNT => {
                    plates.push((number, parts));
                }
                _ => clear = false,
            }
        } else if named(tag, b"model_instance") {
            part = Some((None, None));
        } else if named(tag, b"/model_instance") {
            parts = parts.saturating_add(1);
            match (part.take(), &mut plate) {
                (Some((Some(object), Some(copy))), Some((_, list))) if parts <= MAX_COUNT => {
                    list.push((object, copy));
                }
                _ => clear = false,
            }
        } else if named(tag, b"metadata") {
            match (&mut part, &mut plate) {
                (Some((object, _)), _) if is(tag, "key", "object_id") => {
                    *object = number(tag, "value");
                }
                (Some((_, copy)), _) if is(tag, "key", "instance_id") => {
                    *copy = number(tag, "value");
                }
                (None, Some((of, _))) if is(tag, "key", "plater_id") => {
                    *of = number(tag, "value");
                }
                _ => (),
            }
        }
    })?;
    (clear && plate.is_none() && !plates.is_empty()).then_some(plates)
}

/// Every part of the model, and whether it is switched on.
fn items(model: impl Read) -> Option<HashMap<Part, bool>> {
    let mut copies: HashMap<u32, u32> = HashMap::new();
    let mut items = HashMap::new();
    let mut clear = true;
    tags(model, |tag| {
        if !named(tag, b"item") {
            return;
        }
        let Some(object) = number(tag, "objectid").filter(|_| items.len() < MAX_COUNT) else {
            clear = false;
            return;
        };
        let copy = copies.entry(object).or_default();
        items.insert((object, *copy), !is(tag, "printable", "0"));
        *copy = copy.saturating_add(1);
    })?;
    clear.then_some(items)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn settings(plates: &[&[Part]]) -> String {
        let mut text = String::from("<?xml version=\"1.0\"?><config><object id=\"2\"><metadata key=\"name\" value=\"a\"/></object>");
        for (index, parts) in plates.iter().enumerate() {
            text.push_str(&format!("<plate>\n <metadata key=\"plater_id\" value=\"{}\"/>\n <metadata key=\"plater_name\" value=\"\"/>", index + 1));
            for (object, copy) in *parts {
                text.push_str(&format!("<model_instance><metadata key=\"object_id\" value=\"{object}\"/><metadata key=\"instance_id\" value=\"{copy}\"/><metadata key=\"identify_id\" value=\"9\"/></model_instance>"));
            }
            text.push_str("</plate>");
        }
        text + "</config>"
    }

    fn model(items: &[(u32, bool)]) -> String {
        let items: String = items
            .iter()
            .map(|(object, on)| {
                let on = u8::from(*on);
                format!("<item objectid=\"{object}\" printable=\"{on}\"/>")
            })
            .collect();
        format!("<model><build>{items}</build></model>")
    }

    fn chosen(of: &[&[Part]], parts: &[(u32, bool)]) -> Option<(u32, usize, usize)> {
        let plates = plates(settings(of).as_bytes()).unwrap();
        let items = items(model(parts).as_bytes()).unwrap();
        pick(&plates, &items).map(|choice| (choice.plate, choice.plates, choice.wanted))
    }

    #[test]
    fn a_project_with_an_empty_plate_gets_its_first_plate_with_parts() {
        let two = [(2, true), (4, true)];
        // Every plate has a part, or none has.
        assert_eq!(chosen(&[&[(2, 0)], &[(4, 0)]], &two), None);
        assert_eq!(chosen(&[&[], &[]], &[]), None);
        // The empty plate is last, first, or in the middle.
        assert_eq!(chosen(&[&[(2, 0), (4, 0)], &[]], &two), Some((1, 1, 2)));
        assert_eq!(chosen(&[&[], &[(2, 0), (4, 0)]], &two), Some((2, 1, 2)));
        assert_eq!(chosen(&[&[(2, 0)], &[], &[(4, 0)]], &two), Some((1, 2, 1)));
        // Copies of one object on two plates, with the first one switched off.
        let copies = [(2, false), (2, true)];
        assert_eq!(chosen(&[&[(2, 0)], &[(2, 1)]], &copies), Some((2, 1, 1)));
        // A part on no plate should be missed.
        assert_eq!(chosen(&[&[(2, 0)], &[]], &two), Some((1, 1, 2)));
        // A plate names a part that the model does not have.
        assert_eq!(chosen(&[&[(7, 0)], &[]], &two), None);
    }

    #[test]
    fn an_unclear_project_has_no_answer() {
        for text in [
            "",
            "<config></config>",
            "<plate></plate>",
            "<plate><metadata key=\"plater_id\" value=\"0\"/></plate>",
            "<plate><metadata key=\"plater_id\" value=\"-1\"/></plate>",
            "<plate><metadata key=\"plater_id\" value=\"1\"/>",
            "<plate><metadata key=\"plater_id\" value=\"1\"/><model_instance></model_instance></plate>",
            "</model_instance><plate><metadata key=\"plater_id\" value=\"1\"/></plate>",
        ] {
            assert_eq!(plates(text.as_bytes()), None, "{text}");
        }
        assert_eq!(items(&b"<item/>"[..]), None);
        assert_eq!(items(&b"<item objectid=\"x\"/>"[..]), None);
    }
}
