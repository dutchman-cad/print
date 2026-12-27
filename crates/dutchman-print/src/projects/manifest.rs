use crate::backend::Options;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    io::Read as _,
    path::{Path, PathBuf},
};

pub const MAX_PARTS: usize = 500;
pub const MAX_FILE: u64 = 200 << 20;
pub const MAX_MANIFEST: u64 = 1 << 20;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Spec {
    pub name: String,
    pub parts: Vec<Part>,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Part {
    pub file: PathBuf,
    pub count: u32,
    pub material: String,
    pub printer: String,
    pub options: Options,
    pub note: String,
    pub line: usize,
}
#[derive(Clone, Debug, Serialize)]
pub struct Issue {
    pub line: usize,
    pub message: String,
}
#[derive(Clone, Debug, Serialize)]
pub struct Check {
    pub valid: bool,
    pub issues: Vec<Issue>,
    pub project: Option<Spec>,
}

type Field = Option<toml::Spanned<toml::Value>>;
#[derive(Deserialize)]
struct Raw {
    name: Field,
    #[serde(default)]
    parts: Vec<toml::Spanned<RawPart>>,
}
#[derive(Deserialize)]
struct RawPart {
    file: Field,
    count: Field,
    material: Field,
    printer: Field,
    options: Field,
    note: Field,
}

pub(crate) fn read(path: &Path, cap: u64) -> Result<Vec<u8>, String> {
    // Refuse special files before opening, and avoid following a swapped symlink on Unix.
    if !std::fs::symlink_metadata(path)
        .map_err(|_| "Cannot read the file. Restore it and check access.")?
        .file_type()
        .is_file()
    {
        return Err("Choose a regular file, not a link or device.".into());
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.custom_flags(
            (rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32,
        );
    }
    let file = options
        .open(path)
        .map_err(|_| "Cannot read the file. Restore it and check access.")?;
    let meta = file
        .metadata()
        .map_err(|_| "Cannot inspect the file. Check access.")?;
    if !meta.is_file() || meta.len() > cap {
        return Err("The file is not regular or exceeds the project size limit. Choose a smaller regular file.".into());
    }
    let mut bytes = Vec::new();
    file.take(cap.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|_| "Cannot read the file. Restore it and check access.")?;
    if bytes.len() as u64 > cap {
        return Err("The file exceeds the project size limit. Choose a smaller file.".into());
    }
    Ok(bytes)
}
/// Where `path` really is, if that is inside `folder`. Links and `..` on the way are followed
/// first, so neither can lead out. A missing file gets the same answer as one outside, so the
/// answer says nothing about the rest of the disk. Repeat this for every read: the folder can
/// change after a project was added.
pub(crate) fn inside(folder: &Path, path: &Path) -> Result<PathBuf, String> {
    let outside = || {
        "Choose a file inside the projects folder that is set in the config of the service."
            .to_owned()
    };
    let folder = folder.canonicalize().map_err(|_| {
        "Cannot read the projects folder. Check that it exists and that the service can read it."
    })?;
    let name = path.file_name().ok_or_else(outside)?;
    let parent = path
        .parent()
        .and_then(|parent| parent.canonicalize().ok())
        .filter(|parent| parent.starts_with(&folder))
        .ok_or_else(outside)?;
    let path = parent.join(name);
    if std::fs::symlink_metadata(&path).is_err() {
        return Err(outside());
    }
    Ok(path)
}
/// Read a file that a request named, which must be inside `folder`.
pub(crate) fn read_inside(folder: &Path, path: &Path, cap: u64) -> Result<Vec<u8>, String> {
    read(&inside(folder, path)?, cap)
}
pub(crate) fn hash(bytes: &[u8]) -> String {
    crate::safety::hash(bytes)
}
fn line(text: &str, at: usize) -> usize {
    text.get(..at)
        .unwrap_or_default()
        .bytes()
        .filter(|b| *b == b'\n')
        .count()
        + 1
}
fn issue(issues: &mut Vec<Issue>, line: usize, message: impl Into<String>) {
    issues.push(Issue {
        line,
        message: message.into(),
    });
}
fn text_field(
    field: &Field,
    text: &str,
    fallback: usize,
    name: &str,
    default: Option<&str>,
    issues: &mut Vec<Issue>,
) -> String {
    if field.is_none() {
        if let Some(value) = default {
            return value.into();
        }
    }
    let value = field.as_ref().and_then(|f| f.get_ref().as_str());
    if let Some(value) = value.filter(|s| {
        (default == Some("") || !s.trim().is_empty())
            && s.len() <= 256
            && !s.chars().any(char::is_control)
    }) {
        return value.into();
    }
    issue(
        issues,
        field
            .as_ref()
            .map_or(fallback, |f| line(text, f.span().start)),
        format!("{name}: use 1 to 256 bytes of plain text."),
    );
    String::new()
}
/// Check all semantic problems; a syntax problem must be fixed before later TOML can be read.
pub fn check(path: &Path) -> Check {
    report(parse(path, None))
}
/// The same check for the service, which reads nothing outside `folder`.
pub(crate) fn check_inside(folder: &Path, path: &Path) -> Check {
    report(inside(folder, path).and_then(|path| parse(&path, Some(folder))))
}
fn report(parsed: Result<Check, String>) -> Check {
    match parsed {
        Ok(report) => report,
        Err(message) => Check {
            valid: false,
            issues: vec![Issue { line: 1, message }],
            project: None,
        },
    }
}
fn parse(path: &Path, folder: Option<&Path>) -> Result<Check, String> {
    let bytes = read(path, MAX_MANIFEST)?;
    let text = std::str::from_utf8(&bytes).map_err(|_| "Save the project as UTF-8 TOML.")?;
    let raw: Raw = match toml::from_str(text) {
        Ok(raw) => raw,
        Err(error) => {
            return Ok(Check {
                valid: false,
                project: None,
                issues: vec![Issue {
                    line: error.span().map_or(1, |s| line(text, s.start)),
                    message: "Cannot read this TOML entry. Check its spelling and value type."
                        .into(),
                }],
            })
        }
    };
    let mut issues = Vec::new();
    let name = text_field(&raw.name, text, 1, "name", None, &mut issues);
    if raw.parts.is_empty() || raw.parts.len() > MAX_PARTS {
        issue(&mut issues, 1, "Use 1 to 500 parts.");
    }
    let base = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|_| "Cannot resolve the project folder.")?
            .join(path)
    };
    let parent = base.parent().ok_or("Choose a project file in a folder.")?;
    let mut parts = Vec::new();
    for item in raw.parts.into_iter().take(MAX_PARTS) {
        let at = line(text, item.span().start);
        let p = item.into_inner();
        let file = text_field(&p.file, text, at, "file", None, &mut issues);
        let file = parent.join(file);
        if let Some(Err(message)) = folder.map(|folder| inside(folder, &file)) {
            issue(
                &mut issues,
                p.file.as_ref().map_or(at, |f| line(text, f.span().start)),
                format!("file: {message}"),
            );
            // Say nothing more about a file that may not be looked at.
            continue;
        }
        if !supported(&file) {
            issue(
                &mut issues,
                p.file.as_ref().map_or(at, |f| line(text, f.span().start)),
                "file: choose a .3mf, .stl, .gcode, or .bgcode file.",
            );
        }
        match std::fs::symlink_metadata(&file) {
            Ok(m) if m.file_type().is_file() && m.len() <= MAX_FILE => {},
            _ => issue(&mut issues, p.file.as_ref().map_or(at, |f| line(text, f.span().start)), "file: missing, not a regular file, or larger than 200 MiB. Restore it or choose a smaller regular file."),
        }
        let count = p
            .count
            .as_ref()
            .and_then(|f| f.get_ref().as_integer())
            .and_then(|n| u32::try_from(n).ok());
        if !count.is_some_and(|n| (1..=10000).contains(&n)) {
            issue(
                &mut issues,
                p.count.as_ref().map_or(at, |f| line(text, f.span().start)),
                "count: use a whole number from 1 to 10000.",
            );
        }
        let material = text_field(&p.material, text, at, "material", None, &mut issues);
        let printer = text_field(&p.printer, text, at, "printer", Some("any"), &mut issues);
        if printer.len() > 64
            || !printer
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
        {
            issue(&mut issues, p.printer.as_ref().map_or(at, |f| line(text, f.span().start)), "printer: choose any or a printer ID of 1 to 64 ASCII letters, digits, hyphens or underscores.");
        }
        let note = text_field(&p.note, text, at, "note", Some(""), &mut issues);
        let options: Options = match p
            .options
            .as_ref()
            .map(|o| o.get_ref().clone().try_into())
            .transpose()
        {
            Ok(value) => value.unwrap_or_default(),
            Err(_) => {
                issue(
                    &mut issues,
                    p.options
                        .as_ref()
                        .map_or(at, |f| line(text, f.span().start)),
                    "options: use the documented job options table.",
                );
                Options::default()
            }
        };
        if options.validate().is_err()
            || options.plate == Some(0)
            || options
                .name
                .as_ref()
                .is_some_and(|s| s.is_empty() || s.len() > 256 || s.chars().any(char::is_control))
        {
            issue(
                &mut issues,
                p.options
                    .as_ref()
                    .map_or(at, |f| line(text, f.span().start)),
                "options: use plain names of 1 to 256 bytes and a plate number from 1.",
            );
        }
        parts.push(Part {
            file,
            count: count.unwrap_or(1),
            material,
            printer,
            note,
            options,
            line: at,
        });
    }
    Ok(Check {
        valid: issues.is_empty(),
        project: Some(Spec { name, parts }),
        issues,
    })
}
pub(crate) fn supported(path: &Path) -> bool {
    path.extension().and_then(|s| s.to_str()).is_some_and(|s| {
        ["3mf", "stl", "gcode", "bgcode"]
            .iter()
            .any(|e| s.eq_ignore_ascii_case(e))
    })
}

/// A nonrecursive, sorted inventory. Sliced 3MF plate names come from zip metadata only.
pub fn new(folder: &Path) -> Result<PathBuf, String> {
    let mut paths = Vec::new();
    for (count, entry) in std::fs::read_dir(folder)
        .map_err(|_| "Cannot read the model folder. Check access.")?
        .enumerate()
    {
        if count >= 1000 {
            return Err(
                "The folder has too many entries. Use a folder with at most 1000 entries.".into(),
            );
        }
        let entry = entry.map_err(|_| "Cannot read a folder entry. Check access.")?;
        if paths.len() >= MAX_PARTS {
            return Err("The folder has too many models. Use at most 500 parts.".into());
        }
        if supported(&entry.path()) && entry.file_type().is_ok_and(|t| t.is_file()) {
            paths.push(entry.path());
        }
    }
    paths.sort();
    let mut parts = Vec::new();
    let mut total = 0u64;
    for path in paths {
        let bytes = read(&path, MAX_FILE)?;
        total = total.saturating_add(bytes.len() as u64);
        if total > 2 << 30 {
            return Err(
                "Project files exceed 2 GiB. Split this project into smaller projects.".into(),
            );
        }
        let mut plates = BTreeMap::new();
        if path
            .extension()
            .and_then(|s| s.to_str())
            .is_some_and(|s| s.eq_ignore_ascii_case("3mf"))
        {
            let mut zip = zip::ZipArchive::new(std::io::Cursor::new(&bytes))
                .map_err(|_| "Cannot read a 3MF archive. Check the model files.")?;
            if zip.len() > 5000 {
                return Err("A 3MF has too many entries. Export a smaller file.".into());
            }
            for i in 0..zip.len() {
                let entry = zip
                    .by_index(i)
                    .map_err(|_| "Cannot read a 3MF entry. Export the file again.")?;
                let name = entry
                    .name()
                    .map_err(|_| "Cannot read a 3MF entry. Export the file again.")?;
                if let Some(number) = name
                    .strip_prefix("Metadata/plate_")
                    .and_then(|s| s.strip_suffix(".gcode"))
                    .and_then(|s| s.parse::<u32>().ok())
                    .filter(|n| *n > 0)
                {
                    plates.insert(number, ());
                }
            }
        }
        let file = PathBuf::from(path.file_name().ok_or("Choose a named model file.")?);
        let plates: Vec<Option<u32>> = if plates.is_empty() {
            vec![None]
        } else {
            plates.keys().copied().map(Some).collect()
        };
        for plate in plates {
            if parts.len() >= MAX_PARTS {
                return Err("Use at most 500 parts, including plates.".into());
            }
            parts.push(Part {
                file: file.clone(),
                count: 1,
                material: "unspecified".into(),
                printer: "any".into(),
                options: Options {
                    plate,
                    ..Default::default()
                },
                note: "".into(),
                line: 1,
            });
        }
    }
    if parts.is_empty() {
        return Err("No supported models were found. Add model files to the folder.".into());
    }
    let mut value = toml::Value::try_from(Spec {
        name: "New project".into(),
        parts,
    })
    .map_err(|_| "Cannot encode the project file.")?;
    if let Some(parts) = value.get_mut("parts").and_then(toml::Value::as_array_mut) {
        for part in parts {
            if let Some(t) = part.as_table_mut() {
                t.remove("line");
            }
        }
    }
    let text = toml::to_string_pretty(&value).map_err(|_| "Cannot encode the project file.")?;
    if text.len() as u64 > MAX_MANIFEST {
        return Err("The generated manifest is too large. Use fewer parts.".into());
    }
    let target = folder.join("project.toml");
    crate::private_write::Pending::create(&target, &text)
        .map_err(|_| {
            "Cannot create project.toml. Check access and choose a folder without that file."
        })?
        .keep();
    Ok(target)
}
