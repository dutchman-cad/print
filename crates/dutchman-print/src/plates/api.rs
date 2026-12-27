//! Fields added to the ordinary preparation upload, not to machine-action routes.
use super::Settings;
use crate::backend::{Backend, Error};
use std::collections::HashMap;
use std::path::PathBuf;

pub fn field(key: &str) -> bool {
    matches!(
        key,
        "per_plate" | "fill_plate" | "spacing" | "brim_width" | "margin"
    )
}
fn settings(fields: &mut HashMap<String, String>) -> Result<Option<Settings>, String> {
    let used = fields.keys().any(|k| field(k));
    if !used {
        return Ok(None);
    }
    let mut s = Settings::default();
    if let Some(value) = fields.remove("per_plate") {
        s.per_plate = value
            .parse()
            .map_err(|_| "Set per_plate to an integer from 1 to 200.")?;
    }
    if let Some(value) = fields.remove("fill_plate") {
        s.fill_plate = value
            .parse()
            .map_err(|_| "Set fill_plate to true or false.")?;
    }
    for (key, target) in [
        ("spacing", &mut s.spacing),
        ("brim_width", &mut s.brim_width),
        ("margin", &mut s.margin),
    ] {
        if let Some(value) = fields.remove(key) {
            *target = value
                .parse()
                .map_err(|_| "Set spacing, brim_width, and margin to millimeters.")?;
        }
    }
    s.validate()?;
    Ok(Some(s))
}
pub async fn prepare<G: Send + 'static>(
    backend: &dyn Backend,
    printer: &str,
    fields: &mut HashMap<String, String>,
    sources: &[(PathBuf, String)],
    output: PathBuf,
    guard: G,
) -> Result<bool, Error> {
    let typed = fields
        .get("brim_width")
        .map(|v| v.parse::<f64>())
        .transpose()
        .map_err(|_| {
            Error::Refused("Set spacing, brim_width, and margin to millimeters.".into())
        })?;
    let settings = settings(fields).map_err(Error::Refused)?;
    if settings.is_none() && sources.len() <= 1 {
        return Ok(false);
    }
    let bed = backend.plate_bed(printer)?;
    let options = crate::backend::Options {
        printer_profile: fields.get("printer_profile").cloned(),
        print_profile: fields.get("print_profile").cloned(),
        filament_profile: fields.get("filament_profile").cloned(),
        ..crate::backend::Options::default()
    };
    let settings = super::brim::resolve(
        settings.unwrap_or_default(),
        typed,
        sources.len(),
        backend.plate_slicer(printer),
        options,
    )
    .await
    .map_err(Error::Refused)?;
    let files: Vec<_> = sources.iter().map(|(path, _)| path.clone()).collect();
    let names: Vec<_> = sources.iter().map(|(_, name)| name.clone()).collect();
    tokio::task::spawn_blocking(move || {
        let _guard = guard;
        let (mut models, layout) = super::compose(&files, &bed, &settings)?;
        for (model, name) in models.iter_mut().zip(names) {
            model.name = name;
        }
        super::write(&output, &models, &layout)
    })
    .await
    .map_err(|_| Error::Failed("Cannot prepare the plate. Use simpler models.".into()))?
    .map_err(Error::Refused)?;
    Ok(true)
}

pub(crate) fn queue_count(copies: Option<usize>, parts: Option<usize>) -> Result<usize, String> {
    let Some(parts) = parts else {
        return Ok(copies.unwrap_or(1));
    };
    if !(1..=super::MAX_PARTS).contains(&parts) {
        return Err("The plate part count is damaged. Prepare the original models again.".into());
    }
    let wanted = copies.unwrap_or(parts);
    if wanted == 0 || !wanted.is_multiple_of(parts) {
        return Err("Choose a copies count that is a whole multiple of the parts on this plate. Prepare a smaller plate for a remainder.".into());
    }
    Ok(wanted / parts)
}

pub(crate) fn queue_label(name: &str, number: usize, count: usize, parts: Option<usize>) -> String {
    match parts {
        Some(parts) => format!(
            "{name}, parts {}–{} of {}",
            (number - 1) * parts + 1,
            number * parts,
            count * parts
        ),
        None => format!("{name}, {number} of {count}"),
    }
}
