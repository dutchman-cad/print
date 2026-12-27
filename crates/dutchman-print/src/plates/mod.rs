//! Bounded model reading and deterministic, conservative plate placement. No machine actions.
pub mod api;
mod brim;
pub mod cli;
pub use brim::BrimSource;
mod model;
mod packing;
mod writer;

pub use model::{read, Bounds, Model, Point};
pub use packing::{pack, Bed, Layout, Placement, Settings};
pub(crate) use writer::part_count;
pub use writer::{preview, write};

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const MAX_PARTS: usize = 200;
pub const MAX_FILES: usize = 32;
pub(crate) const MAX_POINTS: usize = 600_000;
pub(crate) const MAX_BYTES: u64 = 64 << 20;
pub(crate) const BAD_MODEL: &str =
    "Cannot read this model for plate placement. Repair it and export a plain STL or core 3MF.";
pub(crate) const PROJECT: &str = "Plate placement of a project 3MF with slicer settings is not supported yet. Export a plain model 3MF or STL first.";
pub(crate) const SLICED: &str = "Already sliced files cannot be multiplied or combined on a plate. Export the original models first.";

pub(crate) fn budget(start: Instant) -> Result<(), String> {
    if start.elapsed() > Duration::from_secs(5) {
        return Err(
            "Plate processing reached its five-second limit. Use fewer or simpler models.".into(),
        );
    }
    Ok(())
}

pub fn validate_keep_out(rectangles: &[[f64; 4]]) -> Result<(), String> {
    if rectangles.len() > 64
        || rectangles.iter().any(|r| {
            let [x0, y0, x1, y1] = *r;
            r.iter().any(|v| !v.is_finite() || v.abs() > 20_000.0) || x0 >= x1 || y0 >= y1
        })
    {
        return Err("Set keep_out to at most 64 rectangles [x0, y0, x1, y1] in mm, with increasing finite coordinates.".into());
    }
    Ok(())
}

impl Bed {
    pub fn of(printer: &crate::config::Printer) -> Result<Self, String> {
        let volume = crate::build_volume::Volume::of(printer)?.ok_or(
            "The bed size is unknown. Set build_volume = [width, depth, height] in mm for this printer before placing parts."
        )?;
        let ([x0, y0, _], [x1, y1, height]) = volume.bounds();
        validate_keep_out(&printer.keep_out)?;
        Ok(Self {
            rectangle: [x0, y0, x1, y1],
            height,
            keep_out: printer.keep_out.clone(),
        })
    }
}

/// Reads each source once and makes one plate. Each repetition repeats the whole input group.
/// In fill mode complete groups are added until the next group cannot fit (at most 200 parts).
pub fn compose(
    files: &[PathBuf],
    bed: &Bed,
    settings: &Settings,
) -> Result<(Vec<Model>, Layout), String> {
    if files.is_empty() || files.len() > MAX_FILES {
        return Err("Choose 1 to 32 model files for one plate.".into());
    }
    let start = Instant::now();
    let mut models = Vec::new();
    let mut bytes = 0u64;
    for file in files {
        bytes = bytes.saturating_add(std::fs::metadata(file).map_err(|_| BAD_MODEL)?.len());
        if bytes > MAX_BYTES {
            return Err("Plate source files over 64 MiB together are not supported yet. Use smaller models.".into());
        }
        models.push(model::read_at(file, start)?);
        let retained: usize = models
            .iter()
            .flat_map(|m| &m.resources)
            .map(|tag| {
                128 + tag.name.len()
                    + tag
                        .attrs
                        .iter()
                        .map(|(k, v)| 64 + k.len() + v.len())
                        .sum::<usize>()
            })
            .sum();
        if retained > MAX_BYTES as usize {
            return Err(
                "The combined plate needs too much mesh memory. Use simpler models.".into(),
            );
        }
        if models.iter().map(|m| m.resources.len()).sum::<usize>() > 1_500_000 {
            return Err(
                "The combined plate has too many mesh elements. Use simpler models.".into(),
            );
        }
        budget(start)?;
    }
    let layout = pack(&models, bed, settings)?;
    Ok((models, layout))
}

/// Offloads model reads, packing, and writes without holding printer, queue, or action locks.
pub async fn compose_file(
    files: Vec<PathBuf>,
    bed: Bed,
    settings: Settings,
    output: PathBuf,
) -> Result<Layout, String> {
    tokio::task::spawn_blocking(move || {
        let (models, layout) = compose(&files, &bed, &settings)?;
        write(&output, &models, &layout)?;
        Ok(layout)
    })
    .await
    .map_err(|_| "Cannot prepare the plate. Use fewer or simpler models.".to_string())?
}

/// Reads the count embedded in a generated plate. Damaged input never affects machine controls.
pub(crate) async fn annotate(path: &Path, estimate: &mut crate::backend::Estimate) {
    let path = path.to_owned();
    if let Ok(Some(marker)) = tokio::task::spawn_blocking(move || writer::marker(&path)).await {
        let parts = marker.parts;
        estimate.parts = Some(parts);
        estimate.brim_width = marker.brim_width;
        estimate.brim_width_source = marker.brim_width_source;
        let note = estimate.note.get_or_insert_with(String::new);
        if !note.is_empty() {
            note.push(' ');
        }
        note.push_str(&format!(
            "This plate contains {parts} parts. The estimate is for the whole plate."
        ));
        if let (Some(width), Some(source)) = (marker.brim_width, marker.brim_width_source) {
            note.push_str(&format!(
                " Brim reservation: {width} mm ({}).",
                source.name()
            ));
        }
    }
}

#[cfg(test)]
mod tests;
