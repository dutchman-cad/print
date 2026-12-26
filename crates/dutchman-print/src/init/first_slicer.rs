//! The first slicer of a config that has none: `init --add` writes the `[slicer]` table that
//! plain `init` writes, unless another printer in the file would start using it.

use super::{append, slicer_title};
use crate::config::{Config, Printer};

/// The table's header, as plain `init` writes it.
pub(super) const HEADER: &str = "[slicer]";

/// Whether the file has no slicer table of either form.
pub(super) fn missing(config: &Config) -> bool {
    config.slicer.is_none() && config.slicers.is_empty()
}

/// Refuses a `[slicer]` table of this kind when `text`, whose config is `before`, cannot take
/// one or another printer would change slicer.
pub(super) fn check(text: &str, before: &Config, slicer: &str) -> Result<(), String> {
    let title = slicer_title(slicer);
    let probe = append(text, &format!("{HEADER}\nkind = \"{slicer}\"\n"));
    let Ok(after) = toml::from_str::<Config>(&probe) else {
        return Err(format!(
            "This printer needs {title}, but a {HEADER} table cannot be added to this file. Add one with kind = \"{slicer}\" yourself, then run init --add again. Nothing was written."
        ));
    };
    let changed = changed(before, &after);
    if changed.is_empty() {
        return Ok(());
    }
    Err(crate::config::private_diagnostic(
        text,
        format!(
            "This printer needs {title}, but with a {HEADER} table these printers would start using it too: {}. If they should, add {HEADER} with kind = \"{slicer}\" yourself, then run init --add again. Otherwise create a separate file with init --output FILE. Nothing was written.",
            changed.join(", ")
        ),
    ))
}

/// The ids of the printers whose slicer differs between the two configs.
fn changed<'a>(before: &'a Config, after: &Config) -> Vec<&'a str> {
    before
        .printers
        .iter()
        .filter(|printer| kind_used(before, printer) != kind_used(after, printer))
        .map(|printer| printer.id.as_str())
        .collect()
}

/// The slicer kind the loader picks for this printer; none when Print never slices for it.
fn kind_used<'a>(config: &'a Config, printer: &Printer) -> Option<&'a str> {
    let slices = config.backend.kind == "printers" || config.backend.slice;
    if !slices || crate::config::sliceless(printer) {
        return None;
    }
    let chosen = config.slicer_for(printer).ok()?;
    Some(chosen.kind.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    const REAL: &str = "[backend]\nkind = \"printers\"\n";

    fn printer(id: &str, rest: &str) -> String {
        format!("[[printers]]\nid = \"{id}\"\nname = \"{id}\"\nmodel = \"m\"\n{rest}")
    }

    /// Parsed without validation: the loader refuses a slicing printer without a slicer, so
    /// this check must not depend on that.
    fn checked(text: &str, slicer: &str) -> Result<(), String> {
        let before: Config = toml::from_str(text).unwrap();
        assert!(missing(&before));
        check(text, &before, slicer)
    }

    #[test]
    fn a_printer_that_would_start_using_the_table_is_named() {
        let text = format!(
            "{REAL}{}{}{}{}",
            printer("klipper", "kind = \"moonraker\"\n"),
            printer("mini", "kind = \"prusalink\"\n"),
            printer("resin", "kind = \"elegoo-sdcp\"\n"),
            printer("opted-out", "kind = \"moonraker\"\nslicer = \"none\"\n"),
        );
        let error = checked(&text, "prusaslicer").unwrap_err();
        assert!(error.contains("using it too: klipper, mini. If"), "{error}");
        assert!(error.contains("Nothing was written."), "{error}");
        // PrusaLink cannot use OrcaSlicer, so only the other printer would change.
        let error = checked(&text, "orcaslicer").unwrap_err();
        assert!(error.contains("using it too: klipper. If"), "{error}");
    }

    #[test]
    fn printers_that_never_slice_do_not_change() {
        for kind in ["elegoo-sdcp", "snapmaker-2", "snapmaker-j1"] {
            for slicer in ["", "slicer = \"none\"\n"] {
                let rest = format!("kind = \"{kind}\"\n{slicer}");
                let text = format!("{REAL}{}", printer("watch", &rest));
                assert_eq!(checked(&text, "prusaslicer"), Ok(()), "{kind} {slicer}");
            }
        }
    }

    #[test]
    fn a_simulated_printer_changes_only_when_the_backend_slices() {
        for (slice, changes) in [(false, false), (true, true)] {
            let text = format!(
                "[backend]\nkind = \"simulated\"\nslice = {slice}\n{}",
                printer("demo", "")
            );
            let result = checked(&text, "prusaslicer");
            assert_eq!(result.is_err(), changes, "slice = {slice}: {result:?}");
        }
    }

    #[test]
    fn a_table_that_cannot_be_appended_is_refused() {
        let text = format!("{REAL}[slicer]\nkind = \"prusaslicer\"\n");
        let before: Config = toml::from_str(REAL).unwrap();
        let error = check(&text, &before, "prusaslicer").unwrap_err();
        assert!(error.contains("cannot be added to this file"), "{error}");
    }
}
