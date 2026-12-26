//! Models in the shape that SolidCraft writes, with a fake slicer. SolidCraft writes millimetres
//! whatever the design's unit, one object for each body where it stands in the design, and no
//! transforms. `scripts/try-real-solidcraft-models.sh` tries the real programs.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::Path;
use std::process::{Command, Output, Stdio};

const STL_NOTE: &str = "STL files have no units or print settings: millimetres are assumed, and all settings come from the slicer presets.";
const FACES: [[usize; 3]; 12] = [
    [0, 2, 1],
    [0, 3, 2],
    [4, 5, 6],
    [4, 6, 7],
    [0, 1, 5],
    [0, 5, 4],
    [1, 2, 6],
    [1, 6, 5],
    [2, 3, 7],
    [2, 7, 6],
    [3, 0, 4],
    [3, 4, 7],
];

/// A box: its name, its low corner, and its size.
type Body<'a> = (&'a str, [f32; 3], [f32; 3]);

fn corners((_, low, size): &Body) -> Vec<[f32; 3]> {
    let [x, y, z] = *low;
    let [a, b, c] = [x + size[0], y + size[1], z + size[2]];
    vec![
        [x, y, z],
        [a, y, z],
        [a, b, z],
        [x, b, z],
        [x, y, c],
        [a, y, c],
        [a, b, c],
        [x, b, c],
    ]
}

/// A 3MF with one object for each body, or with all of them as parts of one object. `turned`
/// writes a transform for every build item, as slicers do and SolidCraft does not.
fn three_mf(unit: &str, bodies: &[Body], together: bool, turned: &str) -> Vec<u8> {
    let mut model = format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<model unit=\"{unit}\" xml:lang=\"en-US\" xmlns=\"http://schemas.microsoft.com/3dmanufacturing/core/2015/02\">\n <metadata name=\"Application\">SolidCraft</metadata>\n <resources>\n");
    for (index, body) in bodies.iter().enumerate() {
        let (id, name) = (index + 2, body.0);
        writeln!(
            model,
            "  <object id=\"{id}\" type=\"model\" name=\"{name}\">\n   <mesh>\n    <vertices>"
        )
        .unwrap();
        for [x, y, z] in corners(body) {
            writeln!(model, "     <vertex x=\"{x}\" y=\"{y}\" z=\"{z}\"/>").unwrap();
        }
        model += "    </vertices>\n    <triangles>\n";
        for [a, b, c] in FACES {
            writeln!(model, "     <triangle v1=\"{a}\" v2=\"{b}\" v3=\"{c}\"/>").unwrap();
        }
        model += "    </triangles>\n   </mesh>\n  </object>\n";
    }
    let mut build: Vec<usize> = (2..bodies.len() + 2).collect();
    if together {
        let whole = bodies.len() + 2;
        writeln!(
            model,
            "  <object id=\"{whole}\" type=\"model\" name=\"Assembly:1\">\n   <components>"
        )
        .unwrap();
        for id in build {
            writeln!(model, "    <component objectid=\"{id}\"/>").unwrap();
        }
        model += "   </components>\n  </object>\n";
        build = vec![whole];
    }
    model += " </resources>\n <build>\n";
    for id in build {
        writeln!(model, "  <item objectid=\"{id}\"{turned}/>").unwrap();
    }
    model += " </build>\n</model>\n";
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, text) in [
        ("[Content_Types].xml", "<Types/>"),
        ("_rels/.rels", "<Relationships/>"),
        ("3D/3dmodel.model", model.as_str()),
    ] {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

/// Every body in one binary STL, with the first body's name in the header.
fn binary_stl(bodies: &[Body]) -> Vec<u8> {
    let mut bytes = format!("SolidCraft STL {}", bodies[0].0).into_bytes();
    bytes.resize(80, b' ');
    bytes.extend(((bodies.len() * FACES.len()) as u32).to_le_bytes());
    for body in bodies {
        let points = corners(body);
        for face in FACES {
            bytes.extend([0; 12]);
            for value in face.iter().flat_map(|corner| points[*corner]) {
                bytes.extend(value.to_le_bytes());
            }
            bytes.extend([0, 0]);
        }
    }
    bytes
}

/// A text STL with exponents in every number. Each body has a solid of its own.
fn text_stl(bodies: &[Body]) -> Vec<u8> {
    let mut text = String::new();
    for body in bodies {
        let points = corners(body);
        writeln!(text, "solid {}", body.0).unwrap();
        for face in FACES {
            text += "  facet normal 0e0 0e0 1e0\n    outer loop\n";
            for [x, y, z] in face.map(|corner| points[corner]) {
                writeln!(text, "      vertex {x:e} {y:e} {z:e}").unwrap();
            }
            text += "    endloop\n  endfacet\n";
        }
        writeln!(text, "endsolid {}", body.0).unwrap();
    }
    text.into_bytes()
}

fn print(root: &Path, arguments: &[&str]) -> Output {
    let config = root.join("config.toml");
    let slicer = serde_json::to_string(env!("CARGO_BIN_EXE_dutchman-fake-slicer")).unwrap();
    std::fs::write(&config, format!("[backend]\nkind = 'simulated'\nslice = true\n[slicer]\nkind = 'prusaslicer'\npath = {slicer}\n[[printers]]\nid = 'demo'\nname = 'Demo'\nmodel = 'Example'\nprinter_profile = 'Machine'\nprint_profile = 'Draft'\nfilament_profile = 'PLA'\n")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
        .arg("--config")
        .arg(config)
        .arg("--data-dir")
        .arg(root.join("data"))
        .args(arguments)
        .env("DUTCHMAN_FAKE_SLICER_ANY_ARGS", "1")
        .env_remove("DUTCHMAN_PRINT_PASSWORD")
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

/// Prepares the file under this name and returns the job.
fn job(name: &str, bytes: &[u8]) -> serde_json::Value {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join(name);
    std::fs::write(&file, bytes).unwrap();
    let file = file.to_str().unwrap();
    let out = print(root.path(), &["print", file, "--printer", "demo", "--json"]);
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{name}: {error}");
    let job: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(job["name"], name);
    // The model that the slicer read is the file, byte for byte.
    let kept = kept_model(&root.path().join("data")).unwrap();
    assert_eq!(std::fs::read(kept).unwrap(), bytes, "{name}");
    job
}

fn kept_model(folder: &Path) -> Option<std::path::PathBuf> {
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if path.is_dir() {
            if let Some(found) = kept_model(&path) {
                return Some(found);
            }
        } else if name == "input.3mf" || name == "input.stl" {
            return Some(path);
        }
    }
    None
}

const PLATE: Body = ("Plate", [0., 0., 0.], [60., 40., 5.]);
const POST: Body = ("Post", [20., 10., 5.], [10., 10., 25.]);

#[test]
fn models_whose_objects_all_start_at_one_height_get_no_note() {
    for (name, bodies, together) in [
        ("plate.3mf", &[PLATE][..], false),
        ("tall.3mf", &[("Tall", [0., 0., 0.], [6., 6., 120.])], false),
        // One inch by half an inch by a quarter, as an inch design is written.
        (
            "inches.3mf",
            &[("Inches", [0., 0., 0.], [25.4, 12.7, 6.35])],
            false,
        ),
        (
            "far.3mf",
            &[("Far", [5000., -3000., 700.], [20., 20., 10.])],
            false,
        ),
        (
            "below.3mf",
            &[("Below", [0., 0., -30.], [20., 20., 10.])],
            false,
        ),
        (
            "beside.3mf",
            &[PLATE, ("Pin", [80., 0., 0.], [5., 5., 30.])],
            false,
        ),
        // The same stack that gets a note as separate objects.
        ("one object.3mf", &[PLATE, POST], true),
    ] {
        let job = job(name, &three_mf("millimeter", bodies, together, ""));
        assert_eq!(job["estimate"]["seconds"], 123, "{name}");
        assert_eq!(job["estimate"]["note"], serde_json::Value::Null, "{name}");
    }
}

#[test]
fn a_body_that_stands_on_another_as_an_object_of_its_own_is_named() {
    let raised = " transform=\"1 0 0 0 1 0 0 0 1 90 90 -5\"";
    for (unit, turned, start) in [
        (
            "millimeter",
            "",
            "Object \"Post\" starts 5 mm above the lowest object in this 3MF. The slicer places each object on its own",
        ),
        ("millimeter", raised, "Object \"Post\" starts 5 mm above"),
        ("inch", "", "Object \"Post\" starts 127 mm above"),
    ] {
        let job = job("stack.3mf", &three_mf(unit, &[PLATE, POST], false, turned));
        let note = job["estimate"]["note"].as_str().unwrap();
        assert!(note.starts_with(start), "{note}");
    }
}

#[test]
fn check_prepare_and_the_start_question_show_the_note() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("stack.3mf");
    std::fs::write(&file, three_mf("millimeter", &[PLATE, POST], false, "")).unwrap();
    let file = file.to_str().unwrap();
    let start = "Object \"Post\" starts 5 mm above the lowest object";
    let out = print(root.path(), &["check", "demo", "--prepare", file]);
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains(start));
    // Without a terminal the start question is refused, after the estimate and note.
    let out = print(root.path(), &["print", file, "--printer", "demo"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains(start));
}

#[test]
fn stl_files_with_long_and_accented_names_and_exponents_are_accepted() {
    let long = "Größe \"A/B\" ".repeat(12);
    let named: Body = (&long, [-1e-7, 2.5e3, -30.], [20., 1e-3, 10.]);
    for bodies in [&[PLATE][..], &[named], &[PLATE, POST]] {
        for bytes in [binary_stl(bodies), text_stl(bodies)] {
            let job = job("part.stl", &bytes);
            assert_eq!(job["estimate"]["note"], STL_NOTE);
        }
    }
}

#[test]
fn names_with_accents_quotes_and_slashes_stay_readable() {
    let body: Body = (
        "Halter &quot;Größe&quot; 1/2 \\ &lt;A&gt; &amp; B",
        [0., 0., 40.],
        [5., 5., 5.],
    );
    let bytes = three_mf("millimeter", &[PLATE, body], false, "");
    let job = job("Halter Größe 'A' & Zubehör.3mf", &bytes);
    let note = job["estimate"]["note"].as_str().unwrap();
    assert!(note.contains("Halter Größe 1/2"), "{note}");
    assert!(note.contains("<A> & B\" starts 40 mm above"), "{note}");
}
