//! Checks an already sliced file against a printer other than the one it was added for.
use super::*;
use std::time::{Duration, Instant};

/// How long one reading of a printer's setup serves the entries of a queue.
const FRESH: Duration = Duration::from_secs(5);

/// The setup of each printer as last read, or nothing when it could not be read.
pub(super) type Setups = std::sync::Mutex<BTreeMap<String, (Instant, Option<Arc<Value>>)>>;

impl Printers {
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
            if info.pointer("/info/mmu").and_then(Value::as_bool) != Some(false) {
                return Err(refuse("Material slot assignments are not supported yet. Use a commissioned single-material printer."));
            }
            Ok(info)
        }
    }
    /// One reading for all entries that are matched together, also when it failed.
    async fn setup(&self, printer: &str) -> Result<Arc<Value>, Error> {
        let recent = self
            .setups
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(printer)
            .filter(|(read, _)| read.elapsed() < FRESH)
            .map(|(_, setup)| setup.clone());
        if let Some(setup) = recent {
            return setup.ok_or(Error::Unavailable);
        }
        let setup = self.review_ready(printer).await.ok().map(Arc::new);
        self.setups
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(printer.to_owned(), (Instant::now(), setup.clone()));
        setup.ok_or(Error::Unavailable)
    }
    /// The printer-dependent checks of preparation, without preparing anything.
    pub(super) async fn check_other(
        &self,
        files: &str,
        file: &Path,
        printer: &str,
        options: &Options,
    ) -> Result<(), Error> {
        let profile = self
            .configs
            .iter()
            .find(|p| p.id == printer)
            .ok_or(Error::NotFound)?;
        if let Some(client) = self.sdcp.get(printer) {
            return Err(client.refusal("prepare"));
        }
        if let Some(client) = self.snapmaker.get(printer) {
            return Err(client.refusal());
        }
        if let Some(client) = self.bambu.get(printer) {
            client.ready().await?;
            let setup = client.materials();
            if let Some(answer) = self.fits.known(files, printer, &setup) {
                return answer.map_err(Error::Refused);
            }
            let result = self.check_other_bambu(client, file, profile, options).await;
            // A printer that stopped being ready meanwhile says nothing about the file.
            client.ready().await?;
            return self.fits.keep(files, printer, &setup, result);
        }
        let setup = self.setup(printer).await?;
        let key = hash(&serde_json::to_vec(&*setup).map_err(|_| Error::Unavailable)?);
        if let Some(answer) = self.fits.known(files, printer, &key) {
            return answer.map_err(Error::Refused);
        }
        let result = crate::sliced_fit::check(file, options, profile, move |bytes, _| {
            check_nozzle(bytes, &setup)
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
    ) -> Result<(), Error> {
        let config = profile.clone();
        let plate = crate::sliced_fit::check(file, options, profile, move |bytes, plate| {
            let plate = plate.ok_or(Error::Unavailable)?;
            crate::bambu::start_payload(&config, "check.gcode.3mf", "check", bytes, plate)?;
            Ok(plate)
        })
        .await?;
        let bytes = file_bytes(file).await?;
        // The nozzle and the loaded filament, as before a Start.
        client.check_materials(&bytes, plate).await
    }
}
