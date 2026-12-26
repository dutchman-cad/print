//! When another printer counts as identical to the one a sliced file was added for. Everything
//! that changes what the same G-code does must be known for both and equal. Nothing is guessed,
//! and no missing value is filled in.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;
use serde_json::Value;

use crate::config::Printer;

/// What is known about one printer.
#[derive(Clone, Debug, Default, Serialize)]
pub(crate) struct Facts {
    pub(crate) id: String,
    pub(crate) kind: Option<String>,
    pub(crate) model: String,
    /// The nozzle of every tool.
    pub(crate) nozzles: Option<Vec<f64>>,
    pub(crate) nozzle_type: Option<String>,
    /// `build_volume` and its origin, as set in the configuration.
    pub(crate) set_bed: Option<String>,
    /// The size the printer reports itself.
    pub(crate) reported_bed: Option<Value>,
    /// The loaded materials are compared with the file from what the printer reports.
    pub(crate) reports_materials: bool,
    pub(crate) filament: Option<String>,
    /// Firmware versions and settings the printer reports, by the name a person knows them by.
    pub(crate) firmware: BTreeMap<String, Value>,
    /// The printer does not report all of its firmware settings, so a person's `setup` stands for it.
    pub(crate) needs_setup: bool,
    pub(crate) setup: Option<String>,
    pub(crate) plate_type: Option<String>,
}

impl Facts {
    /// What the configuration says. The rest is read from the printer.
    pub(crate) fn configured(printer: &Printer) -> Result<Self, String> {
        Ok(Self {
            id: printer.id.clone(),
            kind: printer.kind.clone(),
            model: printer.model.clone(),
            set_bed: crate::build_volume::Volume::of(printer)?.map(|volume| volume.describe()),
            filament: printer.filament_profile.clone(),
            setup: printer.setup.clone(),
            plate_type: printer.plate_type.clone(),
            nozzle_type: printer.nozzle_type.clone(),
            ..Self::default()
        })
    }
}

/// Without case and spaces, as printer model names are compared.
fn key(name: &str) -> String {
    name.chars()
        .filter(|c| !c.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect()
}

fn unknown(source: &Facts, target: &Facts, what: &str, id: &str, fix: &str) -> String {
    format!(
        "Print cannot tell whether printers {} and {} are identical: the {what} of printer {id} is not known. {fix} Or queue the file for printer {}.",
        source.id, target.id, source.id
    )
}

fn differs(source: &Facts, target: &Facts, what: &str, fix: &str) -> String {
    format!(
        "Printers {} and {} are not identical: their {what} differs. {fix} Or queue the file for printer {}.",
        source.id, target.id, source.id
    )
}

/// Both values are known and the same.
fn same<T>(
    source: &Facts,
    target: &Facts,
    values: (Option<T>, Option<T>),
    equal: impl FnOnce(&T, &T) -> bool,
    what: &str,
    fix: &str,
) -> Result<(), String> {
    match values {
        (None, _) => Err(unknown(source, target, what, &source.id, fix)),
        (_, None) => Err(unknown(source, target, what, &target.id, fix)),
        (Some(a), Some(b)) if equal(&a, &b) => Ok(()),
        _ => Err(differs(source, target, what, fix)),
    }
}

/// Refuses unless the target is identical to the printer the file was added for. `plates` are
/// the plate types that the file names.
pub(crate) fn compare(source: &Facts, target: &Facts, plates: &[String]) -> Result<(), String> {
    if source.kind != target.kind {
        return Err(differs(source, target, "kind", "Use printers of one kind."));
    }
    let model = |facts: &Facts| Some(key(&facts.model)).filter(|name| !name.is_empty());
    same(
        source,
        target,
        (model(source), model(target)),
        |a, b| a == b,
        "model",
        "Set the same model for both in the configuration file.",
    )?;
    same(
        source,
        target,
        (source.nozzles.as_ref(), target.nozzles.as_ref()),
        |a, b| a.len() == b.len() && a.iter().zip(*b).all(|(a, b)| (a - b).abs() < 0.0001),
        "nozzle diameter",
        "Fit matching nozzles, and set nozzle_diameter where a printer does not report it.",
    )?;
    same(
        source,
        target,
        (source.nozzle_type.as_ref(), target.nozzle_type.as_ref()),
        |a, b| key(a) == key(b),
        "nozzle type",
        "Fit the same kind of nozzle on both, and set nozzle_type where a printer does not report it, such as nozzle_type = \"brass\".",
    )?;
    bed(source, target)?;
    if !target.reports_materials {
        same(
            source,
            target,
            (source.filament.as_ref(), target.filament.as_ref()),
            |a, b| a == b,
            "filament",
            "Set the same filament_profile for both in the configuration file.",
        )?;
    }
    firmware(source, target)?;
    // Also when the file names no plate type: what sticks to one may not stick to another.
    same(
        source,
        target,
        (source.plate_type.as_ref(), target.plate_type.as_ref()),
        |a, b| key(a) == key(b),
        "plate type",
        "Put the same kind of build plate on both, and set plate_type for both, such as plate_type = \"Textured PEI Plate\".",
    )?;
    plate(target, plates)
}

fn bed(source: &Facts, target: &Facts) -> Result<(), String> {
    let fix =
        "Set the same build_volume and build_volume_origin for both in the configuration file.";
    let reported = source.reported_bed.is_some() && target.reported_bed.is_some();
    let set = source.set_bed.is_some() || target.set_bed.is_some();
    // Without sizes from both printers, only the configuration can say.
    if set || !reported {
        let values = (source.set_bed.as_ref(), target.set_bed.as_ref());
        same(source, target, values, |a, b| a == b, "build volume", fix)?;
    }
    if reported && source.reported_bed != target.reported_bed {
        return Err(differs(
            source,
            target,
            "reported build volume",
            "Set both printers up with the same axis limits.",
        ));
    }
    Ok(())
}

fn firmware(source: &Facts, target: &Facts) -> Result<(), String> {
    let names: BTreeSet<&String> = source
        .firmware
        .keys()
        .chain(target.firmware.keys())
        .collect();
    if let Some(name) = names
        .into_iter()
        .find(|name| source.firmware.get(*name) != target.firmware.get(*name))
    {
        return Err(differs(
            source,
            target,
            name,
            "Update or set up both printers alike.",
        ));
    }
    if target.needs_setup || source.setup.is_some() || target.setup.is_some() {
        same(
            source,
            target,
            (source.setup.as_ref(), target.setup.as_ref()),
            |a, b| a == b,
            "firmware setup",
            "Only if both have the same firmware with the same settings, set the same setup = \"NAME\" for both in the configuration file.",
        )?;
    }
    Ok(())
}

fn plate(target: &Facts, plates: &[String]) -> Result<(), String> {
    let Some(first) = plates.first() else {
        return Ok(());
    };
    if plates.iter().any(|other| key(other) != key(first)) {
        return Err(format!(
            "The file names more than one plate type, so Print cannot tell which plate printer {} needs. Slice the file for one plate type.",
            target.id
        ));
    }
    match &target.plate_type {
        Some(fitted) if key(fitted) == key(first) => Ok(()),
        _ => Err(format!(
            "The file is sliced for the plate type {first:?}, and the configuration does not say that printer {} has it. Put that plate on the printer and set plate_type = {first:?} for it in the configuration file.",
            target.id
        )),
    }
}

/// The printer the file was added for cannot be read, so there is nothing to compare with.
pub(crate) fn unread(source: &str, target: &str) -> String {
    format!(
        "Print cannot read the setup of printer {source}, which the file was added for, so it cannot compare printer {target} with it. Check that printer {source} is on and reachable, or queue the file for it."
    )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use serde_json::json;

    fn printer(id: &str) -> Facts {
        Facts {
            id: id.into(),
            kind: Some("moonraker".into()),
            model: "Example MK9".into(),
            nozzles: Some(vec![0.4]),
            nozzle_type: Some("brass".into()),
            plate_type: Some("Textured PEI Plate".into()),
            set_bed: Some("250 x 210 x 220 mm".into()),
            filament: Some("PLA".into()),
            firmware: BTreeMap::from([("firmware version".into(), json!("1"))]),
            ..Facts::default()
        }
    }

    type Change = fn(&mut Facts);

    /// Each change is made to the source and then to the target.
    fn refuses(changes: &[(Change, &str)], plates: &[String]) {
        for (change, expected) in changes {
            for side in 0..2 {
                let (mut a, mut b) = (printer("a"), printer("b"));
                change(if side == 0 { &mut a } else { &mut b });
                let error = compare(&a, &b, plates).unwrap_err();
                assert!(error.contains(expected), "{side} {expected}: {error}");
            }
        }
    }

    #[test]
    fn identical_printers_pass_without_regard_to_the_case_of_the_model() {
        let mut other = printer("b");
        other.model = "example mk9".into();
        assert_eq!(compare(&printer("a"), &other, &[]), Ok(()));
    }

    #[test]
    fn each_property_that_differs_refuses() {
        refuses(
            &[
                (|f| f.kind = None, "their kind differs"),
                (|f| f.model.push('S'), "their model differs"),
                (
                    |f| f.nozzles = Some(vec![0.6]),
                    "their nozzle diameter differs",
                ),
                (
                    |f| f.nozzles = Some(vec![0.4, 0.4]),
                    "their nozzle diameter differs",
                ),
                (
                    |f| f.nozzle_type = Some("hardened".into()),
                    "their nozzle type differs",
                ),
                (
                    |f| f.plate_type = Some("Cool Plate".into()),
                    "their plate type differs",
                ),
                (
                    |f| f.set_bed = Some("1 x 1 x 1 mm".into()),
                    "their build volume differs",
                ),
                (
                    |f| f.filament = Some("PETG".into()),
                    "their filament differs",
                ),
                (
                    |f| {
                        f.firmware.insert("firmware version".into(), json!("2"));
                    },
                    "their firmware version differs",
                ),
                (
                    |f| {
                        f.firmware
                            .insert("Klipper [gcode_macro a]".into(), json!("G28"));
                    },
                    "their Klipper [gcode_macro a] differs",
                ),
            ],
            &[],
        );
    }

    #[test]
    fn each_property_that_is_unknown_refuses() {
        refuses(
            &[
                (|f| f.model.clear(), "the model of printer"),
                (|f| f.nozzles = None, "the nozzle diameter of printer"),
                (|f| f.nozzle_type = None, "the nozzle type of printer"),
                (|f| f.plate_type = None, "the plate type of printer"),
                (|f| f.set_bed = None, "the build volume of printer"),
                (|f| f.filament = None, "the filament of printer"),
                (
                    |f| {
                        f.firmware.clear();
                    },
                    "their firmware version differs",
                ),
                (
                    |f| f.setup = Some("shelf".into()),
                    "the firmware setup of printer",
                ),
            ],
            &[],
        );
    }

    #[test]
    fn what_neither_printer_says_refuses_too() {
        for (change, expected) in [
            (
                (|f| f.nozzle_type = None) as Change,
                "the nozzle type of printer a",
            ),
            (|f| f.plate_type = None, "the plate type of printer a"),
        ] {
            let (mut a, mut b) = (printer("a"), printer("b"));
            change(&mut a);
            change(&mut b);
            let error = compare(&a, &b, &[]).unwrap_err();
            assert!(error.contains(expected), "{error}");
        }
    }

    #[test]
    fn a_printer_that_reports_no_version_needs_the_same_setup_name() {
        let (mut a, mut b) = (printer("a"), printer("b"));
        (a.needs_setup, b.needs_setup) = (true, true);
        let error = compare(&a, &b, &[]).unwrap_err();
        assert!(error.contains("the firmware setup of printer a"), "{error}");
        a.setup = Some("shelf".into());
        assert!(compare(&a, &b, &[]).is_err());
        b.setup = Some("other".into());
        let error = compare(&a, &b, &[]).unwrap_err();
        assert!(error.contains("their firmware setup differs"), "{error}");
        b.setup = a.setup.clone();
        assert_eq!(compare(&a, &b, &[]), Ok(()));
    }

    #[test]
    fn sizes_that_both_printers_report_stand_for_a_set_build_volume() {
        let (mut a, mut b) = (printer("a"), printer("b"));
        (a.set_bed, b.set_bed) = (None, None);
        a.reported_bed = Some(json!([250, 210]));
        assert!(compare(&a, &b, &[]).is_err());
        b.reported_bed = a.reported_bed.clone();
        assert_eq!(compare(&a, &b, &[]), Ok(()));
        b.reported_bed = Some(json!([300, 300]));
        let error = compare(&a, &b, &[]).unwrap_err();
        assert!(
            error.contains("their reported build volume differs"),
            "{error}"
        );
        // One configured volume says nothing about the other.
        b.reported_bed = a.reported_bed.clone();
        a.set_bed = Some("250 x 210 x 220 mm".into());
        assert!(compare(&a, &b, &[]).is_err());
    }

    #[test]
    fn a_plate_type_in_the_file_must_be_the_one_set_for_the_target() {
        let plates = ["Textured PEI Plate".to_owned()];
        let (mut a, mut b) = (printer("a"), printer("b"));
        a.plate_type = Some("Cool Plate".into());
        b.plate_type = a.plate_type.clone();
        let error = compare(&a, &b, &plates).unwrap_err();
        assert!(error.contains("sliced for the plate type"), "{error}");
        a.plate_type = Some(plates[0].clone());
        b.plate_type = Some("textured pei plate".into());
        assert_eq!(compare(&a, &b, &plates), Ok(()));
        let two = [plates[0].clone(), "Cool Plate".into()];
        assert!(compare(&a, &b, &two).is_err());
    }
}
