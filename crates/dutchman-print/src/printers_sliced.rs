//! Checks an already sliced file against a printer other than the one it was added for.
use super::*;
use crate::identical::{compare, Facts};
use std::time::{Duration, Instant};

/// How long one reading of a printer's setup serves the entries of a queue.
const FRESH: Duration = Duration::from_secs(5);

/// One printer as last read.
pub(super) struct Reading {
    /// Whether it can take a job now. Reading what it is does not need that.
    ready: bool,
    /// What a text G-code file is checked against.
    info: Value,
    facts: Facts,
}
/// Each printer as last read, or why it could not be.
pub(super) type Setups =
    std::sync::Mutex<BTreeMap<String, (Instant, Result<Arc<Reading>, Option<String>>)>>;

/// The nozzle of every tool, wherever this kind of printer says it.
fn nozzles(info: &Value) -> Option<Vec<f64>> {
    if let Some(tools) = info.pointer("/info/tools").and_then(Value::as_array) {
        return tools.iter().map(Value::as_f64).collect();
    }
    info.pointer("/info/nozzle_diameter")
        .or_else(|| info.pointer("/profile/extruder/nozzleDiameter"))
        .and_then(Value::as_f64)
        .map(|diameter| vec![diameter])
}

/// Refuses a PrusaLink printer that may have more than one material.
fn one_material(info: &Value) -> Result<(), Error> {
    if info.pointer("/info/mmu").and_then(Value::as_bool) != Some(false) {
        return Err(refuse("Material slot assignments are not supported yet. Use a commissioned single-material printer."));
    }
    Ok(())
}

/// The named values that are present.
fn named_values(values: &[(&str, Option<&Value>)]) -> BTreeMap<String, Value> {
    values
        .iter()
        .filter_map(|(name, value)| Some(((*name).to_owned(), (*value)?.clone())))
        .collect()
}

impl Printers {
    fn configured(&self, printer: &str) -> Result<&crate::config::Printer, Error> {
        self.configs
            .iter()
            .find(|p| p.id == printer)
            .ok_or(Error::NotFound)
    }
    /// Reads what a text G-code file is checked against, on a printer that can take a job.
    pub(super) async fn review_ready(&self, printer: &str) -> Result<Value, Error> {
        if let Some(client) = self.moonraker.get(printer) {
            let snapshot = client.snapshot().await?;
            crate::moonraker::ready(&snapshot)?;
            client.review(&snapshot).await
        } else if let Some(client) = self.octoprint.get(printer) {
            let snapshot = client.snapshot().await?;
            crate::octoprint::ready(&snapshot)?;
            client.review(&snapshot).await
        } else if let Some(client) = self.duet.get(printer) {
            crate::duet::ready(&client.snapshot().await?)?;
            client.review().await
        } else if let Some(client) = self.repetier.get(printer) {
            crate::repetier::ready(&client.snapshot().await?)?;
            client.review().await
        } else {
            let client = self.client(printer)?;
            client.snapshot().await?;
            let info = self.review_info(client).await?;
            one_material(&info)?;
            Ok(info)
        }
    }
    /// Reads what a printer is, also while it is printing.
    async fn read_setup(&self, printer: &str) -> Result<Reading, Error> {
        let mut facts = Facts::configured(self.configured(printer)?).map_err(Error::Refused)?;
        let (ready, info) = if let Some(client) = self.moonraker.get(printer) {
            let snapshot = client.snapshot().await?;
            let info = client.review(&snapshot).await?;
            facts.firmware = client.firmware(&snapshot).await?;
            facts.reported_bed = Some(serde_json::json!([info.get("min"), info.get("max")]));
            (crate::moonraker::ready(&snapshot).is_ok(), info)
        } else if let Some(client) = self.octoprint.get(printer) {
            let snapshot = client.snapshot().await?;
            let info = client.review(&snapshot).await?;
            // OctoPrint reports its own version, not the printer's firmware.
            facts.needs_setup = true;
            facts.firmware =
                named_values(&[("OctoPrint version", info.pointer("/version/server"))]);
            facts.reported_bed = info.pointer("/profile/volume").cloned();
            (crate::octoprint::ready(&snapshot).is_ok(), info)
        } else if let Some(client) = self.duet.get(printer) {
            let snapshot = client.snapshot().await?;
            let info = client.review().await?;
            // The board and its version, but not `config.g` and the macros.
            facts.needs_setup = true;
            facts.firmware = client.firmware().await?;
            facts.reported_bed = info.get("volume").cloned();
            (crate::duet::ready(&snapshot).is_ok(), info)
        } else if let Some(client) = self.repetier.get(printer) {
            let snapshot = client.snapshot().await?;
            let info = client.review().await?;
            // Repetier-Server names the firmware, without its version.
            facts.needs_setup = true;
            facts.firmware = client.firmware().await?;
            facts.reported_bed = info.get("volume").cloned();
            (crate::repetier::ready(&snapshot).is_ok(), info)
        } else {
            let client = self.client(printer)?;
            client.snapshot().await?;
            let info = self.review_info(client).await?;
            // Versions, but none of the settings kept on the printer.
            facts.needs_setup = true;
            facts.firmware = named_values(&[
                ("firmware version", info.pointer("/version/firmware")),
                ("PrusaLink version", info.pointer("/version/server")),
                ("material unit", info.pointer("/info/mmu")),
            ]);
            (true, info)
        };
        facts.nozzles = nozzles(&info);
        Ok(Reading { ready, info, facts })
    }
    /// One reading for all entries that are matched together, also when it failed.
    async fn reading(&self, printer: &str) -> Result<Arc<Reading>, Error> {
        let recent = self
            .setups
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(printer)
            .filter(|(read, _)| read.elapsed() < FRESH)
            .map(|(_, setup)| setup.clone());
        let setup = match recent {
            Some(setup) => setup,
            None => {
                let setup = match self.read_setup(printer).await {
                    Ok(reading) => Ok(Arc::new(reading)),
                    Err(Error::Refused(message)) => Err(Some(message)),
                    Err(_) => Err(None),
                };
                self.setups
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(printer.to_owned(), (Instant::now(), setup.clone()));
                setup
            }
        };
        setup.map_err(|refusal| refusal.map_or(Error::Unavailable, Error::Refused))
    }
    /// A Bambu reports its nozzle by itself, and no firmware version that Print reads.
    async fn bambu_facts(&self, printer: &str) -> Result<Facts, Error> {
        let client = self.bambu.get(printer).ok_or(Error::NotFound)?;
        if client.snapshot().await.state == crate::backend::PrinterState::Offline {
            return Err(Error::Unavailable);
        }
        let mut facts = Facts::configured(self.configured(printer)?).map_err(Error::Refused)?;
        let reported: Value =
            serde_json::from_str(&client.materials()).map_err(|_| Error::Unavailable)?;
        facts.nozzles = reported
            .get("nozzle_diameter")
            .and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok()))
            .map(|diameter| vec![diameter]);
        facts.nozzle_type = reported
            .get("nozzle_type")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or(facts.nozzle_type);
        facts.reports_materials = true;
        facts.needs_setup = true;
        Ok(facts)
    }
    /// The comparison with the printer the file was added for, and the printer-dependent checks
    /// of preparation, without preparing anything. `fresh` reads everything again.
    pub(super) async fn check_other(
        &self,
        files: &str,
        file: &Path,
        source: &str,
        printer: &str,
        options: &Options,
        fresh: bool,
    ) -> Result<(), Error> {
        let profile = self.configured(printer)?;
        if let Some(client) = self.sdcp.get(printer) {
            return Err(client.refusal("prepare"));
        }
        if let Some(client) = self.snapmaker.get(printer) {
            return Err(client.refusal());
        }
        if fresh {
            let mut setups = self.setups.lock().unwrap_or_else(|e| e.into_inner());
            setups.remove(source);
            setups.remove(printer);
        }
        let source_facts = if self.bambu.contains_key(source) {
            self.bambu_facts(source).await
        } else {
            self.reading(source).await.map(|read| read.facts.clone())
        };
        let Ok(source_facts) = source_facts else {
            let refusal = Error::Refused(crate::identical::unread(source, printer));
            return self.fits.keep(files, printer, "unread", Err(refusal));
        };
        if let Some(client) = self.bambu.get(printer) {
            client.ready().await?;
            let target = self.bambu_facts(printer).await?;
            let facts =
                serde_json::to_vec(&(&source_facts, &target)).map_err(|_| Error::Unavailable)?;
            let setup = client.materials()
                + &hash(&facts)
                + options.slot_map.as_deref().unwrap_or_default();
            if let Some(answer) = self.fits.known(files, printer, &setup).filter(|_| !fresh) {
                return answer.map_err(Error::Refused);
            }
            let result = self
                .check_other_bambu(client, file, profile, options, source_facts, target)
                .await;
            // A printer that stopped being ready meanwhile says nothing about the file.
            client.ready().await?;
            return self.fits.keep(files, printer, &setup, result);
        }
        let read = self.reading(printer).await?;
        if !read.ready {
            return Err(Error::Unavailable);
        }
        if self.client(printer).is_ok() {
            one_material(&read.info)?;
        }
        let key = hash(
            &serde_json::to_vec(&(&read.info, &source_facts, &read.facts))
                .map_err(|_| Error::Unavailable)?,
        );
        if let Some(answer) = self.fits.known(files, printer, &key).filter(|_| !fresh) {
            return answer.map_err(Error::Refused);
        }
        let result = crate::sliced_fit::check(file, options, profile, move |bytes, plate| {
            check_nozzle(bytes, &read.info)?;
            let plates = crate::sliced_model::plate_types(bytes, plate)?;
            compare(&source_facts, &read.facts, &plates).map_err(Error::Refused)
        })
        .await;
        self.fits.keep(files, printer, &key, result)
    }
    async fn check_other_bambu(
        &self,
        client: &crate::bambu::Client,
        file: &Path,
        profile: &crate::config::Printer,
        options: &Options,
        source: Facts,
        target: Facts,
    ) -> Result<(), Error> {
        let config = crate::slots::configured(profile, options.slot_map.as_deref())?;
        let plate = crate::sliced_fit::check(file, options, profile, move |bytes, plate| {
            let plates = crate::sliced_model::plate_types(bytes, plate)?;
            let plate = plate.ok_or(Error::Unavailable)?;
            crate::bambu::start_payload(&config, "check.gcode.3mf", "check", bytes, plate)?;
            compare(&source, &target, &plates).map_err(Error::Refused)?;
            Ok(plate)
        })
        .await?;
        let bytes = file_bytes(file).await?;
        // The nozzle and the loaded filament, as before a Start.
        client
            .check_materials_mapped(&bytes, plate, options.slot_map.as_deref())
            .await
    }
}
