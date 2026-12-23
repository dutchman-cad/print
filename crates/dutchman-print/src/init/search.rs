//! Offers the printers that `find` sees when `init` asks for an address. Only a yes searches,
//! and only the address of the chosen printer is used.

use super::Session;
use crate::find::Report;

/// Runs one search; tests replace it.
pub(super) type Search<'a> = &'a dyn Fn() -> Result<Report, String>;

/// What `offer` did.
#[derive(Default)]
pub(super) struct Offer {
    /// The network was asked.
    pub searched: bool,
    /// The chosen address; without one, `init` asks for it to be typed.
    pub url: Option<String>,
}

/// Asks whether to search for printers of `kind`, and which one to use. Only a question that
/// cannot be shown or answered is an error; a search that fails is said and passed over.
pub(super) fn offer(
    session: &mut Session<'_>,
    kind: &str,
    search: Search<'_>,
) -> Result<Offer, String> {
    let Some(title) = crate::find::title(kind).filter(|_| session.ask.is_some()) else {
        return Ok(Offer::default());
    };
    session.say(&format!(
        "init can ask the local network which {title} printers announce themselves. It does not connect to them."
    ))?;
    if !session.yes("Look for printers on this network?")? {
        return Ok(Offer::default());
    }
    session.say(&format!(
        "Looking for {} seconds...",
        crate::find::DEFAULT_SECONDS
    ))?;
    let typed = Offer {
        searched: true,
        url: None,
    };
    let report = match search() {
        Ok(report) => report,
        Err(err) => {
            let err = crate::terminal_line(&err);
            session.say(&format!("{err} Type the address instead."))?;
            return Ok(typed);
        }
    };
    let same_kind = || report.printers.iter().filter(|found| found.kind == kind);
    let usable: Vec<_> = same_kind()
        .filter_map(|found| Some((found, found.url.as_deref()?)))
        .collect();
    if usable.is_empty() {
        let why = if same_kind().next().is_some() {
            format!("No {title} printer announced an address Print can use.")
        } else {
            format!("No {title} printer answered.")
        };
        session.say(&format!(
            "{why} Type the address shown on the printer's screen or in its web page."
        ))?;
        return Ok(typed);
    }
    session.say(&format!("{title} printers that answered:"))?;
    for (i, (found, url)) in usable.iter().enumerate() {
        // The address comes first, so a name cannot pass for one.
        let mut line = format!("{:>3}. {url}  {}", i + 1, found.name);
        if let Some(id) = &found.configured {
            line.push_str(&format!(" (already in the config as {id})"));
        }
        session.say(&crate::terminal_line(&line))?;
    }
    let myself = usable.len() + 1;
    session.say(&format!("{myself:>3}. Type the address myself"))?;
    if report.more {
        session.say("More printers answered than init can list.")?;
    }
    session.say("Any device can announce any name. Check the address on the printer's screen before you give Print its key.")?;
    loop {
        let answer = match session.ask.as_deref_mut() {
            Some(ask) => ask.line(&format!("Printer (number) [{myself}]: "))?,
            None => return Ok(typed),
        };
        let number = if answer.is_empty() {
            Some(myself)
        } else {
            answer.parse::<usize>().ok()
        };
        if number == Some(myself) {
            return Ok(typed);
        }
        let picked = number
            .and_then(|n| n.checked_sub(1))
            .and_then(|i| usable.get(i));
        if let Some((_, url)) = picked {
            session.say(&crate::terminal_line(&format!("Printer address: {url}")))?;
            return Ok(Offer {
                url: Some((*url).to_owned()),
                ..typed
            });
        }
        session.say(&format!("Choose a number from 1 to {myself}."))?;
    }
}

#[cfg(test)]
#[path = "search_tests.rs"]
mod tests;
