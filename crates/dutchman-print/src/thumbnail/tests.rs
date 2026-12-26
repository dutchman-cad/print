#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
use super::*;
use base64::Engine as _;
use std::io::Read as _;

const END: [u8; 8] = [0, 0, 0, 0, 0, 0, 0, 1];

fn qoi(width: u32, height: u32, channels: u8, chunks: &[u8]) -> Vec<u8> {
    let mut out = b"qoif".to_vec();
    out.extend(width.to_be_bytes());
    out.extend(height.to_be_bytes());
    out.extend([channels, 0]);
    out.extend_from_slice(chunks);
    out.extend(END);
    out
}

/// A black picture made of runs only.
fn black(width: u32, height: u32) -> Vec<u8> {
    let mut left = width * height;
    let mut chunks = Vec::new();
    while left > 0 {
        let run = left.min(62);
        chunks.push(0xc0 | (run - 1) as u8);
        left -= run;
    }
    qoi(width, height, 3, &chunks)
}

/// A PNG that names this size, with sound checksums.
fn png(width: u32, height: u32) -> Vec<u8> {
    let mut size = [width.to_be_bytes(), height.to_be_bytes()].concat();
    size.extend([8, 2, 0, 0, 0]);
    let mut out = PNG.to_vec();
    chunk(&mut out, b"IHDR", &size).unwrap();
    chunk(&mut out, b"IDAT", b"not unpacked").unwrap();
    chunk(&mut out, b"IEND", b"").unwrap();
    out
}

/// The size, the color kind and the pixels of a PNG that Print wrote.
fn pixels(png: &[u8]) -> ((u32, u32), u8, Vec<u8>) {
    let size = png_size(png).unwrap();
    let color = png[25];
    let length = number(png, 33).unwrap() as usize;
    assert_eq!(&png[37..41], b"IDAT");
    let mut rows = Vec::new();
    flate2::read::ZlibDecoder::new(&png[41..41 + length])
        .read_to_end(&mut rows)
        .unwrap();
    let row = size.0 as usize * if color == 6 { 4 } else { 3 } + 1;
    assert_eq!(rows.len(), row * size.1 as usize);
    let mut out = Vec::new();
    for row in rows.chunks(row) {
        assert_eq!(row[0], 0);
        out.extend_from_slice(&row[1..]);
    }
    (size, color, out)
}

fn best(pictures: &[&[u8]]) -> Option<Vec<u8>> {
    let mut best = Best::default();
    for picture in pictures {
        best.offer(picture.to_vec());
    }
    best.into_png()
}

/// Bytes and pixels worked out by hand from the format description.
#[test]
fn every_chunk_kind_in_both_channel_counts() {
    let chunks = [
        0xfe, 10, 20, 30, // RGB
        0xff, 1, 2, 3, 128,  // RGBA
        0x7f, // steps of +1, +1, +1
        0x40, // steps of -2, -2, -2, below zero
        0xaa, 0x5b, // green +10, red 3 less, blue 3 more
        0xc1, // twice more
        // Index: (10*3 + 20*5 + 30*7 + 255*11) % 64 = 3145 % 64 = 9
        0x09,
    ];
    let expected: [[u8; 4]; 8] = [
        [10, 20, 30, 255],
        [1, 2, 3, 128],
        [2, 3, 4, 128],
        [0, 1, 2, 128],
        [7, 11, 15, 128],
        [7, 11, 15, 128],
        [7, 11, 15, 128],
        [10, 20, 30, 255],
    ];
    for (channels, color) in [(3u8, 2), (4, 6)] {
        let png = best(&[&qoi(4, 2, channels, &chunks)]).unwrap();
        let wanted: Vec<u8> = expected
            .iter()
            .flat_map(|pixel| pixel[..channels.into()].to_vec())
            .collect();
        assert_eq!(pixels(&png), ((4, 2), color, wanted));
    }
    // A step below zero wraps around, and a slot nothing was put in is all zeros.
    let png = best(&[&qoi(2, 1, 4, &[0x40, 0x00])]).unwrap();
    assert_eq!(pixels(&png).2, [254, 254, 254, 255, 0, 0, 0, 0]);
}

#[test]
fn broken_and_lying_qoi_is_passed_over() {
    let good = qoi(
        4,
        1,
        4,
        &[0xfe, 1, 2, 3, 0xff, 1, 2, 3, 4, 0x80, 0x00, 0xc0],
    );
    assert!(best(&[&good]).is_some());
    for length in 0..good.len() {
        assert!(best(&[&good[..length]]).is_none(), "cut to {length}");
    }
    assert!(best(&[&[good.as_slice(), b"\0"].concat()]).is_none());
    for (what, picture) in [
        ("more pixels than there are", qoi(4, 2, 4, &[0xc3])),
        ("fewer pixels", qoi(2, 1, 4, &[0xc3])),
        ("bytes left over", qoi(4, 1, 4, &[0xc3, 0xc0])),
        ("far too large", qoi(u32::MAX, u32::MAX, 4, &[0xc3])),
        ("large, within the side limit", qoi(4096, 4096, 4, &[0xc3])),
        ("no width", qoi(0, 1, 4, &[])),
        ("no height", qoi(1, 0, 4, &[])),
        ("2 channels", qoi(4, 1, 2, &[0xc3])),
        ("5 channels", qoi(4, 1, 5, &[0xc3])),
    ] {
        assert!(best(&[&picture]).is_none(), "{what}");
    }
    let mut colors = good;
    colors[13] = 1;
    assert!(best(&[&colors]).is_some());
    colors[13] = 2;
    assert!(best(&[&colors]).is_none());
}

#[test]
fn sizes_are_capped_and_the_largest_picture_fits_the_preview() {
    assert!(best(&[&black(MAX_SIDE, 1)]).is_some());
    assert!(best(&[&black(MAX_SIDE + 1, 1)]).is_none());
    // Pixels that do not compress, at the most rows that are read.
    let width = 1000u32;
    let height = (MAX_RAW / (width as usize * 3 + 1)) as u32;
    let mut state = 1u32;
    let mut chunks = Vec::new();
    // One byte a pixel, so that the bytes that are read stay within their own limit.
    for _ in 0..width * height {
        chunks.push(0x40 | (random(&mut state) & 0x3f));
    }
    let png = best(&[&qoi(width, height, 3, &chunks)]).unwrap();
    assert!(png.len() <= MAX_BYTES);
    assert_eq!(png_size(&png), Some((width, height)));
    assert!(best(&[&black(width, height + 1)]).is_none());
    // The packing itself: noise as large as the most rows still fits.
    let noise: Vec<u8> = (0..MAX_RAW).map(|_| random(&mut state)).collect();
    let mut packed = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    packed.write_all(&noise).unwrap();
    assert!(packed.finish().unwrap().len() + 100 <= MAX_BYTES);

    let mut long = png_of_length(MAX_BYTES);
    assert_eq!(best(&[&long]).as_ref(), Some(&long));
    long.push(0);
    assert!(best(&[&long]).is_none());
}

fn png_of_length(length: usize) -> Vec<u8> {
    let mut out = PNG.to_vec();
    out.resize(length, 0);
    out
}

#[test]
fn the_most_pixels_win_whichever_kind() {
    let (small, large) = (png(16, 16), png(64, 48));
    let middle = black(40, 30);
    assert_eq!(best(&[&small, &middle, &large]), Some(large.clone()));
    assert_eq!(best(&[&large, &middle, &small]), Some(large.clone()));
    for order in [[&small, &middle], [&middle, &small]] {
        let png = best(&[order[0], order[1]]).unwrap();
        assert_eq!(png_size(&png), Some((40, 30)));
    }
    // A PNG that is cut off, changed, or names a size that cannot be is only a last resort.
    let mut changed = large.clone();
    changed[19] ^= 1;
    for poor in [
        &large[..large.len() - 1],
        &changed,
        &png(u32::MAX, u32::MAX),
    ] {
        assert_eq!(png_size(poor), None);
        assert_eq!(best(&[poor, &small]), Some(small.clone()));
        assert_eq!(best(&[&small, poor]), Some(small.clone()));
        assert_eq!(best(&[poor]).as_deref(), Some(poor));
    }
    // A broken larger QOI does not hide a smaller PNG.
    let broken = black(400, 300);
    let broken = &broken[..broken.len() - 1];
    assert_eq!(best(&[broken, &small]), Some(small));
    assert_eq!(best(&[b"\xff\xd8\xff a jpeg", b""]), None);
}

fn random(state: &mut u32) -> u8 {
    *state ^= *state << 13;
    *state ^= *state >> 17;
    *state ^= *state << 5;
    (*state >> 24) as u8
}

#[test]
fn random_bytes_never_panic() {
    let mut state = 0x2545_f491;
    let mut read = 0;
    for round in 0..20_000u32 {
        let length = usize::from(random(&mut state)) % 80;
        let noise: Vec<u8> = (0..length).map(|_| random(&mut state)).collect();
        fuzz(&noise);
        // Behind a sound header and before the end mark, so that the chunks are reached.
        let picture = qoi(round % 9 + 1, round % 7 + 1, 3 + (round % 2) as u8, &noise);
        if let Some(png) = best(&[&picture]) {
            pixels(&png);
            read += 1;
        }
        let mut changed = png(9, 9);
        let at = usize::from(random(&mut state)) % changed.len();
        changed[at] = random(&mut state);
        fuzz(&changed);
    }
    assert!(read > 0);
}

/// A thumbnail as comments of a text G-code file.
fn comments(tag: &str, data: &[u8]) -> String {
    let encoded = base64::engine::general_purpose::STANDARD.encode(data);
    let mut out = format!("; {tag} begin 1x1 {}\n", encoded.len());
    for line in encoded.as_bytes().chunks(78) {
        out.push_str(&format!("; {}\n", std::str::from_utf8(line).unwrap()));
    }
    out + &format!("; {tag} end\n;\n")
}

#[test]
fn text_files_give_their_best_picture() {
    let (small, large) = (png(16, 16), png(64, 48));
    let middle = black(40, 30);
    let cut = |text: String| text.split("; thumbnail_QOI end").next().unwrap().to_owned();
    for (what, text, size) in [
        (
            "QOI only",
            comments("thumbnail_QOI", &middle),
            Some((40, 30)),
        ),
        (
            "QOI over a smaller PNG",
            comments("thumbnail", &small) + &comments("thumbnail_QOI", &middle),
            Some((40, 30)),
        ),
        (
            "PNG over a smaller QOI",
            comments("thumbnail_QOI", &middle) + &comments("thumbnail", &large),
            Some((64, 48)),
        ),
        (
            "a thumbnail without an end, then a sound one",
            cut(comments("thumbnail_QOI", &black(90, 90))) + &comments("thumbnail", &small),
            Some((16, 16)),
        ),
        ("JPG", comments("thumbnail_JPG", b"\xff\xd8\xff"), None),
        ("cut off", cut(comments("thumbnail_QOI", &middle)), None),
        (
            "another kind's end",
            comments("thumbnail_QOI", &middle).replace("thumbnail_QOI end", "thumbnail end"),
            None,
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("input.gcode");
        std::fs::write(&input, format!("{text}G1 X0\n;TIME:17\n")).unwrap();
        let kind = crate::slicer::OutputKind::Gcode;
        let prepared = crate::slicer::output::sliced(&input, kind, 1, "", false).unwrap();
        assert_eq!(prepared.estimate.seconds, Some(17), "{what}");
        let found = prepared.estimate.preview.map(|path| {
            let png = std::fs::read(path).unwrap();
            png_size(&png).unwrap()
        });
        assert_eq!(found, size, "{what}");
    }
}
