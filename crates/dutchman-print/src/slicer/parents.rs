//! Which OrcaSlicer preset a name means when several presets have it.
//!
//! OrcaSlicer's command line does not follow `inherits`, so what its window would choose could not
//! be watched. These rules come from the presets it installs: a preset names a parent of its own
//! vendor or one of the filament library that all vendors share. Where neither settles it, the
//! preset stays refused.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use super::CatalogEntry;

/// The vendor folder with the filament presets that every vendor's own ones may inherit from.
const LIBRARY: &str = "OrcaFilamentLibrary";

/// The presets that `name` can mean: those of the child's vendor or account if there are any, then
/// for a built-in child those of the shared library, then all. `child` is the preset that inherits,
/// and the folder of its vendor or account.
pub(super) fn candidates(
    catalog: &[CatalogEntry],
    name: &str,
    child: Option<(&CatalogEntry, &Path)>,
) -> Vec<usize> {
    let within = |folder: Option<&Path>| -> Vec<usize> {
        catalog
            .iter()
            .enumerate()
            .filter(|(_, entry)| {
                entry.name == name && folder.is_none_or(|folder| entry.path.starts_with(folder))
            })
            .map(|(index, _)| index)
            .collect()
    };
    let Some((child, vendor)) = child else {
        return within(None);
    };
    let near = within(Some(vendor));
    if near.len() > 1 {
        // A vendor can keep a second set of presets, with its own parents, in a subfolder.
        let beside: Vec<_> = near
            .iter()
            .copied()
            .filter(|index| {
                catalog
                    .get(*index)
                    .is_some_and(|entry| entry.path.parent() == child.path.parent())
            })
            .collect();
        return if beside.is_empty() { near } else { beside };
    }
    if !near.is_empty() {
        return near;
    }
    let library = vendor.parent().map(|folder| folder.join(LIBRARY));
    if let Some(library) = library.filter(|_| !child.own) {
        let shared = within(Some(&library));
        if !shared.is_empty() {
            return shared;
        }
    }
    within(None)
}

/// Drops a built-in preset file that its vendor's own list leaves out, when the vendor lists
/// another one of the same name. A list that cannot be read changes nothing.
pub(super) fn drop_unlisted(root: &Path, category: &str, catalog: &mut Vec<CatalogEntry>) {
    let system = root.join("system");
    let mut same: BTreeMap<(OsString, String), Vec<PathBuf>> = BTreeMap::new();
    for entry in catalog.iter() {
        if let Some((vendor, file)) = vendor_file(&system, &entry.path) {
            let files = same.entry((vendor, entry.name.clone())).or_default();
            files.push(file);
        }
    }
    same.retain(|_, files| files.len() > 1);
    let vendors: BTreeSet<OsString> = same.keys().map(|(vendor, _)| vendor.clone()).collect();
    let mut dropped = BTreeSet::new();
    for vendor in vendors {
        let Some(listed) = listed(&system, &vendor, category) else {
            continue;
        };
        for files in same
            .iter()
            .filter(|((of, _), _)| *of == vendor)
            .map(|(_, files)| files)
        {
            if files.iter().any(|file| listed.contains(file)) {
                let folder = system.join(&vendor);
                let unlisted = files.iter().filter(|file| !listed.contains(*file));
                dropped.extend(unlisted.map(|file| folder.join(file)));
            }
        }
    }
    if !dropped.is_empty() {
        catalog.retain(|entry| !dropped.contains(&entry.path));
    }
}

/// The vendor folder of a built-in preset, and its file below that folder.
fn vendor_file(system: &Path, path: &Path) -> Option<(OsString, PathBuf)> {
    let mut parts = path.strip_prefix(system).ok()?.components();
    let vendor = parts.next()?.as_os_str().to_owned();
    Some((vendor, parts.as_path().to_path_buf()))
}

/// The files of one category that `system/<vendor>.json` lists.
fn listed(system: &Path, vendor: &OsStr, category: &str) -> Option<BTreeSet<PathBuf>> {
    let mut name = vendor.to_owned();
    name.push(".json");
    // Bounded like a preset, but not counted among the presets.
    let list = super::read_preset(&system.join(name), &mut 0).ok()?;
    let files = list
        .get(format!("{category}_list"))?
        .as_array()?
        .iter()
        .filter_map(|entry| entry.get("sub_path")?.as_str())
        .map(PathBuf::from)
        .collect();
    Some(files)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::super::{catalog, preset, searched};
    use serde_json::{json, Value};
    use std::path::Path;

    fn write(root: &Path, file: &str, preset: &Value) {
        let path = root.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, preset.to_string()).unwrap();
    }

    /// The `mark` that the preset inherits, or the refusal.
    fn mark(root: &Path, category: &str, name: &str) -> Result<String, String> {
        let path = preset(root, category, name, root)?;
        let preset: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        Ok(preset.get("mark").unwrap().as_str().unwrap().into())
    }

    #[test]
    fn a_built_in_filament_takes_a_shared_parent_from_the_library() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        for vendor in ["Alpha", "Beta", "OrcaFilamentLibrary"] {
            let base = json!({"name":"base","mark":vendor});
            write(root, &format!("system/{vendor}/filament/base.json"), &base);
        }
        let child = json!({"name":"Gamma PLA","inherits":"base"});
        write(root, "system/Gamma/filament/pla.json", &child);
        let child = json!({"name":"Beta PLA","inherits":"base"});
        write(root, "system/Beta/filament/pla.json", &child);
        assert_eq!(
            mark(root, "filament", "Gamma PLA").unwrap(),
            "OrcaFilamentLibrary"
        );
        // The vendor's own parent goes first.
        assert_eq!(mark(root, "filament", "Beta PLA").unwrap(), "Beta");
        // Nothing says which one a preset of the user means.
        let child = json!({"name":"Mine","inherits":"base"});
        write(root, "user/default/filament/mine.json", &child);
        let error = mark(root, "filament", "Mine").unwrap_err();
        assert!(
            error.starts_with(
                "Orca profile \"base\" is ambiguous. Profile \"Mine\" inherits from it."
            ),
            "{error}"
        );
        assert!(error.ends_with("Choose another profile."), "{error}");
    }

    #[test]
    fn a_parent_that_only_two_other_vendors_have_stays_refused() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        for vendor in ["Alpha", "Beta"] {
            let base = json!({"name":"base","mark":vendor});
            write(root, &format!("system/{vendor}/process/base.json"), &base);
        }
        let child = json!({"name":"Draft","inherits":"base"});
        write(root, "system/Gamma/process/draft.json", &child);
        let error = mark(root, "process", "Draft").unwrap_err();
        assert!(error.contains("is ambiguous"), "{error}");
    }

    #[test]
    fn a_second_set_of_presets_uses_the_parents_beside_it() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        for (folder, set) in [("machine", "first"), ("machine/second", "second")] {
            let base = json!({"name":"base","mark":set});
            write(root, &format!("system/Alpha/{folder}/base.json"), &base);
            let child = json!({"name":set,"inherits":"base"});
            write(root, &format!("system/Alpha/{folder}/child.json"), &child);
        }
        assert_eq!(mark(root, "machine", "first").unwrap(), "first");
        assert_eq!(mark(root, "machine", "second").unwrap(), "second");
    }

    #[test]
    fn a_preset_that_the_vendor_does_not_list_gives_way_to_a_listed_one() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        for file in ["listed", "left over"] {
            let preset = json!({"name":"Draft","mark":file});
            write(root, &format!("system/Alpha/process/{file}.json"), &preset);
        }
        // Without the vendor's list, or with a damaged one, nothing says which one counts.
        assert!(mark(root, "process", "Draft").is_err());
        write(root, "system/Alpha.json", &json!({"process_list":7}));
        assert!(mark(root, "process", "Draft").is_err());
        let list = json!({"process_list":[{"name":"Draft","sub_path":"process/listed.json"},{"name":"x"}]});
        write(root, "system/Alpha.json", &list);
        assert_eq!(mark(root, "process", "Draft").unwrap(), "listed");
        let found = catalog(root, "process", &mut 0, &searched(root, "process")).unwrap();
        assert_eq!(found.len(), 1);
        // A preset with a name of its own stays, listed or not.
        let extra = json!({"name":"Extra","mark":"extra"});
        write(root, "system/Alpha/process/extra.json", &extra);
        assert_eq!(mark(root, "process", "Extra").unwrap(), "extra");
    }
}
