//! Offers installed preset names while `init` asks for them on a terminal. The names come from
//! the code behind `profiles`, so no slicer is run. The list helps with typing; it never
//! decides which names are allowed.

use super::{slicer_title, Ask};
use crate::slicer::profiles::{self, Installed, InstalledName, Kind, DUPLICATE};
use crate::slicer::Config;

/// How many names are shown at once.
const SHOWN: usize = 20;

pub(super) struct Presets<'a> {
    /// The slicer's name as `profiles` has it: a `[slicers.<name>]` table, or `slicer`.
    table: &'a str,
    slicer: &'a Config,
    /// The last reason for not showing a list, so it is not repeated for the next question.
    reason: Option<String>,
}

impl<'a> Presets<'a> {
    pub(super) fn new(table: &'a str, slicer: &'a Config) -> Self {
        Self {
            table,
            slicer,
            reason: None,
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
        let reason = match profiles::installed(self.table, self.slicer, kind) {
            Ok(found) if !found.names.is_empty() => {
                return self.choose(ask, kind, prompt, default, &found).map(Some);
            }
            Ok(found) => format!(
                "No {} presets to choose from in {}, so type the name.{}",
                kind.name(),
                found.folder,
                if self.lists_system_presets() {
                    ""
                } else {
                    " PrusaSlicer system presets are not listed yet."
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

    fn lists_system_presets(&self) -> bool {
        self.slicer.kind == "orcaslicer"
    }

    fn choose(
        &self,
        ask: &mut dyn Ask,
        kind: Kind,
        prompt: &str,
        default: &str,
        found: &Installed,
    ) -> Result<String, String> {
        let all: Vec<&InstalledName> = found.names.iter().collect();
        ask.say(&format!(
            "Installed {} presets in {}{}:",
            kind.name(),
            found.folder,
            if self.lists_system_presets() {
                ""
            } else {
                " (system presets are not listed yet)"
            }
        ))?;
        show(ask, &all)?;
        let mut view = all.clone();
        // An answer that was not taken as a name; giving it again uses it as typed.
        let mut last: Option<String> = None;
        loop {
            let answer = ask.line(&format!("{prompt} (number or name) [{default}]: "))?;
            if answer.is_empty() {
                match exact(&all, default) {
                    Some(preset) => self.note_duplicate(ask, kind, preset)?,
                    None => self.warn(ask, default)?,
                }
                return Ok(default.to_owned());
            }
            let shown = crate::terminal_line(&answer);
            let again = last.as_ref() == Some(&answer);
            let digits = answer.bytes().all(|b| b.is_ascii_digit());
            let numbered = answer
                .parse::<usize>()
                .ok()
                .filter(|_| digits)
                .and_then(|n| n.checked_sub(1))
                .and_then(|i| view.iter().take(SHOWN).nth(i))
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
            if !again && all.len() > SHOWN {
                let part = answer.to_lowercase();
                let matching: Vec<_> = all
                    .iter()
                    .copied()
                    .filter(|preset| preset.shown.to_lowercase().contains(&part))
                    .collect();
                if !matching.is_empty() {
                    ask.say(&format!(
                        "Names with \"{shown}\" in them (to use exactly \"{shown}\", type it again):"
                    ))?;
                    show(ask, &matching)?;
                    view = matching;
                    last = Some(answer);
                    continue;
                }
            }
            if !again && digits {
                ask.say(&format!(
                    "Choose a number from 1 to {}, or type a name. If the preset is named \"{shown}\", type it again.",
                    view.len().min(SHOWN)
                ))?;
                last = Some(answer);
                continue;
            }
            self.warn(ask, &answer)?;
            return Ok(answer);
        }
    }

    fn warn(&self, ask: &mut dyn Ask, name: &str) -> Result<(), String> {
        ask.say(&format!(
            "\"{}\" could not be found in the list, and is used as it is. {}",
            crate::terminal_line(name),
            if self.lists_system_presets() {
                "Check its spelling in OrcaSlicer before the first job."
            } else {
                "If it is not a PrusaSlicer system preset, check its spelling before the first job."
            }
        ))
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
        ask.say(&format!(
            "More than one {} preset is named \"{}\", so Print cannot tell them apart. Rename one in {} before the first job.",
            kind.name(),
            preset.shown,
            slicer_title(&self.slicer.kind)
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

fn show(ask: &mut dyn Ask, names: &[&InstalledName]) -> Result<(), String> {
    for (index, preset) in names.iter().take(SHOWN).enumerate() {
        let mark = if preset.duplicate { DUPLICATE } else { "" };
        ask.say(&format!("{:>3}. {}{mark}", index + 1, preset.shown))?;
    }
    if names.len() > SHOWN {
        ask.say(&format!(
            "Showing {SHOWN} of {}. Type part of a name to narrow the list.",
            names.len()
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
            assert!(shown.contains("system presets are not listed yet"));
            assert!(!shown.contains("could not be found"), "{shown}");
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
            assert_eq!(shown.matches("could not be found").count(), 1, "{shown}");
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
    fn a_long_list_is_narrowed_by_part_of_a_name() {
        let dir = tempfile::tempdir().unwrap();
        let names: Vec<_> = (1..=30).map(|n| format!("Brand {n:02}")).collect();
        let mut all: Vec<_> = names.iter().map(String::as_str).collect();
        all.extend(["Zed PETG", "Zed PLA"]);
        prusa(dir.path(), "filament", &all);
        let slicer = slicer("prusaslicer", dir.path());

        let (got, shown) = picked(&slicer, &["zed", "2"]);
        assert_eq!(got, "Zed PLA");
        assert!(shown.contains(" 20. Brand 20\nShowing 20 of 32."));
        assert!(!shown.contains("Brand 21"));
        assert!(shown.contains("  1. Zed PETG\n  2. Zed PLA\n"));

        // Still too many, then a search of the whole list again, then a name not shown.
        let (got, shown) = picked(&slicer, &["brand", "petg", "Brand 29"]);
        assert_eq!(got, "Brand 29");
        assert!(shown.contains("Showing 20 of 30."));
        assert!(!shown.contains("could not be found"));

        // A system preset whose name is part of a listed one can still be given.
        let (got, shown) = picked(&slicer, &["Zed", "Zed"]);
        assert_eq!(got, "Zed");
        assert_eq!(shown.matches("could not be found").count(), 1);
        let (got, _) = picked(&slicer, &["Nothing like it"]);
        assert_eq!(got, "Nothing like it");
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
            model: Some("Bench".into()),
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
        (config, script.shown)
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
}
