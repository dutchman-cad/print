//! Offers installed preset names while `init` asks for them on a terminal. The names come from
//! the code behind `profiles`, so no slicer is run. The list helps with typing; it never
//! decides which names are allowed.

use super::{slicer_title, Ask};
use crate::slicer::profiles::{
    Doubt, Installed, InstalledName, Kind, Offer, DUPLICATE, DUPLICATE_BUILT_IN,
};
use crate::slicer::Config;

/// How many names are shown at once.
const SHOWN: usize = 20;

pub(super) struct Presets<'a> {
    /// The slicer's name as `profiles` has it: a `[slicers.<name>]` table, or `slicer`.
    table: &'a str,
    slicer: &'a Config,
    offer: Option<Offer>,
    /// The last reason for not showing a list, so it is not repeated for the next question.
    reason: Option<String>,
    /// An empty answer took the name in brackets from a list, so nobody named that preset.
    pub(super) kept_default: bool,
}

impl<'a> Presets<'a> {
    pub(super) fn new(table: &'a str, slicer: &'a Config) -> Self {
        Self {
            table,
            slicer,
            offer: None,
            reason: None,
            kept_default: false,
        }
    }

    /// One preset name, or none after a line saying why there is no list to choose from.
    pub(super) fn pick(
        &mut self,
        ask: &mut dyn Ask,
        kind: Kind,
        prompt: &str,
        default: &str,
    ) -> Result<Option<String>, String> {
        let reason = match self.read(kind) {
            Ok(found) if !found.names.is_empty() => {
                return self.choose(ask, kind, prompt, default, &found).map(Some);
            }
            Ok(found) => format!(
                "No {} presets to choose from in {}, so type the name.{}",
                kind.name(),
                found.folder,
                if found.complete {
                    ""
                } else {
                    " Not every preset could be read; after init, `dutchman-print profiles` says why."
                }
            ),
            Err(err) => crate::terminal_line(&format!(
                "The installed presets cannot be listed, so type the names. {err}"
            )),
        };
        if self.reason.as_ref() != Some(&reason) {
            ask.say(&reason)?;
            self.reason = Some(reason);
        }
        Ok(None)
    }

    /// The printer model of a PrusaSlicer printer preset, if its files say which.
    pub(super) fn printer_model(&mut self, preset: &str) -> Option<String> {
        self.offer().ok()?.printer_model(preset)
    }

    fn read(&mut self, kind: Kind) -> Result<Installed, String> {
        self.offer()?.presets(kind)
    }

    fn offer(&mut self) -> Result<&Offer, String> {
        let offer = match self.offer.take() {
            Some(offer) => offer,
            None => Offer::open(self.table, self.slicer)?,
        };
        Ok(self.offer.insert(offer))
    }

    fn choose(
        &mut self,
        ask: &mut dyn Ask,
        kind: Kind,
        prompt: &str,
        default: &str,
        found: &Installed,
    ) -> Result<String, String> {
        // The user's own first, then enabled ones, otherwise by name.
        let mut all: Vec<&InstalledName> = found.names.iter().collect();
        all.sort_by_key(|preset| match (preset.own, preset.enabled) {
            (true, _) => 0,
            (false, Some(true)) => 1,
            (false, None) => 2,
            (false, Some(false)) => 3,
        });
        ask.say(&format!(
            "Installed {} presets in {}{}:",
            kind.name(),
            found.folder,
            if found.complete {
                ""
            } else {
                " (not every preset could be read)"
            }
        ))?;
        // The names that have a number.
        let mut view = preview(&all);
        show(ask, &view)?;
        if view.len() < all.len() {
            ask.say(&if view.is_empty() {
                format!(
                    "{} {} presets. Type part of the name to list the matching ones.",
                    all.len(),
                    kind.name()
                )
            } else {
                format!(
                    "{} more. Type part of a name to search all {}.",
                    all.len().saturating_sub(view.len()),
                    all.len()
                )
            })?;
        }
        // An answer that was not taken as a name; giving it again uses it as typed.
        let mut last: Option<String> = None;
        // The answer already said not to be in the list.
        let mut unlisted: Option<String> = None;
        loop {
            let answer = ask.line(&format!("{prompt} (number or name) [{default}]: "))?;
            let again = last.as_ref() == Some(&answer);
            if answer.is_empty() {
                self.kept_default |= kind == Kind::Printer;
                if let Some(preset) = exact(&all, default) {
                    self.note_duplicate(ask, kind, preset)?;
                    return Ok(default.to_owned());
                }
                let newer = newer(&all, found, default);
                if !again && !newer.is_empty() {
                    offer_newer(ask, default, &newer, "press Enter again to keep it")?;
                    view = newer;
                    last = Some(answer);
                    continue;
                }
                ask.say(&format!(
                    "{} It is used as it is.",
                    self.not_listed(kind, found, default)
                ))?;
                return Ok(default.to_owned());
            }
            let shown = crate::terminal_line(&answer);
            let digits = answer.bytes().all(|b| b.is_ascii_digit());
            let numbered = answer
                .parse::<usize>()
                .ok()
                .filter(|_| digits)
                .and_then(|n| n.checked_sub(1))
                .and_then(|i| view.get(i))
                .copied();
            if let Some(preset) = numbered.or_else(|| exact(&all, &answer)) {
                if crate::backend::validate_profile_name(&preset.raw).is_ok() {
                    self.note_duplicate(ask, kind, preset)?;
                    return Ok(preset.raw.clone());
                }
                if numbered.is_some() || !again {
                    ask.say(&format!(
                        "Print cannot use the preset \"{}\", because its name has control characters or starts with a hyphen. Rename it in {}, or choose another.",
                        preset.shown,
                        slicer_title(&self.slicer.kind)
                    ))?;
                    last = Some(answer);
                    continue;
                }
            }
            // The config refuses such a name, so it is not taken here either.
            if answer.starts_with('-') {
                ask.say(&format!(
                    "Print cannot use \"{shown}\", because profile names can't start with '-'. Choose another."
                ))?;
                continue;
            }
            if !again {
                let newer = newer(&all, found, &answer);
                if !newer.is_empty() {
                    offer_newer(ask, &answer, &newer, "type the old name again to keep it")?;
                    view = newer;
                    last = Some(answer);
                    continue;
                }
            }
            if !again && all.len() > SHOWN {
                let matching = matching(&all, &answer);
                if !matching.is_empty() {
                    ask.say(&format!(
                        "Names matching \"{shown}\" (to use exactly \"{shown}\", type it again):"
                    ))?;
                    view = preview(&matching);
                    show(ask, &view)?;
                    if view.len() < matching.len() {
                        ask.say(&if view.is_empty() {
                            format!(
                                "{} names match. Add another word to narrow the list.",
                                matching.len()
                            )
                        } else {
                            format!(
                                "{} more match. Add another word to narrow the list.",
                                matching.len().saturating_sub(view.len())
                            )
                        })?;
                    }
                    last = Some(answer);
                    continue;
                }
            }
            if !again && digits && !view.is_empty() {
                ask.say(&format!(
                    "Choose a number from 1 to {}, or type a name. If the preset is named \"{shown}\", type it again.",
                    view.len()
                ))?;
                last = Some(answer);
                continue;
            }
            // In a long list a miss is likely a mistyped search, so it is not used at once.
            if !again && all.len() > SHOWN {
                ask.say(&format!(
                    "{} To use it anyway, type it again, or type other words to search.",
                    self.not_listed(kind, found, &answer)
                ))?;
                unlisted = Some(answer.clone());
                last = Some(answer);
                continue;
            }
            if unlisted.as_ref() != Some(&answer) {
                ask.say(&format!(
                    "{} It is used as it is.",
                    self.not_listed(kind, found, &answer)
                ))?;
            }
            return Ok(answer);
        }
    }

    /// Says that no listed preset has this name, and how sure that is.
    fn not_listed(&self, kind: Kind, found: &Installed, name: &str) -> String {
        let doubt = found.doubt(name);
        let name = crate::terminal_line(name);
        let app = slicer_title(&self.slicer.kind);
        match doubt {
            None => format!(
                "\"{name}\" is not among the {} presets in {}. Check its spelling in {app}.",
                kind.name(),
                found.folder
            ),
            Some(Doubt::Linked) => format!(
                "\"{name}\" could not be checked: links in your preset folder are not followed, so it may be there. Check its spelling in {app}."
            ),
            Some(Doubt::Unread) => format!(
                "\"{name}\" could not be checked: it was not found, but not every preset could be read. Check its spelling in {app}."
            ),
        }
    }

    fn note_duplicate(
        &self,
        ask: &mut dyn Ask,
        kind: Kind,
        preset: &InstalledName,
    ) -> Result<(), String> {
        if !preset.duplicate {
            return Ok(());
        }
        let app = slicer_title(&self.slicer.kind);
        let fix = if preset.own {
            format!("Rename one in {app} before the first job.")
        } else {
            format!(
                "Before the first job, save a copy under a new name in {app} and use that name."
            )
        };
        ask.say(&format!(
            "More than one {} preset is named \"{}\", so Print cannot tell them apart. {fix}",
            kind.name(),
            preset.shown
        ))
    }
}

/// The preset with this name; one written with control characters is found as it is shown.
fn exact<'a>(all: &[&'a InstalledName], name: &str) -> Option<&'a InstalledName> {
    all.iter()
        .find(|preset| preset.raw == name)
        .or_else(|| all.iter().find(|preset| preset.shown.trim() == name))
        .copied()
}

/// The listed presets that had `old` as their name.
fn newer<'a>(all: &[&'a InstalledName], found: &Installed, old: &str) -> Vec<&'a InstalledName> {
    found
        .renamed
        .iter()
        .filter(|(was, _)| was == old)
        .filter_map(|(_, new)| all.iter().find(|preset| preset.raw == *new).copied())
        .take(SHOWN)
        .collect()
}

fn offer_newer(
    ask: &mut dyn Ask,
    old: &str,
    newer: &[&InstalledName],
    keep: &str,
) -> Result<(), String> {
    ask.say(&format!(
        "\"{}\" is an old name. Choose the new one by its number, or {keep}.",
        crate::terminal_line(old)
    ))?;
    show(ask, newer)
}

/// The names that have every word of `search` in them, in upper or lower case.
fn matching<'a>(all: &[&'a InstalledName], search: &str) -> Vec<&'a InstalledName> {
    let search = search.to_lowercase();
    all.iter()
        .copied()
        .filter(|preset| {
            let name = preset.shown.to_lowercase();
            search.split_whitespace().all(|word| name.contains(word))
        })
        .collect()
}

/// What to list of `names`: all of a short list; of a long one the user's own and the enabled
/// presets, or only their own, where those are few. Otherwise none, not an arbitrary part.
fn preview<'a>(names: &[&'a InstalledName]) -> Vec<&'a InstalledName> {
    if names.len() <= SHOWN {
        return names.to_vec();
    }
    let only = |keep: fn(&InstalledName) -> bool| -> Vec<&'a InstalledName> {
        names
            .iter()
            .copied()
            .filter(|preset| keep(preset))
            .collect()
    };
    let first = only(|preset| preset.own || preset.enabled == Some(true));
    if !first.is_empty() && first.len() <= SHOWN {
        return first;
    }
    let own = only(|preset| preset.own);
    if own.len() <= SHOWN {
        own
    } else {
        Vec::new()
    }
}

/// Numbers the names. A mark is added only where it tells some of them from the others.
fn show(ask: &mut dyn Ask, names: &[&InstalledName]) -> Result<(), String> {
    let mixed = names.iter().any(|preset| !preset.own);
    let some_enabled = names.iter().any(|preset| preset.enabled != Some(false));
    for (index, preset) in names.iter().enumerate() {
        let own = if preset.own && mixed { "  (own)" } else { "" };
        let off = if preset.enabled == Some(false) && some_enabled {
            "  (not enabled)"
        } else {
            ""
        };
        let twice = match (preset.duplicate, preset.own) {
            (false, _) => "",
            (true, true) => DUPLICATE,
            (true, false) => DUPLICATE_BUILT_IN,
        };
        ask.say(&format!(
            "{:>3}. {}{own}{off}{twice}",
            index.saturating_add(1),
            preset.shown
        ))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use super::super::{build_onto, read_certificate, Existing, Flags};
    use super::*;
    use std::path::{Path, PathBuf};

    struct Script {
        answers: std::collections::VecDeque<String>,
        shown: String,
    }

    impl Ask for Script {
        fn say(&mut self, text: &str) -> Result<(), String> {
            self.shown.push_str(text);
            self.shown.push('\n');
            Ok(())
        }
        fn line(&mut self, prompt: &str) -> Result<String, String> {
            self.shown.push_str(prompt);
            self.shown.push('\n');
            self.answers.pop_front().ok_or("end of input".into())
        }
        fn secret(&mut self, prompt: &str) -> Result<String, String> {
            self.line(prompt)
        }
    }

    fn slicer(kind: &str, root: &Path) -> Config {
        Config {
            kind: kind.into(),
            // Never an installed slicer.
            path: Some(root.join("absent-slicer")),
            datadir: Some(root.to_path_buf()),
            definition: None,
            settings: Vec::new(),
            timeout_seconds: 600,
        }
    }

    /// Asks for a filament preset; every scripted answer must be used.
    fn pick(slicer: &Config, answers: &[&str]) -> (Option<String>, String) {
        let mut script = Script {
            answers: answers.iter().map(|a| (*a).to_owned()).collect(),
            shown: String::new(),
        };
        let picked = Presets::new("slicer", slicer)
            .pick(&mut script, Kind::Filament, "Filament preset", "Default")
            .unwrap();
        assert!(script.answers.is_empty(), "{}", script.shown);
        (picked, script.shown)
    }

    fn picked(slicer: &Config, answers: &[&str]) -> (String, String) {
        let (name, shown) = pick(slicer, answers);
        (name.unwrap(), shown)
    }

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn prusa(root: &Path, folder: &str, names: &[&str]) {
        for name in names {
            write(&root.join(folder).join(format!("{name}.ini")), "");
        }
    }

    /// One Orca filament preset; `json` is the text between the braces.
    fn orca(root: &Path, file: &str, json: &str) {
        write(
            &root.join("user/default/filament").join(file),
            &format!("{{{json}}}"),
        );
    }

    #[test]
    fn a_number_or_an_exact_name_picks_without_a_warning() {
        let dir = tempfile::tempdir().unwrap();
        prusa(dir.path(), "filament", &["Blue PLA", "Default", "Red PLA"]);
        let slicer = slicer("prusaslicer", dir.path());
        for (answer, name) in [("3", "Red PLA"), ("Blue PLA", "Blue PLA"), ("", "Default")] {
            let (got, shown) = picked(&slicer, &[answer]);
            assert_eq!(got, name);
            assert!(shown.contains("  1. Blue PLA\n  2. Default\n  3. Red PLA\n"));
            assert!(shown.contains("Filament preset (number or name) [Default]: "));
            // No bundle was read, so the list may lack built-in names.
            assert!(shown.contains("(not every preset could be read)"));
            assert!(!shown.contains("was not found"), "{shown}");
        }
    }

    #[test]
    fn a_name_outside_the_list_is_used_after_one_warning() {
        let dir = tempfile::tempdir().unwrap();
        prusa(dir.path(), "filament", &["Red PLA"]);
        let slicer = slicer("prusaslicer", dir.path());
        // Part of a listed name is a name too: a short list needs no narrowing.
        for (answer, name) in [
            ("Red", "Red"),
            ("Gone\u{1b}[2J", "Gone\u{1b}[2J"),
            ("", "Default"),
        ] {
            let (got, shown) = picked(&slicer, &[answer]);
            assert_eq!(got, name);
            assert_eq!(shown.matches("could not be checked").count(), 1, "{shown}");
            assert!(!shown.contains('\u{1b}'));
        }
        for number in ["0", "2"] {
            let (got, shown) = picked(&slicer, &[number, "1"]);
            assert_eq!(got, "Red PLA");
            assert!(shown.contains("Choose a number from 1 to 1"));
            let (got, _) = picked(&slicer, &[number, number]);
            assert_eq!(got, number);
        }
    }

    #[test]
    fn a_name_the_config_refuses_is_not_taken() {
        let dir = tempfile::tempdir().unwrap();
        bundle(dir.path(), "[filament:PLA]\n");
        let slicer = slicer("prusaslicer", dir.path());
        let name = "- default FFF -";
        // Giving it again does not use it either.
        let (got, shown) = picked(&slicer, &[name, name, "1"]);
        assert_eq!(got, "PLA");
        assert_eq!(shown.matches("can't start with '-'").count(), 2, "{shown}");
        assert!(!shown.contains("It is used as it is."), "{shown}");
    }

    #[cfg(unix)]
    #[test]
    fn only_a_name_a_link_may_hold_is_left_unchecked() {
        let dir = tempfile::tempdir().unwrap();
        bundle(dir.path(), "[filament:PLA]\n");
        write(&dir.path().join("outside.ini"), "");
        std::fs::create_dir(dir.path().join("filament")).unwrap();
        std::os::unix::fs::symlink(
            dir.path().join("outside.ini"),
            dir.path().join("filament/Linked.ini"),
        )
        .unwrap();
        let slicer = slicer("prusaslicer", dir.path());
        let (_, shown) = picked(&slicer, &["Linked"]);
        assert!(
            shown.contains("(not every preset could be read)"),
            "{shown}"
        );
        assert!(shown.contains("are not followed"), "{shown}");
        assert!(!shown.contains("is not among"), "{shown}");
        let (_, shown) = picked(&slicer, &["Gone"]);
        assert!(shown.contains("is not among"), "{shown}");
    }

    /// A PrusaSlicer folder with one vendor bundle, so every preset is read.
    fn bundle(root: &Path, text: &str) {
        write(&root.join("vendor/Acme.ini"), text);
    }

    /// `count` filament sections named `Brand 01` and so on.
    fn brands(count: usize) -> String {
        (1..=count)
            .map(|n| format!("[filament:Brand {n:02}]\n"))
            .collect()
    }

    #[test]
    fn a_long_list_shows_no_arbitrary_part_and_is_narrowed_by_words() {
        let dir = tempfile::tempdir().unwrap();
        bundle(
            dir.path(),
            &format!("{}[filament:Zed PETG]\n[filament:Zed PLA]\n", brands(30)),
        );
        let slicer = slicer("prusaslicer", dir.path());

        let (got, shown) = picked(&slicer, &["zed", "2"]);
        assert_eq!(got, "Zed PLA");
        assert!(shown.contains("32 filament presets. Type part of the name"));
        assert!(!shown.contains("Brand"), "{shown}");
        assert!(shown.contains("  1. Zed PETG\n  2. Zed PLA\n"));

        // Still too many, then every word must be in the name, in any order.
        let (got, shown) = picked(&slicer, &["brand", "PLA zed", "1"]);
        assert_eq!(got, "Zed PLA");
        assert!(
            shown.contains("30 names match. Add another word"),
            "{shown}"
        );
        assert!(shown.contains("  1. Zed PLA\nFilament preset"), "{shown}");
        let (got, _) = picked(&slicer, &["brand", "Brand 29"]);
        assert_eq!(got, "Brand 29");

        // Part of a listed name can still be given as it is.
        let (got, shown) = picked(&slicer, &["Zed", "Zed"]);
        assert_eq!(got, "Zed");
        assert_eq!(shown.matches("is not among").count(), 1, "{shown}");

        // A search that matches nothing is not taken at once, and is warned about once.
        let (got, shown) = picked(&slicer, &["Nothing like it", "zed", "1"]);
        assert_eq!(got, "Zed PETG");
        assert!(shown.contains("\"Nothing like it\" is not among the filament presets in "));
        let (got, shown) = picked(&slicer, &["Nothing like it", "Nothing like it"]);
        assert_eq!(got, "Nothing like it");
        assert_eq!(shown.matches("is not among").count(), 1, "{shown}");
    }

    #[test]
    fn own_and_enabled_presets_come_first_and_are_marked_where_it_helps() {
        let dir = tempfile::tempdir().unwrap();
        bundle(dir.path(), &brands(30));
        prusa(dir.path(), "filament", &["My PLA"]);
        write(
            &dir.path().join("PrusaSlicer.ini"),
            "[filaments]\nBrand 25 = 1\n",
        );
        let slicer = slicer("prusaslicer", dir.path());
        let (got, shown) = picked(&slicer, &["2"]);
        assert_eq!(got, "Brand 25");
        assert!(
            shown.contains("  1. My PLA  (own)\n  2. Brand 25\n29 more."),
            "{shown}"
        );
        // Only not-enabled names match, so saying so would not help to choose.
        let (got, shown) = picked(&slicer, &["brand 30", "1"]);
        assert_eq!(got, "Brand 30");
        assert!(shown.contains("  1. Brand 30\n"), "{shown}");
        let (_, shown) = picked(&slicer, &["brand 2", "1"]);
        assert!(
            shown.contains("  1. Brand 25\n  2. Brand 02  (not enabled)\n"),
            "{shown}"
        );
    }

    #[test]
    fn an_old_name_offers_the_new_one() {
        let dir = tempfile::tempdir().unwrap();
        bundle(
            dir.path(),
            "[filament:New PLA]\nrenamed_from = \"Old PLA\";Default\n",
        );
        let slicer = slicer("prusaslicer", dir.path());
        for answers in [["Old PLA", "1"], ["", "1"]] {
            let (got, shown) = picked(&slicer, &answers);
            assert_eq!(got, "New PLA");
            assert!(shown.contains("is an old name."), "{shown}");
        }
        for (answers, name) in [(["Old PLA", "Old PLA"], "Old PLA"), (["", ""], "Default")] {
            let (got, shown) = picked(&slicer, &answers);
            assert_eq!(got, name);
            assert_eq!(shown.matches("is not among").count(), 1, "{shown}");
        }
    }

    #[test]
    fn orca_marks_ambiguous_names_and_leaves_out_base_presets() {
        let dir = tempfile::tempdir().unwrap();
        orca(dir.path(), "a.json", "\"name\":\"Twice\"");
        orca(dir.path(), "b.json", "\"name\":\"Twice\"");
        orca(
            dir.path(),
            "c.json",
            "\"name\":\"common\",\"instantiation\":\"false\"",
        );
        let slicer = slicer("orcaslicer", dir.path());
        for answer in ["1", "Twice"] {
            let (got, shown) = picked(&slicer, &[answer]);
            assert_eq!(got, "Twice");
            assert!(shown.contains(&format!("  1. Twice{DUPLICATE}\nFilament")));
            assert!(shown.contains("More than one filament preset is named \"Twice\""));
            assert!(!shown.contains("common"));
        }
    }

    #[test]
    fn control_characters_are_not_shown_and_such_a_preset_is_not_written() {
        let dir = tempfile::tempdir().unwrap();
        orca(dir.path(), "a.json", "\"name\":\"Bad\\u001b[2J\\n\"");
        orca(dir.path(), "b.json", "\"name\":\"Good\"");
        let slicer = slicer("orcaslicer", dir.path());
        let (got, shown) = picked(&slicer, &["1", "1", "Bad[2J", "2"]);
        assert_eq!(got, "Good");
        assert!(shown.contains("  1. Bad[2J\n  2. Good\n"));
        assert!(!shown.contains('\u{1b}'));
        assert_eq!(shown.matches("Print cannot use the preset").count(), 3);
        // Another preset can have that name as shown, so typing it twice uses it.
        let (got, _) = picked(&slicer, &["Bad[2J", "Bad[2J"]);
        assert_eq!(got, "Bad[2J");
    }

    #[test]
    fn without_a_list_one_line_says_why() {
        let dir = tempfile::tempdir().unwrap();
        for kind in ["prusaslicer", "orcaslicer"] {
            let (got, shown) = pick(&slicer(kind, &dir.path().join("gone")), &[]);
            assert_eq!(got, None);
            assert!(shown.contains("data folder at"), "{shown}");
            assert_eq!(shown.lines().count(), 1);

            let (got, shown) = pick(&slicer(kind, dir.path()), &[]);
            assert_eq!(got, None);
            assert!(shown.starts_with("No filament presets to choose from in "));
            assert_eq!(shown.lines().count(), 1);
        }
        // A file where a folder should be cannot be read as one.
        write(&dir.path().join("user"), "");
        let (got, shown) = pick(&slicer("orcaslicer", dir.path()), &[]);
        assert_eq!(got, None);
        assert!(shown.contains("cannot be listed"), "{shown}");
        assert_eq!(shown.lines().count(), 1);
    }

    /// `init --add` to a file whose slicer has the data folder `root`.
    fn add(root: &Path, flags: Flags, answers: &[&str]) -> (crate::config::Config, String) {
        let (config, shown, _) = add_setup(root, flags, answers);
        (config, shown)
    }

    /// `add`, also saying whether `init` ends with the line about sliced files. A model given
    /// in `flags` is kept, and then only the answers that are needed are asked for.
    fn add_setup(
        root: &Path,
        flags: Flags,
        answers: &[&str],
    ) -> (crate::config::Config, String, bool) {
        let text = format!(
            "[backend]\nkind = \"printers\"\n[slicer]\nkind = \"prusaslicer\"\npath = '{}'\ndatadir = '{}'\n",
            root.join("absent-slicer").display(),
            root.display()
        );
        let existing = Existing {
            target: PathBuf::new(),
            config: crate::config::Config::from_text(&text, None).unwrap(),
            text,
        };
        let flags = Flags {
            kind: Some("octoprint".into()),
            url: Some("http://127.0.0.1:1".into()),
            api_key: Some("synthetic".into()),
            name: Some("Bench".into()),
            id: Some("bench".into()),
            model: flags.model.clone().or(Some("Bench".into())),
            slicer: Some("prusaslicer".into()),
            ..flags
        };
        let mut script = Script {
            answers: answers.iter().map(|a| (*a).to_owned()).collect(),
            shown: String::new(),
        };
        let setup = build_onto(
            &flags,
            Some(&mut script),
            Some(&existing),
            &read_certificate,
        )
        .unwrap();
        assert!(script.answers.is_empty(), "{}", script.shown);
        let config = crate::config::Config::from_text(&setup.text, None).unwrap();
        (config, script.shown, setup.sliced_hint)
    }

    #[test]
    fn init_reads_the_slicer_table_of_the_file_and_writes_the_picked_names() {
        let dir = tempfile::tempdir().unwrap();
        prusa(dir.path(), "printer", &["My printer"]);
        prusa(dir.path(), "print", &["Draft", "Fine"]);
        prusa(dir.path(), "filament", &["Red PLA"]);
        let (config, _) = add(dir.path(), Flags::default(), &["1", "2", "Red PLA"]);
        let printer = &config.printers[0];
        assert_eq!(printer.printer_profile.as_deref(), Some("My printer"));
        assert_eq!(printer.print_profile.as_deref(), Some("Fine"));
        assert_eq!(printer.filament_profile.as_deref(), Some("Red PLA"));

        // A name given as a flag is taken as it is, without a list.
        let flags = Flags {
            print_profile: Some("From a flag".into()),
            ..Flags::default()
        };
        let (config, shown) = add(dir.path(), flags, &["1", "1"]);
        let printer = &config.printers[0];
        assert_eq!(printer.print_profile.as_deref(), Some("From a flag"));
        assert!(!shown.contains("Draft"), "{shown}");
    }

    #[test]
    fn init_without_a_data_folder_asks_as_before_and_says_why_once() {
        let dir = tempfile::tempdir().unwrap();
        let answers = ["Typed", "", "Typed too"];
        let (config, shown) = add(&dir.path().join("gone"), Flags::default(), &answers);
        let printer = &config.printers[0];
        assert_eq!(printer.printer_profile.as_deref(), Some("Typed"));
        assert_eq!(
            printer.print_profile.as_deref(),
            Some("0.20mm QUALITY @MINI")
        );
        assert_eq!(printer.filament_profile.as_deref(), Some("Typed too"));
        assert_eq!(shown.matches("cannot be listed").count(), 1, "{shown}");
        assert!(shown.contains("\nPrint preset [0.20mm QUALITY @MINI]: \n"));
    }

    /// Adds a printer whose printer preset is `preset`, answering the preset questions on a
    /// terminal, with all three presets taken from flags.
    fn chosen(root: &Path, preset: &str, model: &str) -> (crate::config::Config, bool) {
        let flags = Flags {
            printer_profile: Some(preset.into()),
            print_profile: Some("Fine".into()),
            filament_profile: Some("PLA".into()),
            model: Some(model.into()),
            ..Flags::default()
        };
        let (config, _, hint) = add_setup(root, flags, &[]);
        (config, hint)
    }

    fn sliced_for(config: &crate::config::Config) -> Vec<String> {
        config.printers[0].sliced_for.clone()
    }

    #[test]
    fn the_chosen_presets_model_is_written_from_its_own_or_inherited_line() {
        let dir = tempfile::tempdir().unwrap();
        bundle(
            dir.path(),
            "[printer:*common*]\nprinter_model = MINI\n\
             [printer:*other*]\nprinter_model = MK4\n\
             [printer:*plain*]\n\
             [printer:Direct]\nprinter_model = XL\n\
             [printer:Inherited]\ninherits = *common*; *plain*\n\
             [printer:Disagrees]\ninherits = *common*; *other*\n\
             [printer:Orphan]\ninherits = *gone*\n\
             [printer:Loop]\ninherits = Loop\n\
             [printer:Bare]\n",
        );
        for (preset, model) in [("Direct", "XL"), ("Inherited", "MINI")] {
            let (config, hint) = chosen(dir.path(), preset, "OctoPrint printer");
            assert_eq!(sliced_for(&config), [model]);
            assert!(!hint);
        }
        for preset in ["Disagrees", "Orphan", "Loop", "Bare", "Not installed"] {
            let (config, hint) = chosen(dir.path(), preset, "OctoPrint printer");
            assert!(sliced_for(&config).is_empty(), "{preset}");
            assert!(hint, "{preset}");
            // A typed model needs no line.
            assert!(!chosen(dir.path(), preset, "MK3S").1);
        }
    }

    #[test]
    fn an_own_presets_model_is_read_and_must_agree_with_a_built_in_one() {
        let dir = tempfile::tempdir().unwrap();
        write(
            &dir.path().join("printer/Mine.ini"),
            "# saved\nprinter_model = MINI\n",
        );
        let (config, _) = chosen(dir.path(), "Mine", "OctoPrint printer");
        assert_eq!(sliced_for(&config), ["MINI"]);
        bundle(dir.path(), "[printer:Mine]\nprinter_model = MK4\n");
        assert!(sliced_for(&chosen(dir.path(), "Mine", "OctoPrint printer").0).is_empty());
        // A path is not a preset name.
        write(&dir.path().join("out.ini"), "printer_model = MINI\n");
        assert!(sliced_for(&chosen(dir.path(), "../out", "OctoPrint printer").0).is_empty());
    }

    #[test]
    fn a_model_that_is_not_a_plain_name_is_not_written() {
        let long = "a".repeat(200);
        for value in [
            "",
            "A\"]\nkind = \"x",
            "\"MINI\"",
            "MI'NI",
            "MI\rNI",
            "MI\u{1b}[2JNI",
            "MI\u{202e}NI",
            long.as_str(),
        ] {
            let dir = tempfile::tempdir().unwrap();
            write(
                &dir.path().join("printer/Mine.ini"),
                &format!("printer_model = {value}\n"),
            );
            let (config, hint) = chosen(dir.path(), "Mine", "OctoPrint printer");
            assert!(sliced_for(&config).is_empty(), "{value:?}");
            assert!(hint);
        }
    }

    #[test]
    fn an_example_preset_left_in_place_writes_no_model() {
        let dir = tempfile::tempdir().unwrap();
        let name = "Original Prusa MINI & MINI+";
        bundle(
            dir.path(),
            &format!("[printer:{name}]\nprinter_model = MINI\n[print:Fine]\n[filament:PLA]\n"),
        );
        // Enter keeps the example; its number names it.
        let (config, _) = add(dir.path(), Flags::default(), &["", "1", "1"]);
        assert!(sliced_for(&config).is_empty());
        let (config, _) = add(dir.path(), Flags::default(), &["1", "1", "1"]);
        assert_eq!(sliced_for(&config), ["MINI"]);
    }
}
