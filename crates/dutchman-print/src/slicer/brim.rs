//! Conservative, bounded brim lookup for plate placement. No slicer is run.
//! An unreadable, missing, ambiguous, automatic, or expression-valued setting is unknown.
mod cura;
mod prusa;

use super::{profiles, Config};
use crate::{backend::Options, config::Printer};
use serde_json::Value;

pub(crate) fn read(config: &Config, printer: &Printer, options: &Options) -> Option<f64> {
    let [_, print, _] = super::profiles(printer, options);
    match config.kind.as_str() {
        "orcaslicer" => {
            let root = profiles::data_folder("slicer", config).ok()?;
            let mut total = 0;
            let searched = super::searched(&root, "process");
            let catalog = super::catalog(&root, "process", &mut total, &searched).ok()?;
            let resolved = super::resolve(&catalog, "process", print?, &searched, total).ok()?;
            let value: Value = match resolved.merged {
                Some(bytes) => serde_json::from_slice(&bytes).ok()?,
                None => super::read_preset(&resolved.path, &mut total).ok()?,
            };
            orca(&value)
        }
        "prusaslicer" => {
            let root = profiles::data_folder("slicer", config).ok()?;
            prusa::read(&root, print?)
        }
        "cura" => cura::read(config),
        _ => None,
    }
}

fn text(value: &Value) -> Option<&str> {
    match value {
        Value::String(text) => Some(text),
        Value::Array(values) if values.len() == 1 => values.first()?.as_str(),
        _ => None,
    }
}
fn number(value: &Value) -> Option<f64> {
    let width = value.as_f64().or_else(|| text(value)?.parse().ok())?;
    (width.is_finite() && (0.0..=1000.0).contains(&width)).then_some(width)
}
fn orca(value: &Value) -> Option<f64> {
    match text(value.get("brim_type")?)? {
        "no_brim" => Some(0.0),
        "outer_only" | "inner_only" | "outer_and_inner" => number(value.get("brim_width")?),
        // In particular auto_brim cannot be bounded by the saved brim_width.
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::path::Path;

    fn put(root: &Path, path: &str, value: &str) {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, value).unwrap();
    }
    fn config(root: &Path, kind: &str) -> Config {
        Config {
            kind: kind.into(),
            datadir: Some(root.into()),
            path: None,
            definition: None,
            settings: vec![],
            timeout_seconds: 1,
        }
    }
    #[test]
    fn orca_uses_resolved_presets_and_job_override() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        put(root, "system/Example/process/base.json", &json!({"name":"base","instantiation":"false","brim_type":"outer_only","brim_width":"8"}).to_string());
        put(
            root,
            "user/default/process/print.json",
            &json!({"name":"Print","inherits":"base"}).to_string(),
        );
        put(
            root,
            "user/default/process/other.json",
            &json!({"name":"Other","brim_type":"outer_only","brim_width":"12"}).to_string(),
        );
        let printer = Printer {
            print_profile: Some("Print".into()),
            ..Printer::default()
        };
        let config = config(root, "orcaslicer");
        assert_eq!(read(&config, &printer, &Options::default()), Some(8.));
        let options = Options {
            print_profile: Some("Other".into()),
            ..Options::default()
        };
        assert_eq!(read(&config, &printer, &options), Some(12.));
        for value in [
            json!({"name":"Other","brim_type":"auto_brim","brim_width":"8"}),
            json!({"name":"Other","brim_type":"outer_only"}),
            json!({"name":"Other","inherits":"missing","brim_width":"8"}),
            json!({"name":"Other","brim_type":"outer_only","brim_width":"NaN"}),
            json!({"name":"Other","brim_type":"outer_only","brim_width":"-1"}),
        ] {
            put(root, "user/default/process/other.json", &value.to_string());
            assert_eq!(read(&config, &printer, &options), None);
        }
        put(
            root,
            "user/default/process/other.json",
            &json!({"name":"Other","brim_type":"no_brim"}).to_string(),
        );
        assert_eq!(read(&config, &printer, &options), Some(0.));
    }
    #[test]
    fn prusa_reads_flat_user_and_inherited_vendor_values() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let config = config(root, "prusaslicer");
        let printer = Printer {
            print_profile: Some("Print".into()),
            ..Printer::default()
        };
        put(root, "print/Print.ini", "brim_width = 8\n");
        assert_eq!(read(&config, &printer, &Options::default()), Some(8.));
        put(
            root,
            "vendor/Example.ini",
            "[print:*base*]\nbrim_width = 10\n[print:Built in]\ninherits = *base*\n",
        );
        let options = Options {
            print_profile: Some("Built in".into()),
            ..Options::default()
        };
        assert_eq!(read(&config, &printer, &options), Some(10.));
        for text in [
            "inherits = Missing\n",
            "brim_width = auto\n",
            "brim_width = 8\nbrim_type = auto_brim\n",
            "brim_width=8\nbrim_width=1\n",
            "not an ini preset",
        ] {
            put(root, "print/Print.ini", text);
            assert_eq!(read(&config, &printer, &Options::default()), None);
        }
        put(root, "print/Print.ini", "inherits = Built in\n");
        assert_eq!(read(&config, &printer, &Options::default()), Some(10.));
        put(
            root,
            "vendor/Other.ini",
            "[print:Unrelated]\nbrim_width=1\n",
        );
        assert_eq!(read(&config, &printer, &Options::default()), Some(10.));
        put(root, "print/Parent.ini", "brim_width=6\n");
        put(root, "print/Print.ini", "inherits=Parent\n");
        assert_eq!(read(&config, &printer, &Options::default()), Some(6.));
        put(root, "print/Print.ini", "brim_type = no_brim\n");
        assert_eq!(read(&config, &printer, &Options::default()), Some(0.));
    }
    #[test]
    fn cura_literal_inheritance_and_overrides_but_not_expressions() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        put(
            root,
            "base.def.json",
            r#"{"settings":{"adhesion":{"children":{"adhesion_type":{"default_value":"brim"},"brim_line_count":{"default_value":20},"skirt_brim_line_width":{"default_value":0.4}}}}}"#,
        );
        put(root, "printer.json", r#"{"inherits":"base"}"#);
        let config = Config {
            kind: "cura".into(),
            datadir: None,
            definition: Some(root.join("printer.json")),
            settings: vec![root.join("quality.json")],
            path: None,
            timeout_seconds: 1,
        };
        let printer = Printer::default();
        put(root, "quality.json", "{}");
        assert_eq!(read(&config, &printer, &Options::default()), Some(8.));
        put(
            root,
            "quality.json",
            r#"{"overrides":{"brim_line_count":{"value":30}}}"#,
        );
        assert_eq!(read(&config, &printer, &Options::default()), Some(12.));
        put(
            root,
            "quality.json",
            r#"{"overrides":{"brim_line_count":{"value":"brim_width / skirt_brim_line_width"}}}"#,
        );
        assert_eq!(read(&config, &printer, &Options::default()), None);
        put(root, "quality.json", "damaged");
        assert_eq!(read(&config, &printer, &Options::default()), None);
    }
    #[test]
    fn unreadable_oversized_cyclic_and_missing_presets_are_unknown() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let config = config(root, "prusaslicer");
        let printer = Printer {
            print_profile: Some("Print".into()),
            ..Printer::default()
        };
        assert_eq!(read(&config, &printer, &Options::default()), None);
        put(root, "print/Print.ini", "inherits=Print\n");
        assert_eq!(read(&config, &printer, &Options::default()), None);
        std::fs::File::create(root.join("print/Print.ini"))
            .unwrap()
            .set_len(5 << 20)
            .unwrap();
        assert_eq!(read(&config, &printer, &Options::default()), None);
    }
}
