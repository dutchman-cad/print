//! The offer with an injected search. Nothing here uses the network.
use std::cell::Cell;
use std::collections::VecDeque;

use super::super::{build_with, read_certificate, Ask, Existing, Flags, Setup};
use crate::find::{Found, Report};

struct Script {
    answers: VecDeque<&'static str>,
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
        Ok(self.answers.pop_front().ok_or("end of input")?.to_owned())
    }
    fn secret(&mut self, prompt: &str) -> Result<String, String> {
        self.shown.push_str("(hidden) ");
        self.line(prompt)
    }
}

fn found(kind: &'static str, name: &str, url: Option<&str>) -> Found {
    Found {
        name: name.into(),
        kind,
        address: None,
        url: url.map(str::to_owned),
        configured: None,
        init: None,
    }
}

fn report(printers: Vec<Found>) -> Result<Report, String> {
    Ok(Report {
        printers,
        more: false,
        notes: Vec::new(),
    })
}

/// Every question after the address: key, name, id, model, slicer, and three presets.
const REST: [&str; 8] = ["synthetic-key", "", "", "", "", "", "", ""];

struct Run {
    result: Result<Setup, String>,
    shown: String,
    searches: usize,
}

impl Run {
    fn url(&self) -> String {
        let text = &self.result.as_ref().map_err(Clone::clone).unwrap().text;
        let config = crate::config::Config::from_text(text, None).unwrap();
        config.printers[0].url.clone().unwrap()
    }
}

/// Runs `init` for `flags` with these answers, then the defaults for the other questions.
fn run(
    flags: &Flags,
    answers: &[&'static str],
    search: impl Fn() -> Result<Report, String>,
) -> Run {
    let mut script = Script {
        answers: answers.iter().chain(&REST).copied().collect(),
        shown: String::new(),
    };
    let searches = Cell::new(0);
    let counted = |_: &str| {
        searches.set(searches.get() + 1);
        search()
    };
    let result = build_with(flags, Some(&mut script), None, &read_certificate, &counted);
    if result.is_ok() {
        assert!(script.answers.is_empty(), "{}", script.shown);
    }
    Run {
        result,
        shown: script.shown,
        searches: searches.get(),
    }
}

fn octoprint() -> Flags {
    Flags {
        kind: Some("octoprint".into()),
        ..Flags::default()
    }
}

const TYPED: &str = "http://192.0.2.99";

#[test]
fn one_result_fills_only_the_address() {
    let run = run(&octoprint(), &["yes", "1"], || {
        report(vec![found(
            "octoprint",
            "Workbench",
            Some("http://192.0.2.10:5000/octo"),
        )])
    });
    assert_eq!(run.searches, 1);
    assert_eq!(run.url(), "http://192.0.2.10:5000/octo");
    let setup = run.result.unwrap();
    assert!(setup.searched);
    // The announced name is not used, and every other question is still asked.
    assert_eq!(setup.name, "OctoPrint printer");
    assert!(setup.text.contains("synthetic-key"));
    for part in [
        "Look for printers on this network? (yes or no) [no]: ",
        "  1. http://192.0.2.10:5000/octo  Workbench\n  2. Type the address myself\n",
        "Any device can announce any name.",
        "\nPrinter address: http://192.0.2.10:5000/octo\n",
        "(hidden) ",
        "Printer name, shown in lists",
        "Printer id",
        "Printer model",
    ] {
        assert!(run.shown.contains(part), "{part}: {}", run.shown);
    }
    assert!(!run.shown.contains("Printer address, such as"));
}

#[test]
fn several_results_are_numbered_and_bad_numbers_asked_again() {
    let search = || {
        report(vec![
            found("octoprint", "First", Some("http://192.0.2.1")),
            // Another kind is not offered, and does not take a number.
            found("moonraker", "Klipper", Some("http://192.0.2.2:7125")),
            found("octoprint", "Third", Some("http://[fd00::3]:5000")),
            found("octoprint", "Unreachable", None),
        ])
    };
    let picked = run(&octoprint(), &["y", "0", "4", "x", "2"], search);
    assert_eq!(picked.url(), "http://[fd00::3]:5000");
    assert_eq!(
        picked.shown.matches("Choose a number from 1 to 3.").count(),
        3
    );
    assert!(!picked.shown.contains("Klipper"), "{}", picked.shown);
    assert!(!picked.shown.contains("Unreachable"), "{}", picked.shown);

    for myself in ["3", ""] {
        let typed = run(&octoprint(), &["y", myself, TYPED], search);
        assert_eq!(typed.url(), TYPED);
        assert!(typed.shown.contains("Printer address, such as"));
    }
}

#[test]
fn nothing_usable_goes_on_to_the_typed_question() {
    for (search, said) in [
        (report(Vec::new()), "No OctoPrint printer answered."),
        (
            report(vec![found(
                "moonraker",
                "Klipper",
                Some("http://192.0.2.2:7125"),
            )]),
            "No OctoPrint printer answered.",
        ),
        (
            report(vec![found("octoprint", "Unreachable", None)]),
            "No OctoPrint printer announced an address Print can use.",
        ),
        (
            Err("Cannot search the local network: down\u{1b}[2J\nnow.".into()),
            "Cannot search the local network: down [2J now. Type the address instead.\n",
        ),
    ] {
        let search = Cell::new(Some(search));
        let run = run(&octoprint(), &["yes", TYPED], || search.take().unwrap());
        assert_eq!(run.url(), TYPED);
        assert!(run.shown.contains(said), "{said}: {}", run.shown);
        assert!(!run.shown.contains("Printer (number)"));
        assert!(!run.shown.contains("Klipper"));
    }
}

#[test]
fn a_hostile_name_stays_on_its_line_and_out_of_the_config() {
    let run = run(&octoprint(), &["yes", "1"], || {
        report(vec![found(
            "octoprint",
            "\u{1b}[2JBench\r\n  2. http://192.0.2.66\"\u{9b}",
            Some("http://192.0.2.10"),
        )])
    });
    assert_eq!(run.url(), "http://192.0.2.10");
    assert!(
        !run.shown
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n')),
        "{:?}",
        run.shown
    );
    assert!(
        !run.shown.contains("\n  2. http"),
        "the name cannot start a line: {}",
        run.shown
    );
    assert!(!run.result.unwrap().text.contains("Bench"));
}

#[test]
fn an_address_the_loader_refuses_is_still_refused() {
    let run = run(&octoprint(), &["yes", "1"], || {
        report(vec![found("octoprint", "Bench", Some("ftp://192.0.2.10"))])
    });
    let error = run.result.err().unwrap();
    assert!(error.contains("No file was written."), "{error}");
}

#[test]
fn nothing_is_searched_without_a_yes() {
    let never = || Err("searched".to_owned());
    for no in ["", "no", "n"] {
        let declined = run(&octoprint(), &[no, TYPED], never);
        assert_eq!(declined.searches, 0);
        assert_eq!(declined.url(), TYPED);
        assert!(!declined.result.unwrap().searched);
    }

    let given = Flags {
        url: Some(TYPED.into()),
        ..octoprint()
    };
    let flagged = run(&given, &[], never);
    assert_eq!(flagged.searches, 0);
    assert_eq!(flagged.url(), TYPED);
    assert!(!flagged.shown.contains("Look for printers"));

    // A kind that find cannot see.
    let repetier = Flags {
        kind: Some("repetier".into()),
        slug: Some("bench".into()),
        nozzle_diameter: Some(0.4),
        ..Flags::default()
    };
    let unseen = run(&repetier, &[TYPED], never);
    assert_eq!(unseen.searches, 0);
    assert_eq!(unseen.url(), TYPED);
    assert!(!unseen.shown.contains("Look for printers"));
}

#[test]
fn a_kind_behind_a_web_page_says_what_is_sent_and_asks_first() {
    for (kind, title, target) in [
        ("prusalink", "PrusaLink", "/api/version"),
        ("duet", "Duet", "/rr_model?key=state"),
    ] {
        let flags = Flags {
            kind: Some(kind.into()),
            name: Some("Bench".into()),
            nozzle_diameter: Some(0.4),
            ..Flags::default()
        };
        let asked = Cell::new(0);
        let search = |wanted: &str| {
            asked.set(asked.get() + 1);
            assert_eq!(wanted, kind);
            report(vec![
                found("octoprint", "Other", Some("http://192.0.2.1")),
                found(kind, "Mine", Some("http://192.0.2.2")),
            ])
        };
        for (answer, searches) in [("", 0), ("no", 0), ("yes", 1)] {
            asked.set(0);
            let mut script = Script {
                answers: [answer, "1"].into(),
                shown: String::new(),
            };
            // The script ends after the address, which is all this test is about.
            let _ = build_with(&flags, Some(&mut script), None, &read_certificate, &search);
            assert_eq!(asked.get(), searches, "{kind} {answer}");
            let (before, _) = script.shown.split_once("Look for printers").unwrap();
            assert!(before.contains(target), "{before}");
            assert!(before.contains("without a key"), "{before}");
            let listed = format!("{title} printers that answered:\n  1. http://192.0.2.2  Mine\n");
            assert_eq!(script.shown.contains(&listed), searches == 1);
            assert!(!script.shown.contains("Other"));
        }
        assert!(super::what_was_sent(kind).contains("plain GET requests without a key"));
    }
    assert!(super::what_was_sent("octoprint").contains("has not connected"));
}

#[test]
fn without_a_terminal_nothing_is_searched() {
    let searches = Cell::new(0);
    let search = |_: &str| {
        searches.set(searches.get() + 1);
        report(Vec::new())
    };
    let error = build_with(&octoprint(), None, None, &read_certificate, &search)
        .err()
        .unwrap();
    assert!(error.contains("Missing --url"), "{error}");
    assert_eq!(searches.get(), 0);
}

#[test]
fn adding_marks_a_printer_that_is_already_in_the_file() {
    let text = "[backend]\nkind = \"printers\"\n[slicer]\nkind = \"prusaslicer\"\n";
    let existing = Existing {
        target: std::path::PathBuf::new(),
        text: text.into(),
        config: crate::config::Config::from_text(text, None).unwrap(),
    };
    let search = |_: &str| {
        let mut known = found("octoprint", "Bench", Some("http://192.0.2.10"));
        known.configured = Some("bench".into());
        let mut report = report(vec![known])?;
        report.more = true;
        Ok(report)
    };
    let mut script = Script {
        answers: ["yes", "1"].iter().chain(&REST).copied().collect(),
        shown: String::new(),
    };
    let setup = build_with(
        &octoprint(),
        Some(&mut script),
        Some(&existing),
        &read_certificate,
        &search,
    )
    .unwrap();
    assert!(setup.text.contains("http://192.0.2.10"));
    assert!(script
        .shown
        .contains("  1. http://192.0.2.10  Bench (already in the config as bench)\n"));
    assert!(script.shown.contains("More printers answered"));
}
