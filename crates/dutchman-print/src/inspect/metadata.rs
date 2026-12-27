use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Default, Debug, Serialize, PartialEq)]
pub struct Summary {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slicer: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slicer_version: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub materials: Vec<Material>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layer_height_mm: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_layer_height_mm: Option<f64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub objects: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slicer_seconds: Option<u64>,
}
#[derive(Debug, Serialize, PartialEq)]
pub struct Material {
    pub material: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub length_mm: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weight_g: Option<f64>,
}
fn numeric(text: &str) -> Option<f64> {
    text.parse::<f64>()
        .ok()
        .filter(|n| n.is_finite() && *n >= 0.0 && *n <= 1e12)
}
fn numbers(text: Option<&str>, factor: f64) -> Option<Vec<f64>> {
    let result: Option<Vec<_>> = text?
        .split([',', ';'])
        .take(65)
        .map(|s| numeric(s.trim()).map(|n| n * factor))
        .collect();
    result.filter(|v| v.len() <= 64)
}
pub(super) fn summary(settings: &BTreeMap<String, String>) -> Option<Summary> {
    let get = |keys: &[&str]| {
        keys.iter()
            .find_map(|key| settings.get(*key).map(String::as_str))
    };
    let mut summary = Summary::default();
    if let Some(generator) = get(&["slicer", "slicer_name", "generator"]) {
        let mut parts = generator.split_whitespace();
        summary.slicer = parts.next().map(str::to_owned);
        summary.slicer_version = parts
            .next()
            .filter(|s| s.chars().next().is_some_and(|c| c.is_ascii_digit()))
            .map(str::to_owned);
    }
    if let Some(version) = get(&["slicer_version"]) {
        summary.slicer_version = Some(version.into());
    }
    summary.layer_height_mm = get(&["layer_height", "Layer height"]).and_then(numeric);
    summary.first_layer_height_mm =
        get(&["first_layer_height", "initial_layer_print_height"]).and_then(numeric);
    let lengths = numbers(
        get(&["filament used [mm]", "total filament length [mm]"]),
        1.0,
    )
    .or_else(|| numbers(get(&["Filament used"])?.strip_suffix('m'), 1000.0));
    let weights = numbers(
        get(&["filament used [g]", "total filament weight [g]"]),
        1.0,
    );
    if let Some(names) = get(&["filament_type", "filament type", "material"]) {
        let names: Vec<_> = names.split([';', ',']).map(str::trim).take(65).collect();
        if names.len() <= 64 {
            for (i, name) in names.iter().enumerate() {
                // A total for several materials must never be assigned to the first material.
                let value = |v: &Option<Vec<f64>>| {
                    v.as_ref()
                        .filter(|v| v.len() == names.len())
                        .and_then(|v| v.get(i))
                        .copied()
                };
                summary.materials.push(Material {
                    material: (*name).into(),
                    length_mm: value(&lengths),
                    weight_g: value(&weights),
                });
            }
        }
    }
    if let Some(objects) = get(&["objects", "object"]) {
        summary.objects = objects
            .split(';')
            .take(64)
            .map(|s| s.trim().to_owned())
            .collect();
    }
    summary.objects.extend(
        settings
            .iter()
            .filter(|(k, _)| k.starts_with("object."))
            .take(64_usize.saturating_sub(summary.objects.len()))
            .map(|(_, v)| v.clone()),
    );
    if let Some(info) =
        get(&["objects_info"]).and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok())
    {
        if let Some(objects) = info.get("objects").and_then(serde_json::Value::as_array) {
            summary.objects.extend(
                objects
                    .iter()
                    .take(64_usize.saturating_sub(summary.objects.len()))
                    .filter_map(|o| {
                        o.get("name")
                            .and_then(serde_json::Value::as_str)
                            .map(str::to_owned)
                    }),
            );
        }
    }
    summary.slicer_seconds = get(&["TIME"]).and_then(|s| s.parse().ok()).or_else(|| {
        get(&[
            "total estimated time",
            "estimated printing time (normal mode)",
            "estimated printing time",
            "model printing time",
        ])
        .and_then(crate::slicer::output::time)
    });
    (summary != Summary::default()).then_some(summary)
}

/// Semicolons in a material list are values; only a following key starts another field.
pub(super) fn comments(mut text: &str) -> Vec<(&str, &str)> {
    let mut fields = Vec::new();
    while let Some((key, rest)) = text.split_once('=').or_else(|| text.split_once(':')) {
        let boundary = rest
            .match_indices(';')
            .find(|(at, _)| {
                rest.get(at + 1..)
                    .unwrap_or_default()
                    .split(';')
                    .next()
                    .is_some_and(|part| part.contains(['=', ':']))
            })
            .map(|(at, _)| at);
        match boundary {
            Some(at) => {
                let (value, after) = rest.split_at(at);
                fields.push((key.trim(), value.trim()));
                text = after.strip_prefix(';').unwrap_or(after);
            }
            None => {
                fields.push((key.trim(), rest.trim()));
                break;
            }
        }
    }
    fields
}
