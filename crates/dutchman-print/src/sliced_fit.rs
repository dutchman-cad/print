//! Whether an already sliced file may go to a printer other than the one it was added for. Only
//! a file that names a printer model can, and only where everything is known and agrees.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use crate::backend::{Error, Options};
use crate::config::Printer;
use crate::slicer::output;
use crate::upload::ModelKind;

pub(crate) const UNNAMED: &str = "This file is already sliced and names no printer model, so Print cannot tell whether it fits another printer. Set the target to the printer it was added for, or add the other printer's own file with that printer.";
/// How many answers are kept before they are found again.
const KEPT: usize = 20_000;

/// The plate that preparation reads from a stored sliced file, or nothing for text G-code.
fn plate(file: &Path, chosen: Option<u32>) -> Result<Option<u32>, Error> {
    if matches!(
        ModelKind::from_name(file),
        Some(ModelKind::Gcode | ModelKind::Bgcode)
    ) {
        return Ok(None);
    }
    let plates = output::sliced_plates(file).map_err(Error::Refused)?;
    crate::sliced::choose(&plates, chosen)
        .map(|(plate, _)| Some(plate))
        .map_err(Error::Refused)
}

/// Runs a check of the whole file and its plate away from the threads that Stop needs.
async fn examine<T: Send + 'static>(
    file: &Path,
    options: &Options,
    check: impl FnOnce(&[u8], Option<u32>) -> Result<T, Error> + Send + 'static,
) -> Result<T, Error> {
    let mut bytes = crate::safety::file_bytes(file).await?;
    // Binary G-code is read as the text it unpacks to. Its turn lasts until the check is done.
    let mut _turn = None;
    if ModelKind::from_name(file) == Some(ModelKind::Bgcode) {
        (bytes, _turn) = crate::upload::binary_text(bytes).await?;
    }
    let (file, chosen) = (file.to_path_buf(), options.plate);
    tokio::task::spawn_blocking(move || check(&bytes, plate(&file, chosen)?))
        .await
        .map_err(|_| Error::Unavailable)?
}

/// The printer model that a stored sliced file names.
pub(crate) async fn named(file: &Path, options: &Options) -> Result<Option<String>, Error> {
    examine(file, options, crate::sliced_model::name).await
}

/// Refuses a stored sliced file unless it names this printer's model and passes `more`.
pub(crate) async fn check<T: Send + 'static>(
    file: &Path,
    options: &Options,
    printer: &Printer,
    more: impl FnOnce(&[u8], Option<u32>) -> Result<T, Error> + Send + 'static,
) -> Result<T, Error> {
    let printer = printer.clone();
    examine(file, options, move |bytes, plate| {
        if !crate::sliced_model::matches(&printer, bytes, plate)? {
            return Err(Error::Refused(UNNAMED.into()));
        }
        more(bytes, plate)
    })
    .await
}

type Answer = Result<(), String>;
/// By folder and printer: the printer's setup and the answer for it.
type Answers = BTreeMap<(String, String), (String, Answer)>;

/// Answers already found, so that reading the queue again does not read every file again. A
/// stored file never changes, so an answer holds until the printer's setup does. It only decides
/// what is proposed: preparation and Start check everything themselves.
#[derive(Default)]
pub(crate) struct Fits(Mutex<Answers>);

impl Fits {
    fn answers(&self) -> MutexGuard<'_, Answers> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
    /// The answer for these files on this printer, whatever its setup was then.
    pub(crate) fn last(&self, files: &str, printer: &str) -> Option<Answer> {
        self.answers()
            .get(&(files.to_owned(), printer.to_owned()))
            .map(|(_, answer)| answer.clone())
    }
    /// The answer that was found with exactly this setup.
    pub(crate) fn known(&self, files: &str, printer: &str, setup: &str) -> Option<Answer> {
        self.answers()
            .get(&(files.to_owned(), printer.to_owned()))
            .filter(|(then, _)| then == setup)
            .map(|(_, answer)| answer.clone())
    }
    /// Keeps a result that will be the same next time. Anything else is only passed on.
    pub(crate) fn keep(
        &self,
        files: &str,
        printer: &str,
        setup: &str,
        result: Result<(), Error>,
    ) -> Result<(), Error> {
        let answer = match &result {
            Ok(()) => Ok(()),
            Err(Error::Refused(message)) => Err(message.clone()),
            Err(_) => return result,
        };
        let mut answers = self.answers();
        if answers.len() >= KEPT {
            answers.clear();
        }
        answers.insert(
            (files.to_owned(), printer.to_owned()),
            (setup.to_owned(), answer),
        );
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_holds_only_for_the_setup_it_was_found_with() {
        let fits = Fits::default();
        assert_eq!(fits.last("a", "p"), None);
        let refused = || Err(Error::Refused("Other nozzle.".into()));
        assert!(fits.keep("a", "p", "0.6", refused()).is_err());
        assert_eq!(
            fits.known("a", "p", "0.6"),
            Some(Err("Other nozzle.".into()))
        );
        assert_eq!(fits.known("a", "p", "0.4"), None);
        assert_eq!(fits.known("a", "q", "0.6"), None);
        // An unreachable printer says nothing about the file.
        assert!(fits.keep("a", "p", "0.4", Err(Error::Unavailable)).is_err());
        assert_eq!(fits.known("a", "p", "0.4"), None);
        assert!(fits.keep("a", "p", "0.4", Ok(())).is_ok());
        assert_eq!(fits.last("a", "p"), Some(Ok(())));
    }
}
