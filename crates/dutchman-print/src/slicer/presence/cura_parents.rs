//! Whether the definitions that Cura files inherit are there. Judges what preparation's own
//! walk read; looks nothing up again.

use std::collections::{HashMap, HashSet};
use std::io::Read as _;
use std::path::{Path, PathBuf};

use super::super::cura::{self, FileState, Parent, Visit};
use super::{Config, Item, Outcome, Slicer};

/// Folders or files named in one message.
const MAX_NAMED: usize = 8;

impl Slicer<'_> {
    /// Adds an item for each inherited definition that a job cannot use, or may not find.
    /// `files` has only the configured files that can be read.
    pub(super) fn cura_parents(&self, files: &Config, items: &mut Vec<Item>) {
        let search = std::env::var_os("CURA_ENGINE_SEARCH_PATH");
        let read = cura::inherited(files, search.as_deref());
        let chain = Chain::new(&read.visits);
        let (program, _) = super::super::locate(self.config);
        let engine = program.as_deref().is_some_and(is_binary);
        let mut named = HashSet::new();
        for (index, visit) in chain.distinct() {
            let sure = chain.sure.contains(&index);
            if !visit.json && !visit.configured {
                items.push(self.not_json(visit, sure));
            }
            for parent in visit.parents.iter().filter(|p| p.files.is_empty()) {
                let folders = cura::folders(&visit.path, &read.search);
                let item = self.absent(visit, parent, folders, engine, sure);
                if named.insert((parent.name.as_str(), item.result == Outcome::Missing)) {
                    items.push(item);
                }
            }
        }
        for (circle, sure) in chain.circles() {
            items.extend(self.circle(&circle, sure));
        }
        if let (Some(state), Some(last)) = (read.stopped, read.visits.last()) {
            let setting = self.setting(last);
            let (result, message) = if matches!(state, FileState::TooLarge) {
                (
                    Outcome::Refused,
                    format!(
                        "A job for a real printer would be refused: {}",
                        cura::TOO_LARGE
                    ),
                )
            } else {
                (
                    Outcome::CannotTell,
                    format!("You cannot read this inherited file. Make it readable, or change {setting} to a file that does not inherit from it."),
                )
            };
            items.push(self.item(last.setting, Some(&last.path), result, message));
        }
    }

    fn setting(&self, visit: &Visit) -> String {
        format!("{}.{}", self.key, visit.setting)
    }

    fn shown(&self, path: &Path) -> String {
        // The folder of a bare file name is empty.
        let path = if path.as_os_str().is_empty() {
            Path::new(".")
        } else {
            path
        };
        (self.public)(&path.display().to_string())
    }

    fn list<'p>(&self, paths: impl Iterator<Item = &'p Path>) -> String {
        let mut shown: Vec<String> = paths.map(|path| self.shown(path)).collect();
        let more = shown.len().saturating_sub(MAX_NAMED);
        shown.truncate(MAX_NAMED);
        if more > 0 {
            shown.push(format!("and {more} more"));
        }
        shown.join(", ")
    }

    fn absent<'p>(
        &self,
        visit: &Visit,
        parent: &Parent,
        folders: impl Iterator<Item = &'p Path>,
        engine: bool,
        sure: bool,
    ) -> Item {
        let file = format!("{}.def.json", parent.name);
        let from = self.shown(&visit.path);
        let setting = self.setting(visit);
        let needs = if parent.extruder {
            "names this extruder definition"
        } else {
            "inherits from this definition"
        };
        let mut seen = HashSet::new();
        let folders = self.list(folders.filter(|folder| seen.insert(folder.to_path_buf())));
        let help = format!("Put it in one of them, add its folder to CURA_ENGINE_SEARCH_PATH, or set {setting} to a file that is in the same folder as the definitions it needs.");
        let start = format!("{from} {needs}, and it is not in the folders searched: {folders}.");
        let doubt = if parent.hidden {
            Some("You have no access to one of them, so it may be there.")
        } else if !sure {
            Some("Another folder has a file with the same name as one of the files that lead to it, and Print does not know which one the program uses.")
        } else if !engine {
            Some("The program is a script, or Print cannot read it, so it may search folders that Print does not know.")
        } else {
            None
        };
        let (result, message) = match doubt {
            None => (Outcome::Missing, format!("{start} {help}")),
            Some(doubt) => (
                Outcome::CannotTell,
                format!("{start} {doubt} If slicing fails: {help}"),
            ),
        };
        self.item(visit.setting, Some(Path::new(&file)), result, message)
    }

    fn not_json(&self, visit: &Visit, sure: bool) -> Item {
        let setting = self.setting(visit);
        let help = format!(
            "Install it again, or change {setting} to a file that does not inherit from it."
        );
        let (result, message) = if sure {
            (
                Outcome::Missing,
                format!("This inherited file is not valid JSON, so there are no usable settings. {help}"),
            )
        } else {
            (
                Outcome::CannotTell,
                format!("This inherited file is not valid JSON. Print does not know whether the program uses it or a file with the same name in another folder. {help}"),
            )
        };
        self.item(visit.setting, Some(&visit.path), result, message)
    }

    fn circle(&self, circle: &[&Visit], sure: bool) -> Option<Item> {
        let first = circle.first()?;
        let setting = self.setting(first);
        let files = self.list(circle.iter().map(|visit| visit.path.as_path()));
        let help = format!(
            "Change \"inherits\" in one of them, or change {setting} to a file that does not inherit from them."
        );
        let (result, message) = if sure {
            (
                Outcome::Refused,
                format!("It has cyclic inheritance, so a job cannot use it. The circle is: {files}. {help}"),
            )
        } else {
            (
                Outcome::CannotTell,
                format!("It may have cyclic inheritance. The circle is: {files}. Another folder has a file with the same name as one of them, and Print does not know which one the program uses. {help}"),
            )
        };
        Some(self.item(first.setting, Some(&first.path), result, message))
    }
}

/// How the files that were read lead to each other.
struct Chain<'a> {
    visits: &'a [Visit],
    /// The first visit of each path. A configured file can be inherited too.
    index: HashMap<&'a Path, usize>,
    /// Files that the engine reads whatever order it searches folders in.
    sure: HashSet<usize>,
}

impl<'a> Chain<'a> {
    fn new(visits: &'a [Visit]) -> Self {
        let mut index = HashMap::new();
        for (i, visit) in visits.iter().enumerate() {
            index.entry(visit.path.as_path()).or_insert(i);
        }
        let mut chain = Self {
            visits,
            index,
            sure: HashSet::new(),
        };
        let mut next: Vec<usize> = chain
            .distinct()
            .filter(|(_, visit)| visit.configured)
            .map(|(i, _)| i)
            .collect();
        while let Some(i) = next.pop() {
            if !chain.sure.insert(i) {
                continue;
            }
            let parents = visits.get(i).into_iter().flat_map(|v| &v.parents);
            for parent in parents.filter(|p| one_file(&p.files)) {
                next.extend(parent.files.iter().filter_map(|f| chain.find(f)));
            }
        }
        chain
    }

    fn find(&self, path: &Path) -> Option<usize> {
        self.index.get(path).copied()
    }

    fn distinct(&self) -> impl Iterator<Item = (usize, &'a Visit)> + '_ {
        self.visits
            .iter()
            .enumerate()
            .filter(move |(i, visit)| self.find(&visit.path) == Some(*i))
    }

    /// Each circle of `inherits`, ending with the file it starts with, and whether the engine
    /// is certain to meet it. Follows the first match, which is beside the file if one is there.
    fn circles(&self) -> Vec<(Vec<&'a Visit>, bool)> {
        let mut circles = Vec::new();
        let mut done = HashSet::new();
        for (start, _) in self.distinct() {
            let mut path: Vec<(usize, &'a Visit, bool)> = Vec::new();
            let mut next = Some(start);
            while let Some(i) = next {
                if let Some(at) = path.iter().position(|(seen, ..)| *seen == i) {
                    let circle = path.iter().skip(at);
                    let sure = circle
                        .clone()
                        .all(|(i, _, only)| *only && self.sure.contains(i));
                    let mut files: Vec<_> = circle.map(|(_, visit, _)| *visit).collect();
                    files.extend(self.visits.get(i));
                    circles.push((files, sure));
                    break;
                }
                let Some(visit) = self.visits.get(i).filter(|_| !done.contains(&i)) else {
                    break;
                };
                let parent = visit.parents.iter().find(|parent| !parent.extruder);
                let files = parent
                    .map(|parent| parent.files.as_slice())
                    .unwrap_or_default();
                path.push((i, visit, one_file(files)));
                next = files.first().and_then(|file| self.find(file));
            }
            done.extend(path.iter().map(|(i, ..)| *i));
        }
        circles
    }
}

/// Whether all matches are one file, also when two search folders are the same folder.
fn one_file(files: &[PathBuf]) -> bool {
    let Some((first, rest)) = files.split_first() else {
        return false;
    };
    rest.is_empty()
        || std::fs::canonicalize(first).is_ok_and(|first| {
            rest.iter()
                .all(|file| std::fs::canonicalize(file).is_ok_and(|file| file == first))
        })
}

/// A script can give the engine more search folders; so can a program that cannot be read.
fn is_binary(program: &Path) -> bool {
    let script = program.extension().is_some_and(|extension| {
        extension.eq_ignore_ascii_case("bat") || extension.eq_ignore_ascii_case("cmd")
    });
    let mut start = [0; 2];
    !script
        && std::fs::File::open(program)
            .and_then(|mut file| file.read_exact(&mut start))
            .is_ok_and(|()| start != *b"#!")
}
