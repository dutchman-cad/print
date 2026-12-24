//! Test fixture: checks exact arguments and writes synthetic output.
use std::io::Write as _;
use std::path::Path;

fn mode_is(name: &str) -> bool {
    std::fs::read_to_string("mode").is_ok_and(|mode| mode == name)
}

/// One entry for each printed part: every item of a 3MF, else one.
fn parts(input: Option<&String>) -> String {
    let items = input
        .and_then(|path| std::fs::File::open(path).ok())
        .and_then(|file| zip::ZipArchive::new(file).ok())
        .and_then(|mut zip| std::io::read_to_string(zip.by_name("3D/3dmodel.model").ok()?).ok())
        .map_or(0, |model| model.matches("<item ").count());
    vec!["{\"name\":\"input\"}"; items.max(1)].join(",")
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    if let Ok(text) = std::env::var("DUTCHMAN_FAKE_TERMINAL_DIAGNOSTIC") {
        eprintln!("{text}");
        std::process::exit(7);
    }
    let args: Vec<_> = std::env::args().skip(1).collect();
    // Print's question before slicing: which parts the model has, and how large the bed is.
    if args.iter().any(|arg| arg == "--info") {
        std::fs::write("asked.json", serde_json::to_vec(&args)?)?;
        let one = || "[input.3mf]\nsize_x = 20.000000\n".to_owned();
        print!(
            "{}",
            std::fs::read_to_string("info").unwrap_or_else(|_| one())
        );
        if mode_is("info-fails") {
            std::process::exit(7);
        }
        let save = args.iter().find_map(|arg| arg.strip_prefix("--save="));
        if let (Some(path), Ok(settings)) = (save, std::fs::read("settings")) {
            std::fs::write(path, settings)?;
        }
        return Ok(());
    }
    // A service started by a test slices in a folder the test cannot write to, so such a
    // test may ask for the argument check to be skipped.
    if std::env::var_os("DUTCHMAN_FAKE_SLICER_ANY_ARGS").is_none() {
        let expected: Vec<String> = serde_json::from_slice(&std::fs::read("expected.json")?)?;
        if args != expected {
            return Err(format!("Arguments differ: {args:?}, expected {expected:?}").into());
        }
    }
    std::fs::write("started", b"started")?;
    let mode = std::fs::read_to_string("mode").unwrap_or_default();
    match mode.as_str() {
        "sleep" => {
            println!("waiting for slice");
            std::thread::sleep(std::time::Duration::from_secs(3));
            std::fs::write("finished", b"finished")?;
        }
        "nothing" => return Ok(()),
        "truncated" => {
            std::fs::write("sliced.3mf", b"PK\x03\x04")?;
            return Ok(());
        }
        "oversized" => {
            std::fs::File::create("sliced.gcode")?.set_len((512 << 20) + 1)?;
            return Ok(());
        }
        "fail" | "flood" => {
            for _ in 0..if mode == "flood" { 200000 } else { 10000 } {
                println!("old stdout");
                eprintln!("old stderr");
            }
            println!("last stdout");
            eprintln!("last stderr");
            std::process::exit(7);
        }
        _ => (),
    }
    use base64::Engine as _;
    let png = base64::engine::general_purpose::STANDARD.decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=")?;
    if let Some(path) = args
        .iter()
        .find_map(|s| s.strip_prefix("--output="))
        .or_else(|| {
            args.windows(2)
                .find(|pair| pair.first().is_some_and(|s| s == "-o"))
                .and_then(|pair| pair.get(1))
                .map(String::as_str)
        })
    {
        let mut file = std::fs::File::create(path)?;
        if mode == "binary" {
            file.write_all(b"GCDE\0binary")?;
            return Ok(());
        }
        if let Ok(gcode) = std::fs::read("output.gcode") {
            file.write_all(&gcode)?;
            return Ok(());
        }
        if mode == "missing" {
            writeln!(file, "G1 X0\n; objects_info = {{\"objects\":[{{}}]}}")?;
            return Ok(());
        }
        writeln!(file, "; estimated printing time (normal mode) = 2m 3s\n; filament used [mm] = 450\n; filament used [g] = 1.5\n; total layers count = 12\n; nozzle_diameter = 0.4\n; objects_info = {{\"objects\":[{}]}}", parts(args.last()))?;
        writeln!(
            file,
            "; thumbnail begin 1x1 0\n; {}\n; thumbnail end\nG1 X0",
            base64::engine::general_purpose::STANDARD.encode(&png)
        )?;
    } else {
        let path = args
            .iter()
            .find_map(|s| s.strip_prefix("--export-3mf="))
            .ok_or("No export")?;
        let mut zip = zip::ZipWriter::new(std::fs::File::create(Path::new(path))?);
        let filaments = if mode == "multi" {
            b"{\"filament_type\":[\"PLA\",\"PETG\"]}".as_slice()
        } else {
            b"{\"filament_type\":[\"PLA\"]}".as_slice()
        };
        let mut gcode = b"; nozzle_diameter = 0.4\n; model printing time: 1m 50s; total estimated time: 2m 3s\n; total filament length [mm] : 450\n; total filament weight [g] : 1.5\n; total layer number: 12\nG1 X0".to_vec();
        if mode == "hardened" {
            gcode.extend_from_slice(b"\n; nozzle_type = hardened_steel\n");
        }
        // The parts of the model, and those on the plates, as OrcaSlicer 2.0.0 writes them.
        let build = std::fs::read_to_string("build")
            .unwrap_or_else(|_| "<item objectid=\"2\" printable=\"1\"/>".into());
        let plates = std::fs::read_to_string("plates").unwrap_or_else(|_| {
            "<plate><object identify_id=\"8\" name=\"Box\" skipped=\"false\" /></plate>".into()
        });
        for (name, bytes) in [
            ("3D/3dmodel.model", build.as_bytes()),
            ("Metadata/slice_info.config", plates.as_bytes()),
            ("Metadata/plate_1.gcode", gcode.as_slice()),
            ("Metadata/plate_1.png", png.as_slice()),
            ("Metadata/project_settings.config", filaments),
        ] {
            zip.start_file(name, zip::write::SimpleFileOptions::default())?;
            zip.write_all(bytes)?;
        }
        zip.finish()?;
    }
    Ok(())
}
