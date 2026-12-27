use super::{budget, Model, MAX_PARTS};
use serde::{Deserialize, Serialize};
use std::time::Instant;

#[derive(Clone, Debug)]
pub struct Bed {
    pub rectangle: [f64; 4],
    pub height: f64,
    pub keep_out: Vec<[f64; 4]>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct Settings {
    /// Repetitions of each input file, not a count of print jobs.
    pub per_plate: usize,
    pub fill_plate: bool,
    pub spacing: f64,
    pub brim_width: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub brim_width_source: Option<super::BrimSource>,
    pub margin: f64,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            per_plate: 1,
            fill_plate: false,
            spacing: 2.0,
            brim_width: 0.0,
            brim_width_source: None,
            margin: 5.0,
        }
    }
}
impl Settings {
    pub fn validate(&self) -> Result<(), String> {
        if !(1..=MAX_PARTS).contains(&self.per_plate) || (self.fill_plate && self.per_plate != 1) {
            return Err("Choose --per-plate from 1 to 200, or --fill-plate alone.".into());
        }
        if [self.spacing, self.brim_width, self.margin]
            .iter()
            .any(|v| !v.is_finite() || *v < 0.0 || *v > 1000.0)
        {
            return Err(
                "Set spacing, brim width, and margin to finite millimeters from 0 to 1000.".into(),
            );
        }
        Ok(())
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Placement {
    pub model: usize,
    pub quarter_turns: u8,
    /// Translation after rotation of the source, in millimeters.
    pub translation: [f64; 3],
    /// Bounding rectangle of the model, including its brim.
    pub rectangle: [f64; 4],
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Layout {
    pub bed: [f64; 4],
    pub keep_out: Vec<[f64; 4]>,
    pub placements: Vec<Placement>,
    pub parts: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brim_width: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brim_width_source: Option<super::BrimSource>,
}

pub(crate) fn overlaps(a: [f64; 4], b: [f64; 4], gap: f64) -> bool {
    let [al, af, ar, ab] = a;
    let [bl, bf, br, bb] = b;
    al < br + gap && bl < ar + gap && af < bb + gap && bf < ab + gap
}

/// Row order first; a second bottom-left pass tries all four quarter turns when rows fail.
/// Bounding rectangles make the result conservative even for concave models and thin points.
/// The fixed operation cap is the same on every machine; the wall deadline is a final guard.
pub fn pack(models: &[Model], bed: &Bed, settings: &Settings) -> Result<Layout, String> {
    settings.validate()?;
    super::validate_keep_out(&bed.keep_out)?;
    let [left, front, right, back] = bed.rectangle;
    if models.is_empty()
        || models.len() > super::MAX_FILES
        || !bed.height.is_finite()
        || bed.height <= 0.0
        || bed
            .rectangle
            .iter()
            .any(|v| !v.is_finite() || v.abs() > 20_000.0)
        || right <= left
        || back <= front
    {
        return Err("Set a finite rectangular build_volume before placing parts.".into());
    }
    let start = Instant::now();
    let max = if settings.fill_plate {
        MAX_PARTS / models.len()
    } else {
        settings.per_plate
    };
    if max == 0 || max.saturating_mul(models.len()) > MAX_PARTS {
        return Err("One plate supports at most 200 parts. Ask for fewer repetitions.".into());
    }
    let mut wanted = Vec::new();
    let mut best = None;
    for _ in 0..max {
        wanted.extend(0..models.len());
        let mut result = None;
        for rotate in [false, true] {
            if let Some(placed) = attempt(models, bed, settings, &wanted, rotate, start)? {
                result = Some(Layout {
                    bed: bed.rectangle,
                    keep_out: bed.keep_out.clone(),
                    brim_width: settings.brim_width_source.map(|_| settings.brim_width),
                    brim_width_source: settings.brim_width_source,
                    parts: placed.len(),
                    placements: placed,
                });
                break;
            }
        }
        match result {
            Some(layout) => best = Some(layout),
            None if settings.fill_plate && best.is_some() => break,
            None => return Err(super::brim::fit_error(settings)),
        }
        // A fixed-count request is packed only once.
        if !settings.fill_plate {
            break;
        }
    }
    // The loop above builds complete groups. Fixed requests need all repetitions at once.
    if !settings.fill_plate && settings.per_plate > 1 {
        wanted = (0..settings.per_plate)
            .flat_map(|_| 0..models.len())
            .collect();
        for rotate in [false, true] {
            if let Some(placed) = attempt(models, bed, settings, &wanted, rotate, start)? {
                return Ok(Layout {
                    bed: bed.rectangle,
                    keep_out: bed.keep_out.clone(),
                    brim_width: settings.brim_width_source.map(|_| settings.brim_width),
                    brim_width_source: settings.brim_width_source,
                    parts: placed.len(),
                    placements: placed,
                });
            }
        }
        return Err(super::brim::fit_error(settings));
    }
    best.ok_or_else(|| "No parts fit on this plate. Use a larger bed or smaller models.".into())
}

fn attempt(
    models: &[Model],
    bed: &Bed,
    s: &Settings,
    wanted: &[usize],
    rotate: bool,
    start: Instant,
) -> Result<Option<Vec<Placement>>, String> {
    let [left, front, right, back] = bed.rectangle;
    let (left, front, right, back) = (
        left + s.margin,
        front + s.margin,
        right - s.margin,
        back - s.margin,
    );
    let mut placed: Vec<Placement> = Vec::new();
    let mut operations = 0usize;
    for &index in wanted {
        budget(start)?;
        let m = models.get(index).ok_or(super::BAD_MODEL)?;
        let [lx, ly, lz] = m.bounds.low;
        let [hx, hy, hz] = m.bounds.high;
        if ![lx, ly, lz, hx, hy, hz].iter().all(|v| v.is_finite())
            || hx <= lx
            || hy <= ly
            || hz < lz
            || hz - lz > bed.height
        {
            return Ok(None);
        }
        let mut xs = vec![left];
        let mut ys = vec![front];
        for [_, _, x, y] in placed
            .iter()
            .map(|p| p.rectangle)
            .chain(bed.keep_out.iter().copied())
        {
            xs.push(x + s.spacing);
            ys.push(y + s.spacing);
        }
        xs.sort_by(f64::total_cmp);
        xs.dedup();
        ys.sort_by(f64::total_cmp);
        ys.dedup();
        let mut found = None;
        'positions: for y in ys {
            for &x in &xs {
                for turn in 0..if rotate { 4 } else { 1 } {
                    operations = operations.saturating_add(1);
                    if operations > 2_000_000 {
                        return Err("Plate packing reached its search limit. Use fewer parts or simpler keep-out areas.".into());
                    }
                    if operations.is_multiple_of(256) {
                        budget(start)?;
                    }
                    let (a, b, c, d) = match turn {
                        0 => (lx, ly, hx, hy),
                        1 => (-hy, lx, -ly, hx),
                        2 => (-hx, -hy, -lx, -ly),
                        _ => (ly, -hx, hy, -lx),
                    };
                    let rect = [
                        x,
                        y,
                        x + c - a + 2.0 * s.brim_width,
                        y + d - b + 2.0 * s.brim_width,
                    ];
                    let [_, _, xr, yb] = rect;
                    if x < left || y < front || xr > right || yb > back {
                        continue;
                    }
                    if bed.keep_out.iter().any(|r| overlaps(rect, *r, s.spacing))
                        || placed
                            .iter()
                            .any(|p| overlaps(rect, p.rectangle, s.spacing))
                    {
                        continue;
                    }
                    found = Some(Placement {
                        model: index,
                        quarter_turns: turn,
                        translation: [x + s.brim_width - a, y + s.brim_width - b, -lz],
                        rectangle: rect,
                    });
                    break 'positions;
                }
            }
        }
        match found {
            Some(p) => placed.push(p),
            None => return Ok(None),
        }
    }
    Ok(Some(placed))
}
