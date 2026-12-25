//! `--slicer none` in `init`: every answer is scripted and nothing is contacted.
#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

use super::*;
use crate::config::Config;

const LINE: &str = "none         Not here: I only add files that are already sliced";

/// Scripted answers, and everything shown.
struct Script(std::collections::VecDeque<&'static str>, String);

impl Script {
    fn new(answers: &[&'static str]) -> Self {
        Self(answers.iter().copied().collect(), String::new())
    }
}

impl Ask for Script {
    fn say(&mut self, text: &str) -> Result<(), String> {
        self.1.push_str(text);
        self.1.push('\n');
        Ok(())
    }
    fn line(&mut self, prompt: &str) -> Result<String, String> {
        self.1.push_str(prompt);
        Ok(self.0.pop_front().ok_or("end of input")?.to_owned())
    }
    fn secret(&mut self, prompt: &str) -> Result<String, String> {
        self.line(prompt)
    }
}

/// Every answer a kind needs, except the slicer.
fn flags(kind: &Kind) -> Flags {
    let mut flags = Flags {
        kind: Some(kind.name.into()),
        name: Some("Bench".into()),
        id: Some("bench".into()),
        model: Some("Example".into()),
        ..Flags::default()
    };
    match kind.address {
        Address::Url => flags.url = Some("http://127.0.0.1:1".into()),
        Address::Host => flags.host = Some("127.0.0.1".into()),
        Address::None => {}
    }
    match kind.name {
        "prusalink" => {
            flags.api_key = Some("synthetic".into());
            flags.storage = Some("local".into());
            flags.nozzle_diameter = Some(0.4);
        }
        "octoprint" | "moonraker" | "snapmaker-u1" => flags.api_key = Some("synthetic".into()),
        "duet" | "duet-sbc" => {
            flags.password = Some("synthetic".into());
            flags.nozzle_diameter = Some(0.4);
        }
        "repetier" => {
            flags.api_key = Some("synthetic".into());
            flags.slug = Some("bench".into());
            flags.nozzle_diameter = Some(0.4);
        }
        "bambu" => {
            flags.serial = Some("TESTSERIAL".into());
            flags.access_code = Some("synthetic".into());
            flags.cert_sha256 = Some("a".repeat(64));
        }
        "elegoo-sdcp" => flags.profile = Some("resin".into()),
        _ => {}
    }
    flags
}

fn existing(text: &str) -> Existing {
    Existing {
        target: PathBuf::new(),
        text: text.into(),
        config: Config::from_text(text, None).unwrap(),
    }
}

fn check_written(setup: &Setup) {
    assert!(setup.sliced_only && !setup.uses_cura);
    assert_eq!(setup.added_slicer, None);
    let config = Config::from_text(&setup.text, None).unwrap();
    assert!(config.slicer.is_none() && config.slicers.is_empty());
    let printer = &config.printers[0];
    assert!(config.sliced_only(printer), "{}", setup.kind);
    assert_eq!(printer.printer_profile, None);
    assert_eq!(printer.print_profile, None);
    assert_eq!(printer.filament_profile, None);
}

#[test]
fn every_kind_that_takes_sliced_files_can_be_written_by_flag_or_by_answer() {
    let mut allowed = 0;
    for kind in &KINDS {
        let mut given = flags(kind);
        // The terminal question; its number is always the last one.
        let last = if crate::config::required_slicer(Some(kind.name)).is_some() {
            "2"
        } else {
            "4"
        };
        for answer in ["none", last] {
            let mut script = Script::new(&[answer]);
            let setup = build(&given, Some(&mut script)).unwrap();
            let asked = kind.slicing != Slicing::None;
            assert_eq!(script.1.contains(LINE), asked, "{}", kind.name);
            assert_eq!(script.0.is_empty(), asked, "{}", kind.name);
            assert!(!script.1.contains("preset"), "{}", script.1);
            if asked {
                check_written(&setup);
            }
        }
        given.slicer = Some("None".into());
        let result = build(&given, None);
        if kind.slicing == Slicing::None {
            let error = result.err().unwrap();
            assert!(error.contains("--slicer does not apply"), "{error}");
            continue;
        }
        allowed += 1;
        check_written(&result.unwrap());
        // With the flag, a terminal asks nothing more.
        let mut script = Script::new(&[]);
        check_written(&build(&given, Some(&mut script)).unwrap());
    }
    assert_eq!(allowed, 8);
}

#[test]
fn an_empty_answer_still_takes_the_slicer() {
    for (name, slicer) in [
        ("prusalink", "prusaslicer"),
        ("bambu", "orcaslicer"),
        ("moonraker", "prusaslicer"),
    ] {
        let mut given = flags(kind_by_name(name).unwrap());
        let mut script = Script::new(&["", "P", "P", "Q", "Q", "F", "F"]);
        let setup = build(&given, Some(&mut script)).unwrap();
        assert!(!setup.sliced_only);
        let config = Config::from_text(&setup.text, None).unwrap();
        assert_eq!(config.slicer.unwrap().kind, slicer);

        // A preset name already says that a slicer is wanted, so nothing offers none.
        given.printer_profile = Some("P".into());
        given.print_profile = Some("Q".into());
        given.filament_profile = Some("F".into());
        let mut script = Script::new(&[""]);
        let setup = build(&given, Some(&mut script)).unwrap();
        assert!(!setup.sliced_only);
        assert!(!script.1.contains(LINE), "{}", script.1);
    }
}

#[test]
fn a_table_named_none_keeps_its_meaning() {
    let file = existing("[backend]\nkind = \"printers\"\n[slicers.none]\nkind = \"prusaslicer\"\n");
    let mut given = flags(kind_by_name("moonraker").unwrap());
    let mut script = Script::new(&["", "P", "P", "Q", "Q", "F", "F"]);
    let read = |_: &crate::config::Printer| Err("not read".into());
    let setup = build_onto(&given, Some(&mut script), Some(&file), &read).unwrap();
    assert!(!script.1.contains(LINE), "{}", script.1);
    assert!(!setup.sliced_only);
    let config = Config::from_text(&setup.text, None).unwrap();
    assert!(!config.sliced_only(&config.printers[0]));

    given.slicer = Some("none".into());
    let error = build_onto(&given, None, Some(&file), &read).err().unwrap();
    assert!(error.contains("[slicers.none]"), "{error}");
    assert!(error.contains("Nothing was written."), "{error}");
}

#[test]
fn the_closing_lines_name_the_file_each_kind_takes() {
    for kind in KINDS.iter().filter(|kind| kind.slicing != Slicing::None) {
        let text = sliced_only::closing(kind.name, "bench", " --config a.toml");
        let file = if kind.name == "bambu" {
            "part.gcode.3mf"
        } else {
            "part.gcode"
        };
        let line = format!("\n  dutchman-print queue add {file} --printer bench");
        assert!(text.contains(&line), "{text}");
        assert!(text.contains("\n  dutchman-print --config a.toml serve\n"));
        assert_eq!(
            text.contains(".bgcode"),
            kind.name == "prusalink",
            "{}",
            kind.name
        );
    }
}

#[test]
fn enter_names_the_slicer_the_file_already_has() {
    let read = |_: &crate::config::Printer| Err("not read".into());
    let cases = [
        ("moonraker", "prusaslicer", 1),
        ("moonraker", "orcaslicer", 2),
        ("bambu", "orcaslicer", 1),
    ];
    for (name, slicer, number) in cases {
        let file = existing(&format!(
            "[backend]\nkind = \"printers\"\n[slicer]\nkind = \"{slicer}\"\n"
        ));
        let given = flags(kind_by_name(name).unwrap());
        let mut script = Script::new(&["", "P", "P", "Q", "Q", "F", "F"]);
        let setup = build_onto(&given, Some(&mut script), Some(&file), &read).unwrap();
        let question = format!("Slicer (number or name, Enter for {number}): ");
        assert!(script.1.contains(&question), "{}", script.1);
        let config = Config::from_text(&setup.text, None).unwrap();
        let printer = &config.printers[0];
        assert_eq!(config.slicer_for(printer).unwrap().kind, slicer);
    }
}

#[test]
fn removing_the_line_and_naming_presets_turns_a_slicer_on() {
    for (name, slicer) in [("prusalink", "prusaslicer"), ("bambu", "orcaslicer")] {
        let mut given = flags(kind_by_name(name).unwrap());
        given.slicer = Some("none".into());
        let text = build(&given, None).unwrap().text;
        let presets = "printer_profile = \"P\"\nprint_profile = \"Q\"\nfilament_profile = \"F\"\n";
        let changed = text.replace("slicer = \"none\"\n", presets);
        assert_ne!(changed, text);
        let changed = format!("{changed}\n[slicer]\nkind = \"{slicer}\"\n");
        let config = Config::from_text(&changed, None).unwrap();
        let printer = &config.printers[0];
        assert!(!config.sliced_only(printer));
        assert_eq!(config.slicer_for(printer).unwrap().kind, slicer);
    }
}
