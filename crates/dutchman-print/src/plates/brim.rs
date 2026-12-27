//! Resolve once, before packing. No machine actions or machine-control locks.
use super::Settings;
use crate::{backend::Options, config::Printer, slicer};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BrimSource {
    Typed,
    Preset,
}
impl BrimSource {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Typed => "typed",
            Self::Preset => "preset",
        }
    }
}

pub(super) async fn resolve(
    mut settings: Settings,
    typed: Option<f64>,
    files: usize,
    setup: Option<(slicer::Config, Printer)>,
    options: Options,
) -> Result<Settings, String> {
    settings.validate()?;
    if files <= 1 && settings.per_plate == 1 && !settings.fill_plate {
        return Ok(settings);
    }
    let work = tokio::task::spawn_blocking(move || {
        let (config, printer) = setup?;
        slicer::brim::read(&config, &printer, &options)
    });
    let known = tokio::time::timeout(std::time::Duration::from_secs(5), work)
        .await
        .ok()
        .and_then(Result::ok)
        .flatten();
    apply(&mut settings, typed, known)?;
    Ok(settings)
}

fn apply(settings: &mut Settings, typed: Option<f64>, known: Option<f64>) -> Result<(), String> {
    if let Some(width) = typed {
        if !width.is_finite() || !(0.0..=1000.0).contains(&width) {
            return Err(
                "Set spacing, brim width, and margin to finite millimeters from 0 to 1000.".into(),
            );
        }
        if let Some(brim) = known.filter(|brim| width < *brim) {
            return Err(format!("The typed brim_width of {width} mm is smaller than the preset brim of {brim} mm. Set brim_width to at least {brim} mm, or choose a preset with a smaller brim."));
        }
        settings.brim_width = width;
        settings.brim_width_source = Some(BrimSource::Typed);
    } else if let Some(width) = known {
        settings.brim_width = width;
        settings.brim_width_source = Some(BrimSource::Preset);
    } else {
        return Err("The preset brim width is not known. Set brim_width (--brim-width) in millimeters after checking the slicer; use 0 only if you choose to reserve no brim space.".into());
    }
    settings.validate()
}

pub(super) fn fit_error(settings: &Settings) -> String {
    match settings.brim_width_source {
        Some(source) => format!("The requested parts do not fit on this plate with the {} brim reservation of {} mm, margin, spacing, and keep-out areas. Use fewer parts, a larger bed, or a preset with a smaller brim.", source.name(), settings.brim_width),
        None => "The requested parts do not fit on this plate with its margin, spacing, brim, and keep-out areas. Use fewer parts or a larger bed.".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn known_unknown_and_explicit_zero() {
        let mut s = Settings::default();
        apply(&mut s, None, Some(8.)).unwrap();
        assert_eq!(s.brim_width, 8.);
        assert_eq!(s.brim_width_source, Some(BrimSource::Preset));
        let error = apply(&mut s, Some(2.), Some(8.)).unwrap_err();
        assert!(error.contains("2 mm") && error.contains("8 mm") && error.contains("at least"));
        assert!(apply(&mut s, Some(0.), Some(8.)).is_err());
        for width in [8., 12.] {
            apply(&mut s, Some(width), Some(8.)).unwrap();
            assert_eq!(s.brim_width, width);
            assert_eq!(s.brim_width_source, Some(BrimSource::Typed));
        }
        assert!(apply(&mut s, None, None).unwrap_err().contains("not known"));
        apply(&mut s, Some(0.), None).unwrap();
        assert_eq!(s.brim_width, 0.);
        for width in [-1., 1001., f64::NAN, f64::INFINITY] {
            assert!(apply(&mut s, Some(width), None).is_err());
        }
    }
}
