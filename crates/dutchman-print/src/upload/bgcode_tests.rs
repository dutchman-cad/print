#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
use super::*;
use crate::thumbnail::PNG;
use crate::upload::decode_binary;

#[path = "../../tests/helpers/bgcode.rs"]
mod make;

const UNREADABLE: &str = "Print could not check this binary G-code (.bgcode) file: ";

const SETTINGS: &str = "; layer_height = 0.2\n; estimated printing time (normal mode) = 2m 3s\n; filament used [mm] = 450\n; printer_model = Example MK9\n; nozzle_diameter = 0.4\n";

fn reason(bytes: &[u8]) -> &'static str {
    decode(bytes).err().unwrap_or("it was read")
}

fn around(gcode: Vec<u8>) -> Vec<u8> {
    make::file_with(make::PRINTER, gcode)
}

fn text_of(bytes: &[u8]) -> String {
    String::from_utf8(decode(bytes).unwrap().text).unwrap()
}

fn packed_block(data: &[u8]) -> Vec<u8> {
    make::block(make::GCODE, make::NONE, &[2, 0], data)
}

/// Packed bytes worked out by hand from the table of characters.
#[test]
fn hand_checked_vectors() {
    // Packing on and spaces off, then "G1", "X2" and the padded newline.
    let moves = [0xff, 0xff, 0xfb, 0xff, 0xff, 0xf7, 0x1d, 0x2e, 0xcc];
    assert_eq!(
        text_of(&around(packed_block(&moves))),
        format!("G1X2\n{SETTINGS}")
    );
    // With spaces: 'M' and 'S' follow as whole bytes, and a space is in the table.
    let heat = [0xff, 0xff, 0xfb, 0x1f, b'M', 0x40, 0xfb, b'S', 0xc0];
    assert_eq!(
        text_of(&around(packed_block(&heat))),
        format!("M104 S0\n{SETTINGS}")
    );
    // One literal 'a', then seven more copied from one byte back.
    let eleven = heatshrink::decode(&[0xb0, 0x80, 0x03, 0x00], 11, 4, 8);
    assert_eq!(eleven.unwrap(), b"aaaaaaaa");
    let twelve = heatshrink::decode(&[0xb0, 0x80, 0x01, 0x80], 12, 4, 8);
    assert_eq!(twelve.unwrap(), b"aaaaaaaa");
}

#[test]
fn every_compression_and_encoding_gives_the_same_commands() {
    let long = format!("{}{}", make::COMMANDS, "G1 X12.5 Y3 E1\n".repeat(400));
    for compression in 0..=3 {
        for encoding in 0..=2 {
            let text = text_of(&around(make::gcode(&long, compression, encoding)));
            let mut expected = long.clone();
            if encoding > 0 {
                expected = expected.replace("G1 X10 Y2.5 E0.4", "G1X10Y2.5E0.4");
                expected = expected.replace("G1 X11", "G1X11");
                expected = expected.replace("G1 X12.5 Y3 E1", "G1X12.5Y3E1");
            }
            if encoding == 1 {
                expected = expected.replace("; invented part\n", "");
            }
            assert_eq!(
                text,
                format!("{expected}{SETTINGS}"),
                "{compression} {encoding}"
            );
        }
    }
    // Settings and thumbnails may be compressed too, and there may be many G-code blocks.
    let settings = |kind, text: &str| make::block(kind, make::DEFLATE, &[0, 0], text.as_bytes());
    let many = make::container(&[
        settings(make::PRINTER_METADATA, make::PRINTER),
        settings(make::PRINT_METADATA, make::PRINT),
        settings(make::SLICER_METADATA, make::SLICER),
        make::gcode("G28\n", make::HEATSHRINK_12, 2),
        make::gcode("G1 X1\n", make::HEATSHRINK_11, 2),
    ]);
    assert_eq!(text_of(&many), format!("G28\nG1X1\n{SETTINGS}"));
}

#[test]
fn the_largest_png_thumbnail_is_the_preview() {
    let small = [PNG, b"1"].concat();
    let large = [PNG, b"123"].concat();
    let file = make::container(&[
        make::metadata(make::PRINTER_METADATA, make::PRINTER),
        make::thumbnail(1, b"a jpeg that is larger than both"),
        make::thumbnail(0, &small),
        make::thumbnail(0, &large),
        make::thumbnail(0, b"not a png but much longer than either"),
        make::metadata(make::PRINT_METADATA, make::PRINT),
        make::metadata(make::SLICER_METADATA, make::SLICER),
        make::gcode("G28\n", make::NONE, 0),
    ]);
    assert_eq!(decode(&file).unwrap().preview, Some(large));
}

/// A black picture 20 pixels wide and 2 high: one run of 40.
const QOI: &[u8] = b"qoif\0\0\0\x14\0\0\0\x02\x03\0\xe7\0\0\0\0\0\0\0\x01";

fn preview_of(thumbnails: &[Vec<u8>]) -> Option<Vec<u8>> {
    let mut blocks = vec![make::metadata(make::PRINTER_METADATA, make::PRINTER)];
    blocks.extend_from_slice(thumbnails);
    blocks.extend([
        make::metadata(make::PRINT_METADATA, make::PRINT),
        make::metadata(make::SLICER_METADATA, make::SLICER),
        make::gcode("G28\n", make::NONE, 0),
    ]);
    decode(&make::container(&blocks)).unwrap().preview
}

#[test]
fn a_qoi_thumbnail_becomes_a_png_preview() {
    let unsound = [PNG, b"no size"].concat();
    let png = preview_of(&[make::thumbnail(0, &unsound), make::thumbnail(2, QOI)]).unwrap();
    assert!(png.starts_with(PNG));
    // The size in its first chunk.
    assert_eq!(png[16..24], [0, 0, 0, 20, 0, 0, 0, 2]);
    // A broken one leaves the file readable, with the next best picture or none.
    let cut = make::thumbnail(2, &QOI[..QOI.len() - 1]);
    assert_eq!(preview_of(std::slice::from_ref(&cut)), None);
    let both = [cut, make::thumbnail(0, &unsound)];
    assert_eq!(preview_of(&both), Some(unsound));
    assert_eq!(preview_of(&[make::thumbnail(1, b"\xff\xd8\xff")]), None);
}

#[test]
fn a_damaged_or_cut_file_is_never_read() {
    let good = make::file(make::COMMANDS);
    assert_eq!(reason(&good), "it was read");
    for length in 0..good.len() {
        assert!(decode(&good[..length]).is_err(), "cut to {length}");
    }
    for at in 0..good.len() {
        let mut changed = good.clone();
        changed[at] ^= 0x10;
        assert!(decode(&changed).is_err(), "changed at {at}");
    }
    for extra in [
        &b"\0"[..],
        b"M112\n",
        &make::metadata(make::FILE_METADATA, "a=b\n"),
    ] {
        let longer = [good.as_slice(), extra].concat();
        assert!(decode(&longer).is_err(), "{extra:?}");
    }
    let mut changed = good.clone();
    let last = changed.len() - 1;
    changed[last] ^= 1;
    assert!(reason(&changed).contains("checksum"));
}

#[test]
fn what_is_not_known_is_named_and_refused() {
    let good = make::file("G28\n");
    for (at, value, expected) in [
        (0, b'X', "it does not start"),
        (4, 2, "a version"),
        (8, 0, "no CRC32"),
        (8, 2, "no CRC32"),
    ] {
        let mut changed = good.clone();
        changed[at] = value;
        assert!(reason(&changed).contains(expected), "{expected}");
    }
    let plain = |params: &[u8], data: &[u8]| make::block(make::GCODE, make::NONE, params, data);
    for (block, expected) in [
        (make::block(9, make::NONE, &[0, 0], b"x"), "kind of block"),
        (
            make::block_of(make::GCODE, 4, 4, &[0, 0], b"G28\n"),
            "compression",
        ),
        (plain(&[3, 0], b"G28\n"), "packs its G-code"),
        (plain(&[0, 0], b"G28"), "middle of a line"),
    ] {
        assert!(reason(&around(block)).contains(expected), "{expected}");
    }
    for (settings, expected) in [
        ("nozzle_diameter\n", "without a value"),
        ("a=b\rM112\n", "control or line break"),
        ("a=b\u{2028}M112\n", "control or line break"),
        ("a=b\u{c}M112\n", "control or line break"),
    ] {
        let file = make::file_with(settings, make::gcode("G28\n", make::NONE, 0));
        assert!(reason(&file).contains(expected), "{settings:?}");
    }
    let not_utf8 = make::block(make::PRINTER_METADATA, make::NONE, &[0, 0], b"a=\xff\n");
    assert!(reason(&make::container(&[not_utf8])).contains("not UTF-8"));
    let other = make::block(make::PRINTER_METADATA, make::NONE, &[1, 0], b"a=b\n");
    assert!(reason(&make::container(&[other])).contains("stores its settings"));
    assert!(reason(&make::container(&[make::thumbnail(3, b"x")])).contains("thumbnail"));
}

#[test]
fn blocks_must_be_all_there_and_in_order() {
    let printer = make::metadata(make::PRINTER_METADATA, make::PRINTER);
    let print = make::metadata(make::PRINT_METADATA, make::PRINT);
    let slicer = make::metadata(make::SLICER_METADATA, make::SLICER);
    let gcode = make::gcode("G28\n", make::NONE, 0);
    let all = [
        printer.clone(),
        print.clone(),
        slicer.clone(),
        gcode.clone(),
    ];
    assert_eq!(reason(&make::container(&all)), "it was read");
    for missing in 0..all.len() {
        let mut blocks = all.to_vec();
        blocks.remove(missing);
        assert!(
            reason(&make::container(&blocks)).contains("missing"),
            "{missing}"
        );
    }
    for blocks in [
        vec![print.clone(), printer.clone()],
        vec![printer.clone(), printer.clone()],
        vec![slicer.clone(), print.clone()],
        vec![gcode.clone(), slicer.clone()],
    ] {
        assert!(reason(&make::container(&blocks)).contains("order"));
    }
}

#[test]
fn sizes_are_capped_and_must_be_true() {
    let params = [0, 0];
    let too_large = u32::try_from(MAX_BLOCK + 1).unwrap();
    for block in [
        make::block_of(make::GCODE, make::NONE, too_large, &params, b""),
        make::block_of(make::GCODE, make::DEFLATE, too_large, &params, b""),
    ] {
        assert!(reason(&around(block)).contains("larger than Print reads"));
    }
    let data = b"G28\n".repeat(100);
    for compression in [make::DEFLATE, make::HEATSHRINK_11, make::HEATSHRINK_12] {
        let stored = make::compress(&data, compression);
        // It unpacks to more, or to less, than the header says.
        for size in [4, 399, 401] {
            let block = make::block_of(make::GCODE, compression, size, &params, &stored);
            assert!(
                reason(&around(block)).contains("size it names"),
                "{compression} {size}"
            );
        }
        let longer = [stored.as_slice(), b"\0"].concat();
        let block = make::block_of(make::GCODE, compression, 400, &params, &longer);
        assert!(
            reason(&around(block)).contains("size it names"),
            "{compression}"
        );
    }
    // A copy from before the start, and padding that is not zero.
    assert!(heatshrink::decode(&[0x00, 0x00, 0x00], 11, 4, 1).is_err());
    assert!(heatshrink::decode(&[0xb0, 0x80, 0x03, 0x01], 11, 4, 8).is_err());
    let mut many = vec![make::metadata(make::PRINTER_METADATA, make::PRINTER)];
    many.extend(vec![make::thumbnail(1, b"x"); MAX_BLOCKS]);
    assert!(reason(&make::container(&many)).contains("more blocks"));
}

#[test]
fn all_blocks_together_are_capped() {
    let picture = vec![0; MAX_BLOCK];
    let large = make::block_of(
        make::THUMBNAIL,
        make::DEFLATE,
        u32::try_from(MAX_BLOCK).unwrap(),
        &[1, 0, 16, 0, 16, 0],
        &make::deflate(&picture),
    );
    let mut blocks = vec![make::metadata(make::PRINTER_METADATA, make::PRINTER)];
    blocks.extend(vec![large; MAX_TEXT / MAX_BLOCK + 1]);
    assert!(reason(&make::container(&blocks)).contains("more than 200 MiB"));
}

#[test]
fn unclear_meatpack_is_refused() {
    let on = [0xff, 0xff, 0xfb];
    let with = |rest: &[u8]| [&on[..], rest].concat();
    for data in [
        // Commands that are unknown, or cut off.
        vec![0xff, 0xff, 248],
        vec![0xff, 0xff, 249],
        vec![0xff, 0xff],
        // A whole character that is missing.
        with(&[0x1f]),
        with(&[0xff, b'M']),
        with(&[0x1f, 0xff]),
        // Something other than padding after a newline.
        with(&[0x1c]),
        with(&[0xfc, b'M']),
    ] {
        assert!(
            reason(&around(packed_block(&data))).contains("how to unpack"),
            "{data:?}"
        );
    }
    // A block that relies on what an earlier one left on could be read two ways.
    let left_on = packed_block(&[0xff, 0xff, 0xfb, 0xff, 0xff, 0xf7, 0x1d, 0x2e, 0xcc]);
    for next in [&b"G28\n"[..], &[0xff, 0xff, 0xfb, 0xfb, b'S', 0xcc]] {
        let file = make::container(&[
            make::metadata(make::PRINTER_METADATA, make::PRINTER),
            make::metadata(make::PRINT_METADATA, make::PRINT),
            make::metadata(make::SLICER_METADATA, make::SLICER),
            left_on.clone(),
            packed_block(next),
        ]);
        assert!(reason(&file).contains("how to unpack"), "{next:?}");
    }
}

#[test]
fn decoded_commands_pass_the_checks_of_text_gcode() {
    let message = |file: &[u8]| decode_binary(file).err().unwrap_or_default();
    let plain = |text: &str| around(make::gcode(text, make::NONE, 0));
    assert_eq!(message(&plain("; Wei\u{df}\nG28\n")), "");
    assert!(message(&plain("M117 Wei\u{df}\n")).contains("on line 1, outside a comment"));
    let none = make::file_with(make::PRINTER, make::gcode("; only a note\n", make::NONE, 0));
    assert!(message(&none).starts_with("The file has no G-code commands."));
    for text in ["G28\n\0\n", "PK\u{3}\u{4}\n"] {
        assert!(!message(&plain(text)).is_empty(), "{text:?}");
    }
    let binary = message(&plain("G28\n\0\n"));
    let expected = format!("{UNREADABLE}its commands hold bytes that are not text. Slice it again");
    assert!(binary.starts_with(&expected), "{binary}");
    assert!(message(b"G28\n").starts_with(UNREADABLE));
}

/// A queued file is offered to another printer only when it stays inside that build volume.
#[tokio::test]
async fn another_printer_must_hold_a_sliced_file_in_its_build_volume() {
    let moves = "G28\nG90\nM83\nG1 X5 Y5 Z5\nG1 X200 E3\nM104 S0\n";
    let dir = tempfile::tempdir().unwrap();
    let text = dir.path().join("input.gcode");
    std::fs::write(&text, format!("{moves}; printer_model = Example MK9\n")).unwrap();
    let binary = dir.path().join("input.bgcode");
    std::fs::write(&binary, make::file(moves)).unwrap();
    for file in [text, binary] {
        let mut printer = crate::config::Printer {
            id: "b".into(),
            model: "Example MK9".into(),
            ..Default::default()
        };
        let options = crate::backend::Options::default();
        let fits = |printer: &crate::config::Printer| {
            let (file, options, printer) = (file.clone(), options.clone(), printer.clone());
            async move { crate::sliced_fit::check(&file, &options, &printer, |_, _| Ok(())).await }
        };
        fits(&printer).await.unwrap();
        printer.build_volume = Some(vec![180.0, 180.0, 180.0]);
        let error = fits(&printer).await.unwrap_err().to_string();
        assert!(error.contains("extrudes at X 200 mm"), "{error}");
    }
}

/// PrusaSlicer names the object after the model's file and leaves the space out.
#[test]
fn an_object_name_may_hold_utf8_text() {
    let file = |text: &str| around(make::gcode(text, make::NONE, 0));
    assert!(decode_binary(&file("M486AW\u{fc}rfel (1); neu.stl\nG28\n")).is_ok());
    assert!(decode_binary(&file("M486AW\u{fc}rfel.stl\nM117\u{fc}\n"))
        .err()
        .unwrap()
        .contains("on line 2, outside a comment"));
}

/// The commands of a text, without spaces and comments.
fn commands(text: &[u8]) -> Vec<String> {
    String::from_utf8_lossy(text)
        .lines()
        .map(|line| line.split(';').next().unwrap().replace([' ', '\t'], ""))
        .filter(|line| !line.is_empty())
        .collect()
}

/// Compares files the real slicer made: each NAME.bgcode with the NAME.gcode of the same slice.
#[test]
#[ignore = "requires sliced pairs in DUTCHMAN_PRINT_REAL_BGCODE_DIR"]
fn real_binary_files_hold_the_commands_of_their_text_files() {
    let folder = std::env::var_os("DUTCHMAN_PRINT_REAL_BGCODE_DIR").unwrap();
    let mut pairs = 0;
    for entry in std::fs::read_dir(folder).unwrap() {
        let binary = entry.unwrap().path();
        let text = binary.with_extension("gcode");
        if binary.extension().is_none_or(|e| e != "bgcode") || !text.exists() {
            continue;
        }
        let decoded = decode_binary(&std::fs::read(&binary).unwrap()).unwrap();
        let unpacked = commands(&decoded.text);
        let expected = commands(&std::fs::read(&text).unwrap());
        let name = binary.file_name().unwrap().display().to_string();
        assert_eq!(unpacked.len(), expected.len(), "{name}");
        for (line, (a, b)) in unpacked.iter().zip(&expected).enumerate() {
            assert_eq!(a, b, "{name}, command {line}");
        }
        eprintln!("{name}: {} commands are the same", expected.len());
        pairs += 1;
    }
    assert!(pairs > 0, "no pairs found");
}

/// A file cut exactly between two G-code blocks is a shorter file. It is read, and what it leaves
/// heating is shown with the estimate.
#[test]
fn a_file_cut_between_blocks_shows_the_heat_it_leaves_on() {
    let parts = ["M140 S60\nM104 S200\n", "G1 X1\n", "M104 S0\nM140 S0\n"];
    for (count, expected) in [
        (3, None),
        (2, Some("nozzle and bed")),
        (1, Some("nozzle and bed")),
    ] {
        let mut blocks = vec![
            make::metadata(make::PRINTER_METADATA, make::PRINTER),
            make::metadata(make::PRINT_METADATA, make::PRINT),
            make::metadata(make::SLICER_METADATA, make::SLICER),
        ];
        blocks.extend(
            parts
                .iter()
                .take(count)
                .map(|part| make::gcode(part, make::HEATSHRINK_12, 2)),
        );
        let binary = decode_binary(&make::container(&blocks)).unwrap().text;
        let text = parts.iter().take(count).copied().collect::<String>();
        for bytes in [binary, text.into_bytes()] {
            let printer = crate::config::Printer {
                model: "Example MK9".into(),
                ..Default::default()
            };
            let mut estimate = crate::backend::Estimate {
                sliced: true,
                ..Default::default()
            };
            crate::sliced_model::check(&printer, &bytes, None, &mut estimate).unwrap();
            let note = estimate.note.unwrap();
            match expected {
                None => assert!(!note.contains("complete end"), "{note}"),
                Some(which) => assert!(
                    note.contains(&format!("turns off the {which} heat.")),
                    "{count}: {note}"
                ),
            }
        }
    }
}

#[test]
fn large_printer_settings_are_refused() {
    let line = "a=\n";
    for (lines, expected) in [
        (MAX_PRINTER / line.len(), "it was read"),
        (
            MAX_PRINTER / line.len() + 1,
            "its printer settings are larger than 64 KiB",
        ),
    ] {
        let printer = line.repeat(lines);
        let file = make::file_with(&printer, make::gcode("G28\n", make::NONE, 0));
        assert_eq!(reason(&file), expected);
    }
}
