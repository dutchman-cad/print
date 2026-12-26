use super::*;

#[test]
fn locale_precedence_and_windows_output_code_page_choose_the_fallback() {
    for (locales, expected) in [
        ([None, None, None], false),
        ([Some("C"), Some("en_US.UTF-8"), Some("en_US.UTF-8")], false),
        ([Some(""), Some("C"), Some("ja_JP.UTF-8")], false),
        ([Some(""), None, Some("C.UTF-8")], true),
        ([Some("el_GR.utf8@euro"), Some("C"), None], true),
        ([Some("en_US.ISO-8859-1"), None, None], false),
        ([Some("not-utf-8"), None, None], false),
    ] {
        assert_eq!(encoding(locales, None), expected);
        assert_eq!(
            encoding(locales, Some(65001)),
            expected || locales == [None; 3]
        );
        assert!(!encoding(locales, Some(437)));
        assert!(!encoding(locales, Some(932)));
    }
    assert_eq!(parse_code_page(b"Active code page: 65001\r\n"), Some(65001));
    assert_eq!(parse_code_page(b"\x83\x52\x81: 932\r\n"), Some(932));
    assert_eq!(parse_code_page(b""), None);
    assert_eq!(parse_code_page(b"999999999999"), None);
}

#[test]
fn names_keep_visible_scripts_but_never_terminal_or_invisible_controls() {
    let display = Text::new(true);
    for name in [
        "Drucker Süd",
        "Εκτυπωτής",
        "Принтер 3",
        "プリンター",
        "打印机",
        "🖨️ 😀 👍🏽",
        "Cafe\u{301}",
        "किताब",
        "한글",
    ] {
        assert_eq!(display.line(name), name);
    }
    for c in (0..=0x9f)
        .filter_map(char::from_u32)
        .filter(|c| c.is_control())
        .chain([
            '\u{ad}',
            '\u{34f}',
            '\u{61c}',
            '\u{180e}',
            '\u{200b}',
            '\u{200c}',
            '\u{200d}',
            '\u{200e}',
            '\u{200f}',
            '\u{2028}',
            '\u{2029}',
            '\u{202a}',
            '\u{202b}',
            '\u{202c}',
            '\u{202d}',
            '\u{202e}',
            '\u{2060}',
            '\u{2066}',
            '\u{2067}',
            '\u{2068}',
            '\u{2069}',
            '\u{feff}',
            '\u{e0061}',
        ])
    {
        let safe = display.line(&format!("a{c}b"));
        assert!(!safe.contains(c), "{c:?}: {safe:?}");
        assert_eq!(safe, "a b");
    }
    for mark in ['\u{301}', '\u{20dd}', '\u{fe0f}', '\u{e0100}'] {
        assert_eq!(display.line(&format!("{mark}name")), " name");
    }
    assert_eq!(display.line("\x1b[2J\r\n\u{9b}"), " [2J   ");
}

#[test]
fn cutting_at_every_width_keeps_whole_graphemes_and_cell_alignment() {
    let display = Text::new(true);
    for name in [
        "Drucker Süd",
        "Εκτυπωτής",
        "Принтер 3",
        "プリンター",
        "打印机",
        "🖨️😀👍🏽",
        "Cafe\u{301}",
        "किताब",
        "한글",
    ] {
        let name = name.repeat(8);
        for width in 0..=30 {
            let result = display.cut(&name, width);
            assert!(columns(&result) <= width, "{name}, {width}: {result}");
            assert_eq!(columns(&pad(&result, width)), width);
            if width > 0 {
                assert!(result.ends_with('…'));
                let prefix = result.strip_suffix('…').unwrap();
                assert!(name.grapheme_indices(true).any(|(i, _)| i == prefix.len()));
                assert!(name.starts_with(prefix));
            }
        }
    }
    assert_eq!(display.cut("界界", 2), "…");
    assert_eq!(display.cut("e\u{301}bc", 2), "e\u{301}…");
    assert_eq!(display.cut("👍🏽abc", 3), "👍🏽…");
    assert_eq!(display.cut("abc", 3), "abc");
}

#[test]
fn ascii_fallback_and_input_caps_are_bounded_at_whole_characters() {
    let ascii = Text::new(false);
    assert_eq!(ascii.line("Süd 界 😀 e\u{301}"), "S?d ? ? e?");
    assert_eq!(ascii.cut("abcdef", 4), "abc?");
    for name in [
        "界".repeat(100_000),
        "a\u{301}".repeat(100_000),
        format!("a{}", "\u{301}".repeat(100_000)),
    ] {
        let safe = Text::new(true).line(&name);
        assert!(safe.len() <= MAX_BYTES + 3);
        assert!(safe.ends_with('…'));
        assert!(!safe.starts_with('\u{301}'));
    }
}

#[test]
fn printers_and_history_text_share_safe_names_and_aligned_cells() {
    use crate::history::{PrinterTotals, Summary, Totals};
    let names = [
        "Drucker Süd",
        "プリンター",
        "Принтер 3",
        "Εκτυπωτής",
        "e\u{301}",
        "😀",
    ];
    let summary = Summary {
        printers: names
            .iter()
            .enumerate()
            .map(|(i, name)| PrinterTotals {
                printer: name.to_string(),
                totals: Totals {
                    jobs: (i + 1) as u64,
                    ..Totals::default()
                },
            })
            .collect(),
        ..Summary::default()
    };
    let table = summary.table();
    let positions: Vec<_> = table
        .lines()
        .skip(1)
        .take(names.len())
        .enumerate()
        .map(|(i, row)| columns(row.split_once(&format!("  {}", i + 1)).unwrap().0))
        .collect();
    assert!(positions.iter().all(|p| *p == positions[0]), "{table}");
    for name in names {
        let printer = serde_json::from_value(serde_json::json!({"id":"demo", "name":name, "model":"Demo", "state":"idle", "controls":[]})).unwrap();
        let report = crate::text_report(&[printer]);
        assert!(report.starts_with(&format!("{}: idle", line(name))));
    }
}
