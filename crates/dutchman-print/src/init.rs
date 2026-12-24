//! `init`: writes a commented config for one printer, or with `--add` appends one printer to a
//! config. It never runs a slicer, and contacts nothing unless asked to read a Bambu printer's
//! certificate. It only writes the file after the config loader accepts it.

use std::io::{BufRead as _, Read as _, Write as _};
use std::path::{Path, PathBuf};

use crate::bambu::Fingerprint;
use crate::private_write::Pending;

const MAX_ANSWER: u64 = 4096;

/// Answers for `init`. Each one left out is asked on a terminal.
#[derive(clap::Args, Default)]
pub struct Flags {
    /// Printer kind, such as prusalink, moonraker, or bambu.
    #[arg(long)]
    pub kind: Option<String>,
    /// Printer address for PrusaLink, OctoPrint, Moonraker, Snapmaker U1, and Duet.
    #[arg(long)]
    pub url: Option<String>,
    /// Hostname or IP address for Bambu, Elegoo, Snapmaker 2.0, and J1 printers.
    #[arg(long)]
    pub host: Option<String>,
    /// Port, only when a Bambu, Elegoo, or Snapmaker 2.0 or J1 printer uses another one.
    #[arg(long)]
    pub port: Option<u16>,
    /// API key for PrusaLink, OctoPrint, Moonraker, or Snapmaker U1.
    #[arg(long)]
    pub api_key: Option<String>,
    /// PrusaLink login, used instead of an API key.
    #[arg(long)]
    pub username: Option<String>,
    /// PrusaLink login password, or the Duet machine password.
    #[arg(long)]
    pub password: Option<String>,
    /// Bambu printer serial number.
    #[arg(long)]
    pub serial: Option<String>,
    /// Bambu LAN access code.
    #[arg(long)]
    pub access_code: Option<String>,
    /// Read the API key, password, or access code from standard input, so that it is not
    /// visible in the process list or your shell history.
    #[arg(long)]
    pub secret_stdin: bool,
    /// Bambu certificate fingerprint, 64 hexadecimal digits.
    #[arg(long)]
    pub cert_sha256: Option<String>,
    /// Read the Bambu certificate from the printer now. Contacts the printer, but sends no
    /// access code. Asks before trusting it; without a terminal, needs --accept-certificate.
    #[arg(long)]
    pub read_certificate: bool,
    /// Trust the certificate that --read-certificate reads only if it has this fingerprint.
    #[arg(long, value_name = "SHA256")]
    pub accept_certificate: Option<String>,
    /// Bambu CA file, used instead of a fingerprint.
    #[arg(long)]
    pub ca_file: Option<PathBuf>,
    /// Elegoo protocol profile: centauri or resin.
    #[arg(long)]
    pub profile: Option<String>,
    /// Installed nozzle diameter in millimetres (PrusaLink, Duet, and Repetier-Server).
    #[arg(long)]
    pub nozzle_diameter: Option<f64>,
    /// PrusaLink storage path name, such as local or usb; omit for automatic selection.
    #[arg(long)]
    pub storage: Option<String>,
    /// Repetier-Server printer slug, from the server's printer settings.
    #[arg(long)]
    pub slug: Option<String>,
    /// Slicer: prusaslicer or orcaslicer.
    #[arg(long)]
    pub slicer: Option<String>,
    /// Slicer printer preset name.
    #[arg(long)]
    pub printer_profile: Option<String>,
    /// Slicer print preset name.
    #[arg(long)]
    pub print_profile: Option<String>,
    /// Slicer filament preset name.
    #[arg(long)]
    pub filament_profile: Option<String>,
    /// Short printer id for commands.
    #[arg(long)]
    pub id: Option<String>,
    /// Printer name shown in lists.
    #[arg(long)]
    pub name: Option<String>,
    /// Printer model, as free text.
    #[arg(long)]
    pub model: Option<String>,
    /// File to write, or to add to with --add (default: the config path other commands read).
    #[arg(long)]
    pub output: Option<PathBuf>,
    /// Replace an existing file.
    #[arg(long)]
    pub force: bool,
    /// Add a printer to an existing file, leaving what is in it unchanged.
    #[arg(long)]
    pub add: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Address {
    None,
    Url,
    Host,
}

#[derive(Clone, Copy, PartialEq)]
enum Slicing {
    None,
    Prusa,
    Orca,
    Either,
}

struct Kind {
    name: &'static str,
    about: &'static str,
    address: Address,
    slicing: Slicing,
    model: &'static str,
}

const KINDS: [Kind; 12] = [
    Kind {
        name: "simulated",
        about: "A built-in demo printer for trying Print. Contacts nothing.",
        address: Address::None,
        slicing: Slicing::None,
        model: "Example printer",
    },
    Kind {
        name: "prusalink",
        about: "Prusa printers with PrusaLink, embedded or on a Raspberry Pi.",
        address: Address::Url,
        slicing: Slicing::Prusa,
        model: "Prusa printer",
    },
    Kind {
        name: "octoprint",
        about: "A printer run by OctoPrint.",
        address: Address::Url,
        slicing: Slicing::Either,
        model: "OctoPrint printer",
    },
    Kind {
        name: "moonraker",
        about: "Klipper printers with Moonraker, such as Mainsail or Fluidd setups.",
        address: Address::Url,
        slicing: Slicing::Either,
        model: "Klipper printer",
    },
    Kind {
        name: "snapmaker-u1",
        about: "Snapmaker U1.",
        address: Address::Url,
        slicing: Slicing::Either,
        model: "Snapmaker U1",
    },
    Kind {
        name: "duet",
        about: "Duet boards running RepRapFirmware without a single-board computer.",
        address: Address::Url,
        slicing: Slicing::Either,
        model: "Duet printer",
    },
    Kind {
        name: "duet-sbc",
        about: "Duet boards run from a single-board computer (Duet Software Framework).",
        address: Address::Url,
        slicing: Slicing::Either,
        model: "Duet printer",
    },
    Kind {
        name: "repetier",
        about: "A printer run by Repetier-Server.",
        address: Address::Url,
        slicing: Slicing::Either,
        model: "Repetier-Server printer",
    },
    Kind {
        name: "bambu",
        about: "Bambu Lab printers in LAN mode. Monitoring; control is experimental.",
        address: Address::Host,
        slicing: Slicing::Orca,
        model: "Bambu Lab printer",
    },
    Kind {
        name: "elegoo-sdcp",
        about: "Elegoo Centauri Carbon and resin printers. Monitoring only.",
        address: Address::Host,
        slicing: Slicing::None,
        model: "Elegoo printer",
    },
    Kind {
        name: "snapmaker-2",
        about: "Snapmaker 2.0 (A150, A250, A350). Monitoring only.",
        address: Address::Host,
        slicing: Slicing::None,
        model: "Snapmaker 2.0",
    },
    Kind {
        name: "snapmaker-j1",
        about: "Snapmaker J1 and Artisan. Monitoring only.",
        address: Address::Host,
        slicing: Slicing::None,
        model: "Snapmaker J1",
    },
];

/// Asks questions; `init` reads every answer that was not given as a flag through this.
pub trait Ask {
    /// Shows text on its own line.
    fn say(&mut self, text: &str) -> Result<(), String>;
    /// Returns one trimmed answer; the end of input is an error.
    fn line(&mut self, prompt: &str) -> Result<String, String>;
    /// Like `line`, without showing what is typed where the terminal allows it.
    fn secret(&mut self, prompt: &str) -> Result<String, String>;
}

/// Questions on standard error, answers from standard input.
pub struct Terminal {
    noted: bool,
}

impl Terminal {
    pub fn new() -> Self {
        Self { noted: false }
    }
}

impl Default for Terminal {
    fn default() -> Self {
        Self::new()
    }
}

impl Ask for Terminal {
    fn say(&mut self, text: &str) -> Result<(), String> {
        writeln!(std::io::stderr(), "{text}").map_err(|_| "Cannot show the question.".into())
    }

    fn line(&mut self, prompt: &str) -> Result<String, String> {
        let mut err = std::io::stderr();
        write!(err, "{prompt}")
            .and_then(|()| err.flush())
            .map_err(|_| "Cannot show the question.")?;
        let mut answer = String::new();
        std::io::stdin()
            .lock()
            .take(MAX_ANSWER + 1)
            .read_line(&mut answer)
            .map_err(|_| "Cannot read your answer.")?;
        finish_answer(&answer)
    }

    fn secret(&mut self, prompt: &str) -> Result<String, String> {
        #[cfg(any(unix, windows))]
        if let Some(quiet) = EchoOff::new() {
            let answer = self.line(prompt);
            drop(quiet);
            return answer;
        }
        if !self.noted {
            self.noted = true;
            self.say("This terminal shows what you type, including secrets.")?;
        }
        self.line(prompt)
    }
}

#[cfg(windows)]
use crate::console_echo::EchoOff;
#[cfg(unix)]
use crate::terminal_echo::EchoOff;

fn finish_answer(answer: &str) -> Result<String, String> {
    if answer.is_empty() {
        return Err("Stopped before every question was answered. No file was written.".into());
    }
    if answer.len() as u64 > MAX_ANSWER {
        return Err("That answer is too long. No file was written.".into());
    }
    Ok(answer.trim().to_owned())
}

/// Runs `init`: asks on a terminal, otherwise takes flags only, then writes the file.
pub fn run(mut flags: Flags, config: Option<PathBuf>) -> Result<(), String> {
    use std::io::IsTerminal as _;
    let path = match flags.output.clone().or(config) {
        Some(path) => path,
        None => crate::config::default_path()?,
    };
    if flags.add && flags.force {
        return Err("Use either --add or --force, not both. Nothing was written.".into());
    }
    if !flags.add && !flags.force && std::fs::symlink_metadata(&path).is_ok() {
        return Err(format!(
            "{} already exists. Use --add to add a printer to it, or --force to replace it.",
            path.display()
        ));
    }
    let existing = if flags.add {
        Some(Existing::read(&path)?)
    } else {
        None
    };
    let interactive = std::io::stdin().is_terminal();
    if flags.secret_stdin {
        if interactive {
            return Err("Pipe the secret into --secret-stdin, or leave the flag out and init asks for it without showing it. Nothing was written.".into());
        }
        secret_from(&mut flags, std::io::stdin().lock())?;
    }
    let mut terminal = Terminal::new();
    let ask: Option<&mut dyn Ask> = if interactive {
        Some(&mut terminal)
    } else {
        None
    };
    let setup = build_onto(&flags, ask, existing.as_ref(), &read_certificate)?;
    match &existing {
        Some(existing) => existing.replace(&path, &setup.text)?,
        None => write(&path, &setup.text, flags.force)?,
    }
    let config = config_argument(&path);
    if existing.is_some() {
        println!(
            "Added {} ({}) to {}.",
            setup.name,
            setup.kind,
            path.display()
        );
        println!("If serve is running, restart it so it reads the new printer.");
    } else {
        println!(
            "Wrote {} for {} ({}).",
            path.display(),
            setup.name,
            setup.kind
        );
    }
    if setup.kind == "simulated" {
        println!("The simulated printer contacts nothing.");
    } else if setup.read_certificate {
        println!("init only read the printer's certificate; it sent no access code or command.");
    } else {
        println!("Nothing has been sent to the printer yet; init only wrote this file.");
    }
    if setup.needs_trust {
        println!(
            "Next, read the printer's certificate, check it, and set cert_sha256 in the file:"
        );
        println!("  dutchman-print{config} fingerprint {}", setup.id);
        println!("Then check that Print can read the printer:");
    } else {
        println!("Next, check that Print can read the printer:");
    }
    println!("  dutchman-print{config} printers");
    println!("Then start the job API for the SolidCraft plugin:");
    println!("  dutchman-print{config} serve");
    Ok(())
}

/// The config `--add` appends to, as it was when read.
struct Existing {
    /// The file itself, so a link to it stays a link.
    target: PathBuf,
    text: String,
    config: crate::config::Config,
}

impl Existing {
    fn read(path: &Path) -> Result<Self, String> {
        let shown = path.display();
        if std::fs::symlink_metadata(path)
            .is_err_and(|err| err.kind() == std::io::ErrorKind::NotFound)
        {
            return Err(format!(
                "{shown} does not exist. Run init without --add to create it."
            ));
        }
        let again = "Fix that, then run init --add again. Nothing was written.";
        // The loader's own file checks come first: it refuses exposed secrets unread.
        crate::config::Config::load(path).map_err(|err| format!("{err} {again}"))?;
        let cannot = |err: std::io::Error| format!("Cannot read {shown}: {err}. {again}");
        let target = std::fs::canonicalize(path).map_err(cannot)?;
        let text = String::from_utf8(read_bounded(&target).map_err(cannot)?)
            .map_err(|_| format!("Config must be UTF-8 TOML. {again}"))?;
        let config = crate::config::Config::from_text(&text, None)
            .map_err(|err| format!("{err} {again}"))?;
        Ok(Self {
            target,
            text,
            config,
        })
    }

    /// Puts `text` in place whole, with the file's mode, unless the file changed since `read`.
    fn replace(&self, path: &Path, text: &str) -> Result<(), String> {
        let shown = path.display();
        let changed = || {
            format!(
                "{shown} changed while init was running, so it was not replaced. Run init --add again."
            )
        };
        let staged = staged_path(&self.target);
        // Dropping `pending` removes the staged file, only if this run created it.
        let result = Pending::create(&staged, text).and_then(|pending| {
            #[cfg(unix)]
            std::fs::set_permissions(
                pending.path(),
                std::fs::metadata(&self.target)?.permissions(),
            )?;
            if read_bounded(&self.target)? != self.text.as_bytes() {
                return Ok(false);
            }
            pending.rename(&self.target)?;
            Ok(true)
        });
        match result {
            Ok(true) => Ok(()),
            Ok(false) => Err(changed()),
            Err(err) => Err(format!("Cannot write {shown}: {err}")),
        }
    }

    /// The first of `base`, `base 2`, and so on that no printer is named.
    fn free_name(&self, base: &str) -> String {
        let mut name = base.to_owned();
        for n in 2..=self.config.printers.len() + 1 {
            if !self.has_name(&name) {
                break;
            }
            name = format!("{base} {n}");
        }
        name
    }

    /// The first of `base`, `base-2`, and so on that no printer uses as its id.
    fn free_id(&self, base: &str) -> String {
        let mut id = base.to_owned();
        let stem: String = base.chars().take(60).collect();
        for n in 2..=self.config.printers.len() + 1 {
            if !self.has_id(&id) {
                break;
            }
            id = format!("{stem}-{n}");
        }
        id
    }

    fn has_name(&self, name: &str) -> bool {
        let name = name.trim().to_lowercase();
        self.config
            .printers
            .iter()
            .any(|p| p.name.trim().to_lowercase() == name)
    }

    fn has_id(&self, id: &str) -> bool {
        self.config.printers.iter().any(|p| p.id == id)
    }

    /// Refuses, before more questions, a printer this file's backend cannot hold.
    fn check_kind(&self, kind: &Kind) -> Result<(), String> {
        if self.config.printers.len() >= crate::config::MAX_PRINTERS {
            return Err("This file already has 64 printers, the most a config holds. Write another file with init --output FILE.".into());
        }
        match (self.config.backend.kind == "simulated", kind.name == "simulated") {
            (true, false) => Err("This file uses the simulated backend, which cannot hold a real printer. Create a separate file with init --output FILE.".into()),
            (false, true) => Err("This file holds real printers, so a simulated one cannot be added. Create a separate file with init --output FILE.".into()),
            _ => Ok(()),
        }
    }

    fn has_slicer(&self, kind: &str) -> bool {
        self.config
            .slicer
            .iter()
            .chain(self.config.slicers.values())
            .any(|s| s.kind == kind)
    }

    /// The `slicer` name the new printer needs, or none with the `[slicer]` shorthand.
    fn slicer_table(
        &self,
        slicer: &str,
        session: &mut Session<'_>,
    ) -> Result<Option<String>, String> {
        let title = slicer_title(slicer);
        if let Some(table) = &self.config.slicer {
            if table.kind == slicer {
                return Ok(None);
            }
            let other = &table.kind;
            return Err(format!(
                "This printer needs {title}, but the file's one [slicer] table is for {other}. To keep both, rename [slicer] to [slicers.{other}], add [slicers.{slicer}] with kind = \"{slicer}\", and set slicer = \"{other}\" on each printer that uses {other} and is not PrusaLink or Bambu. Then run init --add again. Nothing was written."
            ));
        }
        let names: Vec<&String> = self
            .config
            .slicers
            .iter()
            .filter(|(_, s)| s.kind == slicer)
            .map(|(name, _)| name)
            .collect();
        match names.as_slice() {
            [] => {
                let table = if self.config.slicers.is_empty() {
                    "[slicer]".to_owned()
                } else {
                    format!("[slicers.{slicer}]")
                };
                Err(format!(
                    "This printer needs {title}, and the file has no table for it. Add {table} with kind = \"{slicer}\", then run init --add again. Nothing was written."
                ))
            }
            [name] => Ok(Some((*name).clone())),
            _ => {
                let Some(ask) = session.ask.as_deref_mut() else {
                    return Err(format!(
                        "The file has more than one {title} table, and choosing one with a flag is not supported yet. Run init --add on a terminal. Nothing was written."
                    ));
                };
                let listed: Vec<_> = names.iter().map(|n| crate::terminal_line(n)).collect();
                ask.say(&format!(
                    "{title} tables in the file: {}",
                    listed.join(", ")
                ))?;
                loop {
                    let answer = ask.line("Slicer table name: ")?;
                    if let Some(name) = names.iter().find(|n| ***n == answer) {
                        return Ok(Some((*name).clone()));
                    }
                }
            }
        }
    }
}

fn read_bounded(path: &Path) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(crate::config::MAX_CONFIG_BYTES + 1)
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// `original` unchanged, then a blank line and `block` in the file's line endings.
fn append(original: &str, block: &str) -> String {
    let end = if original.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let mut text = original.to_owned();
    if !text.ends_with('\n') {
        text.push_str(end);
    }
    text.push_str(end);
    text.push_str(&block.replace('\n', end));
    text
}

/// ` --config FILE` for the commands shown, or nothing for the default file.
pub(crate) fn config_argument(path: &Path) -> String {
    if crate::config::default_path().ok().as_deref() == Some(path) {
        String::new()
    } else {
        format!(" --config {}", shell_path(path))
    }
}

fn shell_path(path: &Path) -> String {
    let text = path.display().to_string();
    if text
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "/\\:._-~".contains(c))
    {
        text
    } else {
        format!("\"{text}\"")
    }
}

/// The checked config text and what the closing message needs; never secrets.
pub struct Setup {
    pub text: String,
    pub kind: &'static str,
    pub id: String,
    pub name: String,
    /// A Bambu printer written without cert_sha256 or ca_file.
    pub needs_trust: bool,
    /// The certificate was read from the printer, accepted or not.
    pub read_certificate: bool,
}

/// Reads a Bambu printer's certificate; tests replace it.
type ReadCertificate<'a> = &'a dyn Fn(&crate::config::Printer) -> Result<Fingerprint, String>;

/// The `fingerprint` command's read, from code that is not async.
fn read_certificate(printer: &crate::config::Printer) -> Result<Fingerprint, String> {
    use tokio::runtime::{Handle, RuntimeFlavor};
    // Blocking here is allowed only on this kind of runtime, which `main` starts.
    let runtime = Handle::try_current()
        .ok()
        .filter(|runtime| runtime.runtime_flavor() == RuntimeFlavor::MultiThread)
        .ok_or("Cannot start reading the certificate.")?;
    tokio::task::block_in_place(|| runtime.block_on(crate::bambu::fingerprint(printer)))
}

#[derive(Default)]
struct Answers {
    url: Option<String>,
    host: Option<String>,
    port: Option<u16>,
    api_key: Option<String>,
    username: Option<String>,
    password: Option<String>,
    serial: Option<String>,
    access_code: Option<String>,
    cert_sha256: Option<String>,
    ca_file: Option<String>,
    /// The certificate was read from the printer, accepted or not.
    read_certificate: bool,
    profile: Option<String>,
    nozzle_diameter: Option<f64>,
    storage: Option<String>,
    slug: Option<String>,
    slicer: Option<&'static str>,
    /// The existing file's slicer table that `--add` names in the printer.
    slicer_table: Option<String>,
    profiles: Option<[String; 3]>,
    id: String,
    name: String,
    model: String,
}

struct Session<'a> {
    ask: Option<&'a mut dyn Ask>,
}

fn missing(flag: &str) -> String {
    format!("Missing --{flag}. Without a terminal, give every answer as a flag.")
}

impl Session<'_> {
    fn say(&mut self, text: &str) -> Result<(), String> {
        match self.ask.as_deref_mut() {
            Some(ask) => ask.say(text),
            None => Ok(()),
        }
    }

    fn required(
        &mut self,
        given: Option<&String>,
        flag: &str,
        prompt: &str,
        default: Option<&str>,
    ) -> Result<String, String> {
        if let Some(value) = given {
            return Ok(value.clone());
        }
        let Some(ask) = self.ask.as_deref_mut() else {
            return default.map(str::to_owned).ok_or_else(|| missing(flag));
        };
        let shown = match default {
            Some(default) => format!("{prompt} [{default}]: "),
            None => format!("{prompt}: "),
        };
        loop {
            let answer = ask.line(&shown)?;
            if !answer.is_empty() {
                return Ok(answer);
            }
            if let Some(default) = default {
                return Ok(default.to_owned());
            }
        }
    }

    fn optional(&mut self, given: Option<&String>, prompt: &str) -> Result<Option<String>, String> {
        if let Some(value) = given {
            return Ok(Some(value.clone()));
        }
        let Some(ask) = self.ask.as_deref_mut() else {
            return Ok(None);
        };
        let answer = ask.line(&format!("{prompt}: "))?;
        Ok(Some(answer).filter(|a| !a.is_empty()))
    }

    fn secret(
        &mut self,
        given: Option<&String>,
        flag: &str,
        prompt: &str,
        required: bool,
    ) -> Result<Option<String>, String> {
        if let Some(value) = given {
            return Ok(Some(value.clone()));
        }
        let Some(ask) = self.ask.as_deref_mut() else {
            return if required {
                Err(missing(flag))
            } else {
                Ok(None)
            };
        };
        loop {
            let answer = ask.secret(&format!("{prompt}: "))?;
            if !answer.is_empty() || !required {
                return Ok(Some(answer).filter(|a| !a.is_empty()));
            }
        }
    }

    /// A yes or no question; an empty answer is no.
    fn yes(&mut self, prompt: &str) -> Result<bool, String> {
        let Some(ask) = self.ask.as_deref_mut() else {
            return Ok(false);
        };
        loop {
            let answer = ask.line(&format!("{prompt} (yes or no) [no]: "))?;
            match answer.to_ascii_lowercase().as_str() {
                "y" | "yes" => return Ok(true),
                "" | "n" | "no" => return Ok(false),
                _ => ask.say("Type yes or no.")?,
            }
        }
    }

    /// A numbered choice; answers are a number or one of the names.
    fn choose(
        &mut self,
        prompt: &str,
        names: &[&'static str],
        default: Option<usize>,
    ) -> Result<&'static str, String> {
        let Some(ask) = self.ask.as_deref_mut() else {
            return Err("Cannot ask without a terminal.".into());
        };
        let shown = match default.and_then(|d| names.get(d)) {
            Some(name) => format!("{prompt} [{name}]: "),
            None => format!("{prompt}: "),
        };
        loop {
            let answer = ask.line(&shown)?.to_ascii_lowercase();
            let picked = if answer.is_empty() {
                default
            } else {
                answer
                    .parse::<usize>()
                    .ok()
                    .and_then(|n| n.checked_sub(1))
                    .or_else(|| names.iter().position(|n| *n == answer))
            };
            if let Some(name) = picked.and_then(|i| names.get(i)) {
                return Ok(name);
            }
            ask.say(&format!(
                "Choose a number from 1 to {}, or type the name.",
                names.len()
            ))?;
        }
    }
}

fn kind_by_name(name: &str) -> Result<&'static Kind, String> {
    KINDS.iter().find(|k| k.name == name).ok_or_else(|| {
        let names: Vec<_> = KINDS.iter().map(|k| k.name).collect();
        format!("Set --kind to one of: {}.", names.join(", "))
    })
}

/// Refuses flags that the chosen kind would not use, so a script finds its mistake.
fn check_flags(flags: &Flags, kind: &Kind) -> Result<(), String> {
    let name = kind.name;
    if flags.url.is_some() && kind.address != Address::Url {
        return Err(match kind.address {
            Address::Host => format!("Use --host, not --url, for {name} printers."),
            _ => format!("--url does not apply to {name} printers."),
        });
    }
    if flags.host.is_some() && kind.address != Address::Host {
        return Err(match kind.address {
            Address::Url => format!("Use --url, not --host, for {name} printers."),
            _ => format!("--host does not apply to {name} printers."),
        });
    }
    let slices = kind.slicing != Slicing::None;
    let unused = [
        (
            "port",
            flags.port.is_some() && kind.address != Address::Host,
        ),
        (
            "api-key",
            flags.api_key.is_some()
                && !matches!(
                    name,
                    "prusalink" | "octoprint" | "moonraker" | "snapmaker-u1" | "repetier"
                ),
        ),
        ("storage", flags.storage.is_some() && name != "prusalink"),
        ("username", flags.username.is_some() && name != "prusalink"),
        (
            "password",
            flags.password.is_some() && !matches!(name, "prusalink" | "duet" | "duet-sbc"),
        ),
        ("serial", flags.serial.is_some() && name != "bambu"),
        (
            "access-code",
            flags.access_code.is_some() && name != "bambu",
        ),
        (
            "cert-sha256",
            flags.cert_sha256.is_some() && name != "bambu",
        ),
        (
            "read-certificate",
            flags.read_certificate && name != "bambu",
        ),
        (
            "accept-certificate",
            flags.accept_certificate.is_some() && name != "bambu",
        ),
        ("ca-file", flags.ca_file.is_some() && name != "bambu"),
        ("profile", flags.profile.is_some() && name != "elegoo-sdcp"),
        (
            "nozzle-diameter",
            flags.nozzle_diameter.is_some()
                && !matches!(name, "prusalink" | "duet" | "duet-sbc" | "repetier"),
        ),
        ("slug", flags.slug.is_some() && name != "repetier"),
        ("slicer", flags.slicer.is_some() && !slices),
        (
            "printer-profile",
            flags.printer_profile.is_some() && !slices,
        ),
        ("print-profile", flags.print_profile.is_some() && !slices),
        (
            "filament-profile",
            flags.filament_profile.is_some() && !slices,
        ),
    ];
    if let Some((flag, _)) = unused.iter().find(|(_, unused)| *unused) {
        return Err(format!("--{flag} does not apply to {name} printers."));
    }
    if name == "prusalink" && flags.api_key.is_some() && flags.username.is_some() {
        return Err("Use either --api-key or --username and --password, not both.".into());
    }
    if flags.cert_sha256.is_some() && flags.ca_file.is_some() {
        return Err("Use either --cert-sha256 or --ca-file, not both.".into());
    }
    if flags.read_certificate && (flags.cert_sha256.is_some() || flags.ca_file.is_some()) {
        return Err(
            "Use only one of --read-certificate, --cert-sha256, and --ca-file. Nothing was written."
                .into(),
        );
    }
    if let Some(accepted) = &flags.accept_certificate {
        if !flags.read_certificate {
            return Err("Use --accept-certificate together with --read-certificate. To trust a fingerprint without contacting the printer, use --cert-sha256. Nothing was written.".into());
        }
        if accepted.len() != 64 || !accepted.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("Set --accept-certificate to the certificate's 64 hexadecimal SHA-256 digits. Nothing was written.".into());
        }
    }
    Ok(())
}

/// Gathers answers from flags and, when `ask` is given, questions; returns checked config text.
pub fn build(flags: &Flags, ask: Option<&mut dyn Ask>) -> Result<Setup, String> {
    build_onto(flags, ask, None, &read_certificate)
}

/// `build`, or with `existing` the same file with one printer appended.
fn build_onto(
    flags: &Flags,
    ask: Option<&mut dyn Ask>,
    existing: Option<&Existing>,
    read: ReadCertificate<'_>,
) -> Result<Setup, String> {
    let mut session = Session { ask };
    let kind = match &flags.kind {
        Some(name) => kind_by_name(&name.to_ascii_lowercase())?,
        None if session.ask.is_none() => return Err(missing("kind")),
        None => {
            session.say("Printer types:")?;
            for (i, kind) in KINDS.iter().enumerate() {
                session.say(&format!("{:>3}. {:<13} {}", i + 1, kind.name, kind.about))?;
            }
            let names: Vec<_> = KINDS.iter().map(|k| k.name).collect();
            kind_by_name(session.choose("Printer type (number or name)", &names, None)?)?
        }
    };
    check_flags(flags, kind)?;
    if let Some(existing) = existing {
        existing.check_kind(kind)?;
    }
    let mut answers = Answers {
        port: flags.port,
        ..Answers::default()
    };
    if kind.name == "elegoo-sdcp" {
        answers.profile = Some(match &flags.profile {
            Some(profile) if matches!(profile.as_str(), "centauri" | "resin") => profile.clone(),
            Some(_) => return Err("Set --profile to centauri or resin.".into()),
            None if session.ask.is_none() => return Err(missing("profile")),
            None => {
                session.say("  1. centauri  Elegoo Centauri Carbon")?;
                session.say("  2. resin     Elegoo resin printers")?;
                session
                    .choose(
                        "Elegoo printer (number or name)",
                        &["centauri", "resin"],
                        None,
                    )?
                    .to_owned()
            }
        });
    }
    match kind.address {
        Address::Url => {
            let url = session.required(
                flags.url.as_ref(),
                "url",
                "Printer address, such as http://192.168.1.30",
                None,
            )?;
            answers.url = Some(if url.contains("://") {
                url
            } else {
                format!("http://{url}")
            });
        }
        Address::Host => {
            answers.host = Some(session.required(
                flags.host.as_ref(),
                "host",
                "Printer IP address or hostname, such as 192.168.1.30",
                None,
            )?);
        }
        Address::None => {}
    }
    secrets(flags, kind, &mut session, &mut answers)?;
    let accepted = if kind.name == "bambu" {
        certificate(flags, &mut session, &mut answers, existing.is_some(), read)?
    } else {
        None
    };
    let needs_trust =
        kind.name == "bambu" && answers.cert_sha256.is_none() && answers.ca_file.is_none();
    if needs_trust && existing.is_some() {
        return Err("Adding a Bambu printer without a trusted certificate is not supported yet, because other commands could not load the file. Run init --add --read-certificate to read it from the printer, or give --cert-sha256 or --ca-file. Nothing was written.".into());
    }
    if kind.name == "repetier" {
        answers.slug = Some(session.required(
            flags.slug.as_ref(),
            "slug",
            "Repetier-Server printer slug, shown in the server's printer settings",
            None,
        )?);
    }
    if matches!(kind.name, "duet" | "duet-sbc" | "repetier") {
        answers.nozzle_diameter = Some(nozzle(flags, &mut session)?);
    }
    if kind.name == "prusalink" {
        answers.storage = session.optional(
            flags.storage.as_ref(),
            "Storage path name (leave empty for automatic selection)",
        )?;
        let given = flags.nozzle_diameter.map(|d| d.to_string());
        if let Some(value) = session.optional(
            given.as_ref(),
            "Installed nozzle diameter in mm (leave empty if reported by the printer)",
        )? {
            let nozzle_flags = Flags {
                nozzle_diameter: Some(
                    value
                        .parse()
                        .map_err(|_| "Set a numeric nozzle diameter in millimetres.")?,
                ),
                ..Flags::default()
            };
            answers.nozzle_diameter = Some(nozzle(&nozzle_flags, &mut session)?);
        }
    }
    let default_name = if kind.name == "simulated" {
        "Workbench demo"
    } else {
        kind.model
    };
    let default_name = match existing {
        Some(existing) => existing.free_name(default_name),
        None => default_name.to_owned(),
    };
    answers.name = session.required(
        flags.name.as_ref(),
        "name",
        "Printer name, shown in lists",
        Some(&default_name),
    )?;
    if existing.is_some_and(|e| e.has_name(&answers.name)) {
        return Err("The file already has a printer with that name. Run init --add again with another name (--name). Nothing was written.".into());
    }
    let mut default_id = slug(&answers.name);
    if let Some(existing) = existing {
        default_id = existing.free_id(&default_id);
    }
    answers.id = session.required(
        flags.id.as_ref(),
        "id",
        "Printer id, used in commands",
        Some(&default_id),
    )?;
    if existing.is_some_and(|e| e.has_id(&answers.id)) {
        return Err("The file already has a printer with that id. Run init --add again with another id (--id). Nothing was written.".into());
    }
    answers.model = session.required(
        flags.model.as_ref(),
        "model",
        "Printer model",
        Some(kind.model),
    )?;
    if kind.slicing != Slicing::None {
        slicing(flags, kind, &mut session, &mut answers, existing)?;
    }
    let text = match existing {
        Some(existing) => {
            let mut block = Text(String::new());
            printer_table(&mut block, kind, &answers);
            let text = append(&existing.text, &block.0);
            if text.parse::<toml::Table>().is_err() {
                return Err("A [[printers]] table cannot be added to this file, which lists printers as printers = [...]. Rewrite that list as [[printers]] tables, then run init --add again. Nothing was written.".into());
            }
            text
        }
        None => render(kind, &answers),
    };
    let enrollment = needs_trust.then_some(answers.id.as_str());
    crate::config::Config::from_text(&text, enrollment)
        .map_err(|err| format!("{err} No file was written."))?;
    if let Some(printer) = &accepted {
        // Answering the other questions takes time, so check that the same printer still answers.
        let now = read(printer).map_err(|err| unread(&err, existing.is_some()))?;
        if Some(&now.cert_sha256) != answers.cert_sha256.as_ref() {
            return Err(format!(
                "The certificate changed after it was accepted; its SHA-256 is now {}. Nothing was written. Check that the address belongs to this printer only, then run init again.",
                now.cert_sha256
            ));
        }
    }
    Ok(Setup {
        text,
        kind: kind.name,
        id: answers.id,
        name: answers.name,
        needs_trust,
        read_certificate: answers.read_certificate,
    })
}

/// What to do when the certificate could not be read.
fn unread(err: &str, adding: bool) -> String {
    let next = if adding {
        "Then run init --add --read-certificate again."
    } else {
        "Then run init --read-certificate again. Or run init without it, and read the certificate later with dutchman-print fingerprint <id>."
    };
    format!(
        "{err} Nothing was written. Check that the printer is on, in LAN mode, and on this network, and that its address and port are right. {next}"
    )
}

/// Settles a Bambu printer's trust. Contacts the printer only with --read-certificate or after a
/// yes, and then returns what to read again before writing, if the certificate was accepted.
fn certificate(
    flags: &Flags,
    session: &mut Session<'_>,
    answers: &mut Answers,
    adding: bool,
    read: ReadCertificate<'_>,
) -> Result<Option<crate::config::Printer>, String> {
    if answers.ca_file.is_some() {
        return Ok(None);
    }
    if !flags.read_certificate {
        answers.cert_sha256 = session.optional(
            flags.cert_sha256.as_ref(),
            "Certificate SHA-256 fingerprint, if you already checked it (leave empty if not)",
        )?;
        if answers.cert_sha256.is_some() || session.ask.is_none() {
            return Ok(None);
        }
        session.say("init can read the certificate from the printer now. That contacts the printer, but sends no access code. Or read it later with fingerprint.")?;
        if !session.yes("Read the certificate now?")? {
            return Ok(None);
        }
    }
    let printer = crate::config::Printer {
        kind: Some("bambu".into()),
        host: answers.host.clone(),
        port: answers.port,
        serial: answers.serial.clone(),
        access_code: answers.access_code.clone(),
        ..Default::default()
    };
    crate::bambu::validate_enrollment(&printer, true)
        .map_err(|err| format!("{err} Nothing was written."))?;
    let seen = read(&printer).map_err(|err| unread(&err, adding))?;
    answers.read_certificate = true;
    let report = format!(
        "{}\nAccepting it trusts whatever answered at the address you gave, so compare it first. If you accept it here, init writes cert_sha256 for you.",
        seen.text()
    );
    match &flags.accept_certificate {
        Some(accepted) if accepted.eq_ignore_ascii_case(&seen.cert_sha256) => {
            session.say(&report)?;
        }
        Some(_) => {
            return Err(format!(
                "The printer's certificate does not match --accept-certificate. Nothing was written. It has:\n{report}"
            ))
        }
        None if session.ask.is_none() => {
            return Err(format!(
                "Without a terminal, --read-certificate also needs --accept-certificate. Nothing was written. The printer's certificate has:\n{report}\nThen run the same command again with --accept-certificate and that SHA-256."
            ))
        }
        None => {
            session.say(&report)?;
            if !session.yes("Trust this certificate?")? {
                if adding {
                    return Err("The certificate was not accepted. Nothing was written. Compare it, then run init --add --read-certificate again.".into());
                }
                session.say("Not accepted. The file will leave out cert_sha256 until you add it.")?;
                return Ok(None);
            }
        }
    }
    answers.cert_sha256 = Some(seen.cert_sha256);
    Ok(Some(printer))
}

/// Fills in the one secret this printer kind uses. Messages never repeat what was read.
fn secret_from(flags: &mut Flags, input: impl std::io::Read) -> Result<(), String> {
    let kind = kind_by_name(
        &flags
            .kind
            .as_deref()
            .ok_or_else(|| missing("kind"))?
            .to_ascii_lowercase(),
    )?;
    let (secret, flag) = match kind.name {
        "prusalink" if flags.username.is_some() => (&mut flags.password, "password"),
        "prusalink" | "octoprint" | "moonraker" | "snapmaker-u1" | "repetier" => {
            (&mut flags.api_key, "api-key")
        }
        "duet" | "duet-sbc" => (&mut flags.password, "password"),
        "bambu" => (&mut flags.access_code, "access-code"),
        name => {
            return Err(format!(
                "A {name} printer needs no key, password, or access code. Leave out --secret-stdin. Nothing was written."
            ))
        }
    };
    if secret.is_some() {
        return Err(format!(
            "Use either --{flag} or --secret-stdin, not both. Nothing was written."
        ));
    }
    let mut bytes = Vec::new();
    // Two more bytes for a line ending.
    input
        .take(MAX_ANSWER + 3)
        .read_to_end(&mut bytes)
        .map_err(|_| "Cannot read the secret from standard input. Nothing was written.")?;
    let text = std::str::from_utf8(&bytes)
        .map_err(|_| "The secret on standard input is not plain text. Nothing was written.")?;
    let line = text.strip_suffix('\n').unwrap_or(text);
    let line = line.strip_suffix('\r').unwrap_or(line);
    if line.is_empty() {
        return Err(
            "Standard input held no secret. Pipe it into init --secret-stdin. Nothing was written."
                .into(),
        );
    }
    if line.len() as u64 > MAX_ANSWER {
        return Err(format!(
            "The secret on standard input is longer than {MAX_ANSWER} bytes. Nothing was written."
        ));
    }
    if line.contains(['\n', '\r']) {
        return Err("Standard input held more than one line. Pipe only the secret into init --secret-stdin. Nothing was written.".into());
    }
    *secret = Some(line.to_owned());
    Ok(())
}

fn secrets(
    flags: &Flags,
    kind: &Kind,
    session: &mut Session<'_>,
    answers: &mut Answers,
) -> Result<(), String> {
    match kind.name {
        "prusalink" => {
            if flags.username.is_some() || flags.password.is_some() {
                answers.username = Some(session.required(
                    flags.username.as_ref(),
                    "username",
                    "PrusaLink username",
                    None,
                )?);
                answers.password =
                    session.secret(flags.password.as_ref(), "password", "Password", true)?;
                return Ok(());
            }
            if session.ask.is_none() && flags.api_key.is_none() {
                return Err(
                    "Missing --api-key (or --username and --password). Without a terminal, give every answer as a flag."
                        .into(),
                );
            }
            session
                .say("Find the API key on the printer. On MINI: Settings > Network > PrusaLink.")?;
            answers.api_key = session.secret(
                flags.api_key.as_ref(),
                "api-key",
                "PrusaLink API key (leave empty to use a username and password)",
                false,
            )?;
            if answers.api_key.is_none() {
                answers.username =
                    Some(session.required(None, "username", "PrusaLink username", None)?);
                answers.password = session.secret(None, "password", "Password", true)?;
            }
        }
        "octoprint" => {
            session.say("Create an API key in OctoPrint under Settings > Application Keys.")?;
            answers.api_key =
                session.secret(flags.api_key.as_ref(), "api-key", "OctoPrint API key", true)?;
        }
        "moonraker" | "snapmaker-u1" => {
            answers.api_key = session.secret(
                flags.api_key.as_ref(),
                "api-key",
                "Moonraker API key (leave empty if Moonraker trusts this computer)",
                false,
            )?;
        }
        "repetier" => {
            answers.api_key = session.secret(
                flags.api_key.as_ref(),
                "api-key",
                "Repetier-Server API key",
                true,
            )?;
        }
        "duet" | "duet-sbc" => {
            answers.password = session.secret(
                flags.password.as_ref(),
                "password",
                "Machine password set with M551 (leave empty if none is set)",
                false,
            )?;
        }
        "bambu" => {
            session.say("Turn on LAN mode on the printer first. The serial is on its label or device information screen.")?;
            answers.serial = Some(session.required(
                flags.serial.as_ref(),
                "serial",
                "Printer serial number",
                None,
            )?);
            answers.access_code = session.secret(
                flags.access_code.as_ref(),
                "access-code",
                "LAN access code, from the printer's network settings",
                true,
            )?;
            answers.ca_file = match &flags.ca_file {
                Some(path) => Some(
                    path.to_str()
                        .ok_or("Use a --ca-file path made of plain text.")?
                        .to_owned(),
                ),
                None => None,
            };
        }
        _ => {}
    }
    Ok(())
}

fn nozzle(flags: &Flags, session: &mut Session<'_>) -> Result<f64, String> {
    const RANGE: &str = "Set the nozzle diameter in millimetres, greater than 0 and at most 10.";
    let fits = |d: f64| d.is_finite() && d > 0.0 && d <= 10.0;
    if let Some(diameter) = flags.nozzle_diameter {
        return if fits(diameter) {
            Ok(diameter)
        } else {
            Err(RANGE.into())
        };
    }
    loop {
        let answer = session.required(
            None,
            "nozzle-diameter",
            "Installed nozzle diameter in millimetres, such as 0.4",
            None,
        )?;
        match answer.parse::<f64>() {
            Ok(diameter) if fits(diameter) => return Ok(diameter),
            _ => session.say(RANGE)?,
        }
    }
}

fn slicing(
    flags: &Flags,
    kind: &Kind,
    session: &mut Session<'_>,
    answers: &mut Answers,
    existing: Option<&Existing>,
) -> Result<(), String> {
    // With a file to add to, offer the slicer it already has.
    let usual = match existing {
        Some(e) if e.has_slicer("orcaslicer") && !e.has_slicer("prusaslicer") => "orcaslicer",
        _ => "prusaslicer",
    };
    let fixed = match kind.slicing {
        Slicing::Prusa => Some("prusaslicer"),
        Slicing::Orca => Some("orcaslicer"),
        _ => None,
    };
    let slicer = match (fixed, flags.slicer.as_deref().map(str::to_ascii_lowercase)) {
        (_, Some(s)) if !matches!(s.as_str(), "prusaslicer" | "orcaslicer") => {
            return Err("Set --slicer to prusaslicer or orcaslicer.".into())
        }
        (Some(fixed), Some(s)) if s != fixed => {
            return Err(format!(
                "{} printers need {fixed}. Leave out --slicer or set it to {fixed}.",
                kind.name
            ))
        }
        (Some(fixed), _) => {
            session.say(&format!(
                "This printer slices with {}.",
                slicer_title(fixed)
            ))?;
            fixed
        }
        (None, Some(s)) if s == "orcaslicer" => "orcaslicer",
        (None, Some(_)) => "prusaslicer",
        (None, None) if session.ask.is_none() => usual,
        (None, None) => {
            session.say("  1. prusaslicer  PrusaSlicer")?;
            session.say("  2. orcaslicer   OrcaSlicer")?;
            session.choose(
                "Installed slicer (number or name)",
                &["prusaslicer", "orcaslicer"],
                Some(usize::from(usual == "orcaslicer")),
            )?
        }
    };
    answers.slicer = Some(slicer);
    if let Some(existing) = existing {
        answers.slicer_table = existing.slicer_table(slicer, session)?;
    }
    let defaults = profile_defaults(slicer);
    session.say(&format!(
        "Enter the exact preset names from {}. {}",
        slicer_title(slicer),
        profile_place(slicer)
    ))?;
    let [printer, print, filament] = defaults;
    answers.profiles = Some([
        session.required(
            flags.printer_profile.as_ref(),
            "printer-profile",
            "Printer preset",
            Some(printer),
        )?,
        session.required(
            flags.print_profile.as_ref(),
            "print-profile",
            "Print preset",
            Some(print),
        )?,
        session.required(
            flags.filament_profile.as_ref(),
            "filament-profile",
            "Filament preset",
            Some(filament),
        )?,
    ]);
    Ok(())
}

fn slicer_title(kind: &str) -> &'static str {
    if kind == "orcaslicer" {
        "OrcaSlicer"
    } else {
        "PrusaSlicer"
    }
}

fn profile_place(kind: &str) -> &'static str {
    if kind == "orcaslicer" {
        "They are the names in its printer, process, and filament preset lists."
    } else {
        "They are the names in the Printer, Print settings, and Filament lists on its Plater tab."
    }
}

fn profile_defaults(kind: &str) -> [&'static str; 3] {
    if kind == "orcaslicer" {
        [
            "Bambu Lab A1 0.4 nozzle",
            "0.20mm Standard @BBL A1",
            "Generic PLA @BBL A1",
        ]
    } else {
        [
            "Original Prusa MINI & MINI+",
            "0.20mm QUALITY @MINI",
            "Generic PLA @MINI",
        ]
    }
}

/// An id from a name: lower-case letters and digits joined by hyphens.
fn slug(name: &str) -> String {
    let mut id = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            id.push(c.to_ascii_lowercase());
        } else if !id.is_empty() && !id.ends_with('-') {
            id.push('-');
        }
        if id.len() >= 64 {
            break;
        }
    }
    let id = id.trim_end_matches('-');
    if id.is_empty() {
        "printer".into()
    } else {
        id.into()
    }
}

/// A TOML basic string.
fn quote(value: &str) -> String {
    let mut out = String::from("\"");
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            c if c.is_control() => out.push_str(&format!("\\u{:04X}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

struct Text(String);

impl Text {
    fn comment(&mut self, lines: &str) {
        for line in lines.lines() {
            self.0.push_str("# ");
            self.0.push_str(line);
            self.0.push('\n');
        }
    }
    fn line(&mut self, line: &str) {
        self.0.push_str(line);
        self.0.push('\n');
    }
    fn string(&mut self, key: &str, value: &str) {
        self.line(&format!("{key} = {}", quote(value)));
    }
    fn maybe(&mut self, key: &str, value: Option<&String>, example: &str) {
        match value {
            Some(value) => self.string(key, value),
            None => self.line(&format!("# {key} = {}", quote(example))),
        }
    }
}

fn render(kind: &Kind, a: &Answers) -> String {
    let mut t = Text(String::new());
    t.comment(
        "Dutchman Print config, written by dutchman-print init.\n\
         Keep this file private: it can hold printer passwords and keys.\n\
         docs/print.md describes every field. Repeat [[printers]] to add more printers.",
    );
    t.line("");
    t.line("[backend]");
    if kind.name == "simulated" {
        t.comment("\"simulated\" is a built-in demo: it contacts no printer and needs no slicer.");
        t.string("kind", "simulated");
    } else {
        t.comment("\"printers\" talks to the real printers listed below.");
        t.string("kind", "printers");
    }
    if let Some(slicer) = a.slicer {
        let title = slicer_title(slicer);
        let program = if slicer == "orcaslicer" {
            "orca-slicer"
        } else {
            "prusa-slicer"
        };
        t.line("");
        t.comment(&format!(
            "The slicer that prepares jobs. Install {title} separately and set up\n\
             your printer in it first."
        ));
        t.line("[slicer]");
        t.string("kind", slicer);
        t.comment(
            "Print looks for the slicer on PATH and in the usual install folders. Set path\n\
             to the executable when it is somewhere else, such as an AppImage.",
        );
        t.line(&format!(
            "# path = {}",
            quote(&format!("/path/to/{program}"))
        ));
        t.comment("Set datadir only to use a slicer data folder other than its usual one.");
        t.line(&format!(
            "# datadir = {}",
            quote(&format!("/path/to/{title}"))
        ));
        t.comment("Longest time one slice may take, in seconds (1 to 86400).");
        t.line("timeout_seconds = 600");
    }
    t.line("");
    printer_table(&mut t, kind, a);
    t.0
}

fn printer_table(t: &mut Text, kind: &Kind, a: &Answers) {
    t.line("[[printers]]");
    if kind.name != "simulated" {
        t.comment(kind.about);
        t.string("kind", kind.name);
    }
    if let Some(name) = &a.slicer_table {
        t.comment("The [slicers.<name>] table that slices for this printer.");
        t.string("slicer", name);
    }
    t.comment("Short id for commands, such as dutchman-print pause <id>. Use letters,\ndigits, hyphens, and underscores.");
    t.string("id", &a.id);
    t.comment("Name shown in printer lists and in SolidCraft.");
    t.string("name", &a.name);
    t.comment("Printer model, as free text.");
    t.string("model", &a.model);
    printer_fields(t, kind, a);
    if let (Some(slicer), Some([printer, print, filament])) = (a.slicer, &a.profiles) {
        t.comment(&format!(
            "Slicer presets, by their exact names in {}.\n{}\n\
             System presets and presets you saved both work. Change these examples to the\n\
             presets set up for this printer's model, nozzle, material, and plate.",
            slicer_title(slicer),
            profile_place(slicer)
        ));
        t.string("printer_profile", printer);
        t.string("print_profile", print);
        t.string("filament_profile", filament);
    }
}

fn printer_fields(t: &mut Text, kind: &Kind, a: &Answers) {
    let url = a.url.as_deref().unwrap_or_default();
    let host = a.host.as_deref().unwrap_or_default();
    match kind.name {
        "prusalink" => {
            t.comment(
                "The printer's local address as http://host or http://host:port, without a path.\n\
                 Find its IP address in the printer's network settings.",
            );
            t.string("url", url);
            t.comment(
                "Storage path name from /api/v1/storage; omit to select the only writable storage.",
            );
            if let Some(storage) = &a.storage {
                t.string("storage", storage);
            }
            t.comment("Installed nozzle in mm, required when PrusaLink does not report it (such as on a Pi).");
            if let Some(diameter) = a.nozzle_diameter {
                t.line(&format!("nozzle_diameter = {diameter:?}"));
            }
            if a.api_key.is_some() {
                t.comment(
                    "PrusaLink API key. On MINI: Settings > Network > PrusaLink > Current API Key.\n\
                     Pi-hosted PrusaLink 0.7.0 and later shows it in Prusa Connect's Settings.",
                );
                t.maybe("api_key", a.api_key.as_ref(), "");
            } else {
                t.comment(
                    "PrusaLink login, sent with HTTP Digest. MK4 and XL use the username \"maker\"\n\
                     and the API key as the password. Pi setups use their own username and password.",
                );
                t.maybe("username", a.username.as_ref(), "maker");
                t.maybe("password", a.password.as_ref(), "");
            }
        }
        "octoprint" => {
            t.comment("OctoPrint's address: http or https, with its base path if it has one.");
            t.string("url", url);
            t.comment(
                "OctoPrint API key: an application key from Settings > Application Keys, or the\n\
                 personal key in your user settings. It needs status, upload, and print permissions.",
            );
            t.maybe("api_key", a.api_key.as_ref(), "");
        }
        "moonraker" | "snapmaker-u1" => {
            t.comment(
                "Moonraker's address, such as http://printer.local:7125, with its base path when\n\
                 it sits behind a proxy.",
            );
            t.string("url", url);
            t.comment(
                "Moonraker API key, from your interface's authorization settings. Leave it out\n\
                 only when Moonraker trusts this computer.",
            );
            t.maybe("api_key", a.api_key.as_ref(), "YOUR_MOONRAKER_KEY");
            t.comment("Set true only after checking that this printer's pause and resume macros\nbehave safely.");
            t.line("resume_commissioned = false");
        }
        "repetier" => {
            t.comment("Repetier-Server's address, such as http://repetier.local:3344.");
            t.string("url", url);
            t.comment(
                "API key from Repetier-Server's user settings, with print, add and delete rights.\n\
                 It is sent only in a request header.",
            );
            t.maybe("api_key", a.api_key.as_ref(), "YOUR_REPETIER_KEY");
            t.comment("The printer's slug, shown in the server's printer settings.");
            t.maybe("slug", a.slug.as_ref(), "");
            t.comment(
                "Installed nozzle diameter in millimetres. The server does not report it, so check\n\
                 the nozzle itself and change this when you change the nozzle.",
            );
            t.line(&format!(
                "nozzle_diameter = {:?}",
                a.nozzle_diameter.unwrap_or_default()
            ));
            t.comment(
                "Turn off \"Autostart next job\" in the server's printer settings: Stop cannot name\n\
                 a job, so a job the server starts by itself at that moment would be stopped.",
            );
        }
        "duet" | "duet-sbc" => {
            t.comment("The Duet board's address, such as http://duet.local.");
            t.string("url", url);
            t.comment("Machine password set with M551. Leave it out when none is set.");
            t.maybe("password", a.password.as_ref(), "YOUR_MACHINE_PASSWORD");
            t.comment(
                "Installed nozzle diameter in millimetres. The board does not report it, so check\n\
                 the nozzle itself and change this when you change the nozzle.",
            );
            t.line(&format!(
                "nozzle_diameter = {:?}",
                a.nozzle_diameter.unwrap_or_default()
            ));
        }
        "bambu" => {
            t.comment(
                "The printer's IP address or hostname, without a port. Turn on LAN mode first;\n\
                 newer firmware may also need Developer Mode.",
            );
            t.string("host", host);
            port_line(t, a, "8883", "Optional MQTT TLS port; defaults to 8883.");
            t.line("# ftps_port = 990 # Optional FTPS port for uploads; defaults to 990.");
            t.comment("Serial number from the printer's label or its device information screen.");
            t.maybe("serial", a.serial.as_ref(), "");
            t.comment("LAN access code from the printer's LAN or network settings.");
            t.maybe("access_code", a.access_code.as_ref(), "");
            t.comment(
                "Trust: set exactly one of cert_sha256 or ca_file. cert_sha256 is the SHA-256 of\n\
                 the printer's certificate, 64 hexadecimal digits. Read it with\n\
                 dutchman-print fingerprint <id>, then check it independently.",
            );
            t.maybe(
                "cert_sha256",
                a.cert_sha256.as_ref(),
                "64 hexadecimal digits",
            );
            t.maybe(
                "ca_file",
                a.ca_file.as_ref(),
                "/path/to/trusted-bambu-ca.pem",
            );
            t.comment(
                "Control is experimental and checked against simulated printers only. Leave this\n\
                 false to monitor; set it true only after confirming LAN or Developer Mode\n\
                 allows control.",
            );
            t.line("lan_control = false");
        }
        "elegoo-sdcp" => {
            t.comment(
                "Resin printers also accept Stop. Print never slices or sends jobs to this\n\
                 printer, so it needs no slicer.",
            );
            t.comment("\"centauri\" for the Centauri Carbon, \"resin\" for resin printers.");
            t.maybe("profile", a.profile.as_ref(), "centauri");
            t.comment("The printer's IP address or hostname, without a scheme or path.");
            t.string("host", host);
            port_line(
                t,
                a,
                "3030",
                "Optional; resin defaults to 3030, Centauri to 80.",
            );
            t.line("# mainboard_id = \"000000000001d354\" # Optional; refuse reports from any other mainboard.");
        }
        "snapmaker-2" => {
            t.comment(
                "Print never slices or sends jobs to this printer. The first status read asks\n\
                 you to approve the connection on the touchscreen.",
            );
            t.comment("The printer's IP address or hostname, without a scheme or path.");
            t.string("host", host);
            port_line(t, a, "8080", "Optional; defaults to 8080.");
        }
        "snapmaker-j1" => {
            t.comment(
                "Print reads installed modules and firmware, never print state. It never slices\n\
                 or sends jobs to this printer.",
            );
            t.comment("The printer's IP address or hostname, without a scheme or path.");
            t.string("host", host);
            port_line(t, a, "8888", "Optional; defaults to 8888.");
        }
        _ => {}
    }
}

fn port_line(t: &mut Text, a: &Answers, default: &str, note: &str) {
    match a.port {
        Some(port) => t.line(&format!("port = {port} # {note}")),
        None => t.line(&format!("# port = {default} # {note}")),
    }
}

/// Writes `text` privately: a new file, or with `force` a replacement put in place whole.
pub fn write(path: &Path, text: &str, force: bool) -> Result<(), String> {
    let shown = path.display();
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        let mut folder = std::fs::DirBuilder::new();
        folder.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut folder, 0o700);
        folder
            .create(parent)
            .map_err(|err| format!("Cannot create the folder for {shown}: {err}"))?;
    }
    if !force {
        return write_new(path, text).map_err(|err| match err.kind() {
            std::io::ErrorKind::AlreadyExists => {
                format!("{shown} already exists. Use --force to replace it.")
            }
            _ => format!("Cannot write {shown}: {err}"),
        });
    }
    if std::fs::metadata(path).is_ok_and(|m| m.is_dir()) {
        return Err(format!("{shown} is a folder. Choose a file with --output."));
    }
    Pending::create(&staged_path(path), text)
        .and_then(|pending| pending.rename(path))
        .map_err(|err| format!("Cannot write {shown}: {err}"))
}

fn staged_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".init-{}", std::process::id()));
    path.with_file_name(name)
}

fn write_new(path: &Path, text: &str) -> std::io::Result<()> {
    Pending::create(path, text).map(Pending::keep)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn terminal_tty_child() {
        let Ok(case) = std::env::var("PRINT_INIT_TTY_CASE") else {
            return;
        };
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            let mut terminal = Terminal::new();
            assert_eq!(terminal.secret("Secret: ").unwrap(), "synthetic-answer");
            // The signals that end the program never get this far.
            assert!(
                matches!(
                    case.as_str(),
                    "answer" | "stop" | "continued" | "ctrl-z-without-job-control"
                ),
                "{case}"
            );
        });
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn terminal_hides_secrets_and_restores_echo_on_answer_and_interrupt() {
        let output = std::process::Command::new("python3")
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/helpers/terminal_probe.py"
            ))
            .arg(std::env::current_exe().unwrap())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    /// Answers every question of any kind. Hidden answers are marked, so that a secret asked
    /// any other way shows in the file.
    struct Marked {
        /// Leave the first hidden question empty, to reach the other way in, where one exists.
        skip_first: bool,
        hidden: usize,
    }

    impl Ask for Marked {
        fn say(&mut self, _: &str) -> Result<(), String> {
            Ok(())
        }

        fn line(&mut self, prompt: &str) -> Result<String, String> {
            let answer = if prompt.ends_with("]: ") || prompt.contains("leave empty") {
                ""
            } else if prompt.starts_with("Printer address") {
                "http://127.0.0.1:9"
            } else if prompt.starts_with("Printer IP address") {
                "127.0.0.1"
            } else if prompt.starts_with("Installed nozzle") {
                "0.4"
            } else if prompt.starts_with("Elegoo printer") {
                "1"
            } else {
                "shown"
            };
            Ok(answer.into())
        }

        fn secret(&mut self, _: &str) -> Result<String, String> {
            self.hidden += 1;
            assert!(self.hidden < 10, "a hidden question keeps repeating");
            if self.skip_first && self.hidden == 1 {
                return Ok(String::new());
            }
            Ok("hidden-answer".into())
        }
    }

    #[test]
    fn every_kind_asks_each_key_password_and_code_without_showing_it() {
        const SECRETS: [&str; 5] = ["key", "password", "code", "token", "secret"];
        for kind in &KINDS {
            let mut asked = std::collections::BTreeSet::new();
            for skip_first in [false, true] {
                let flags = Flags {
                    kind: Some(kind.name.into()),
                    ..Flags::default()
                };
                let mut ask = Marked {
                    skip_first,
                    hidden: 0,
                };
                let setup = build(&flags, Some(&mut ask)).unwrap();
                let file: toml::Table = setup.text.parse().unwrap();
                let printers = file.get("printers").and_then(|p| p.as_array()).unwrap();
                for (key, value) in printers[0].as_table().unwrap() {
                    if SECRETS.iter().any(|word| key.contains(word)) {
                        // An example value stands in when nothing was typed.
                        assert_eq!(
                            value.as_str(),
                            Some("hidden-answer"),
                            "{}: {key}",
                            kind.name
                        );
                        asked.insert(key.clone());
                    }
                }
            }
            // Every secret flag the kind takes must also be a hidden question.
            let given = Some("synthetic".to_owned());
            for (key, flags) in [
                (
                    "api_key",
                    Flags {
                        api_key: given.clone(),
                        ..Flags::default()
                    },
                ),
                (
                    "password",
                    Flags {
                        password: given.clone(),
                        ..Flags::default()
                    },
                ),
                (
                    "access_code",
                    Flags {
                        access_code: given.clone(),
                        ..Flags::default()
                    },
                ),
            ] {
                assert_eq!(
                    check_flags(&flags, kind).is_ok(),
                    asked.contains(key),
                    "{}: {key}",
                    kind.name
                );
            }
        }
    }

    #[test]
    fn replacing_keeps_a_staged_file_this_run_did_not_create() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        write_new(&path, "old").unwrap();
        let staged = staged_path(&path);
        std::fs::write(&staged, "someone else's").unwrap();
        assert!(write(&path, "new", true).is_err());
        assert_eq!(std::fs::read_to_string(&staged).unwrap(), "someone else's");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "old");
    }

    #[test]
    fn a_file_that_changed_since_it_was_read_is_not_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let original = "[backend]\nkind = \"simulated\"\n";
        write_new(&path, original).unwrap();
        let existing = Existing::read(&path).unwrap();
        let edited = "[backend]\nkind = \"simulated\"\n# edited\n";
        std::fs::write(&path, edited).unwrap();
        assert_eq!(
            existing.replace(&path, "replacement").unwrap_err(),
            format!(
                "{} changed while init was running, so it was not replaced. Run init --add again.",
                path.display()
            )
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), edited);
        assert!(!staged_path(&existing.target).exists());
    }

    // Exercise the real stdin/stderr adapter in an isolated test process, so
    // parallel tests never compete for process-wide standard input.
    #[test]
    fn terminal_pipe_child() {
        let Ok(case) = std::env::var("PRINT_INIT_PIPE_CASE") else {
            return;
        };
        let mut terminal = Terminal::default();
        match case.as_str() {
            "stderr" => assert_eq!(
                terminal.line("Name: ").unwrap_err(),
                "Cannot show the question."
            ),
            "answers" => {
                terminal.say("Question adapter ready.").unwrap();
                assert_eq!(terminal.line("Name: ").unwrap(), "Workbench");
                assert_eq!(terminal.secret("First secret: ").unwrap(), "first");
                assert_eq!(terminal.secret("Second secret: ").unwrap(), "second");
            }
            "eof" => assert_eq!(
                terminal.line("Name: ").unwrap_err(),
                "Stopped before every question was answered. No file was written."
            ),
            "long" => assert_eq!(
                terminal.line("Name: ").unwrap_err(),
                "That answer is too long. No file was written."
            ),
            "invalid" => assert_eq!(
                terminal.line("Name: ").unwrap_err(),
                "Cannot read your answer."
            ),
            _ => panic!("unknown pipe case"),
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn terminal_reports_failed_prompt_output() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "init::tests::terminal_pipe_child", "--nocapture"])
            .env("PRINT_INIT_PIPE_CASE", "stderr")
            .stdin(std::process::Stdio::null())
            .stderr(
                std::fs::OpenOptions::new()
                    .write(true)
                    .open("/dev/full")
                    .unwrap(),
            )
            .output()
            .unwrap();
        assert!(output.status.success());
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
    }

    #[test]
    fn terminal_reads_pipes_warns_once_and_refuses_bad_answers() {
        use std::process::{Command, Stdio};
        for (case, input) in [
            ("answers", b"  Workbench \r\nfirst\nsecond\n".to_vec()),
            ("eof", Vec::new()),
            ("long", vec![b'x'; MAX_ANSWER as usize + 1]),
            ("invalid", vec![0xff, b'\n']),
        ] {
            let mut child = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "init::tests::terminal_pipe_child", "--nocapture"])
                .env("PRINT_INIT_PIPE_CASE", case)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            child.stdin.take().unwrap().write_all(&input).unwrap();
            let output = child.wait_with_output().unwrap();
            assert!(
                output.status.success(),
                "{case}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
            if case == "answers" {
                let stderr = String::from_utf8(output.stderr).unwrap();
                assert!(stderr.contains("Question adapter ready.\nName: "));
                assert_eq!(
                    stderr
                        .matches("This terminal shows what you type, including secrets.")
                        .count(),
                    1
                );
                assert!(stderr.contains("including secrets.\nFirst secret: Second secret: "));
            }
        }
    }

    #[test]
    fn answers_choices_and_quoting_boundaries() {
        assert_eq!(finish_answer("\n").unwrap(), "");
        assert_eq!(
            finish_answer(&"x".repeat(MAX_ANSWER as usize))
                .unwrap()
                .len(),
            MAX_ANSWER as usize
        );
        assert_eq!(
            shell_path(Path::new("my configs/printer.toml")),
            "\"my configs/printer.toml\""
        );
        assert_eq!(quote("a\nb\tc\r"), "\"a\\nb\\tc\\r\"");
        let mut session = Session { ask: None };
        assert_eq!(
            session.choose("Choose", &["one"], None).unwrap_err(),
            "Cannot ask without a terminal."
        );
        let mut script = Script::new(&[""]);
        assert_eq!(
            Session {
                ask: Some(&mut script)
            }
            .choose("Choose", &["one", "two"], Some(1))
            .unwrap(),
            "two"
        );
        assert_eq!(script.shown, "Choose [two]: ");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn failed_config_write_child() {
        let Some(path) = std::env::var_os("PRINT_INIT_WRITE_FAILURE") else {
            return;
        };
        let path = PathBuf::from(path);
        let error = write_new(&path, &"x".repeat(4096)).unwrap_err();
        assert_eq!(error.raw_os_error(), Some(27)); // EFBIG from the child's file size limit.
        assert!(!path.exists(), "A partial config must be removed.");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn failed_config_write_removes_partial_file() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("config.toml");
        // The child's 1 KiB file size limit would truncate a coverage profile; keep it apart.
        let profiles = tempfile::tempdir().unwrap();
        // Isolate process-wide limits and signals from the parallel test runner.
        let output = std::process::Command::new("python3")
            .args(["-c", "import os, resource, signal, sys; resource.setrlimit(resource.RLIMIT_FSIZE, (1024, 1024)); signal.signal(signal.SIGXFSZ, signal.SIG_IGN); os.execv(sys.argv[1], sys.argv[1:])"])
            .arg(std::env::current_exe().unwrap())
            .args(["--exact", "init::tests::failed_config_write_child", "--nocapture"])
            .env("PRINT_INIT_WRITE_FAILURE", &path)
            .env("LLVM_PROFILE_FILE", profiles.path().join("child-%p.profraw"))
            .output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
        assert!(!path.exists());
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
    }

    #[test]
    fn required_terminal_answer_repeats_until_nonempty() {
        let mut script = Script::new(&["", "  ", "Workbench"]);
        let answer = Session {
            ask: Some(&mut script),
        }
        .required(None, "--name", "Printer name", None)
        .unwrap();
        assert_eq!(answer, "Workbench");
        assert_eq!(script.shown, "Printer name: Printer name: Printer name: ");
        assert!(script.answers.is_empty());
    }

    #[test]
    fn conflicting_and_inapplicable_flags_have_specific_errors() {
        for (kind, flags, message) in [
            (
                "simulated",
                Flags {
                    url: Some("http://127.0.0.1".into()),
                    ..Flags::default()
                },
                "--url does not apply to simulated printers.",
            ),
            (
                "simulated",
                Flags {
                    host: Some("127.0.0.1".into()),
                    ..Flags::default()
                },
                "--host does not apply to simulated printers.",
            ),
            (
                "prusalink",
                Flags {
                    host: Some("127.0.0.1".into()),
                    ..Flags::default()
                },
                "Use --url, not --host, for prusalink printers.",
            ),
            (
                "prusalink",
                Flags {
                    api_key: Some(format!("synthetic-{}", std::process::id())),
                    username: Some("maker".into()),
                    ..Flags::default()
                },
                "Use either --api-key or --username and --password, not both.",
            ),
            (
                "bambu",
                Flags {
                    cert_sha256: Some("0".repeat(64)),
                    ca_file: Some("ca.pem".into()),
                    ..Flags::default()
                },
                "Use either --cert-sha256 or --ca-file, not both.",
            ),
        ] {
            assert_eq!(
                check_flags(&flags, kind_by_name(kind).unwrap()).unwrap_err(),
                message
            );
        }
        let flags = Flags {
            kind: Some("elegoo-sdcp".into()),
            profile: Some("unknown".into()),
            ..Flags::default()
        };
        assert_eq!(
            build(&flags, None).err().unwrap(),
            "Set --profile to centauri or resin."
        );
        let flags = Flags {
            kind: Some("prusalink".into()),
            url: Some("http://127.0.0.1".into()),
            api_key: Some(format!("synthetic-{}", std::process::id())),
            ..Flags::default()
        };
        let mut script = Script::new(&["", "not a diameter"]);
        assert_eq!(
            build(&flags, Some(&mut script)).err().unwrap(),
            "Set a numeric nozzle diameter in millimetres."
        );
        let flags = Flags {
            slicer: Some("unknown".into()),
            ..Flags::default()
        };
        assert_eq!(
            slicing(
                &flags,
                kind_by_name("moonraker").unwrap(),
                &mut Session { ask: None },
                &mut Answers::default(),
                None,
            )
            .unwrap_err(),
            "Set --slicer to prusaslicer or orcaslicer."
        );
    }

    #[test]
    fn ca_file_is_preserved_without_asking_for_a_fingerprint() {
        let flags = Flags {
            ca_file: Some("synthetic-ca.pem".into()),
            serial: Some("synthetic-serial".into()),
            access_code: Some(format!("synthetic-{}", std::process::id())),
            ..Flags::default()
        };
        let mut answers = Answers::default();
        secrets(
            &flags,
            kind_by_name("bambu").unwrap(),
            &mut Session { ask: None },
            &mut answers,
        )
        .unwrap();
        assert_eq!(answers.ca_file.as_deref(), Some("synthetic-ca.pem"));
        assert_eq!(answers.cert_sha256, None);
    }

    #[cfg(unix)]
    #[test]
    fn ca_file_must_be_a_text_path() {
        use std::os::unix::ffi::OsStringExt;
        let flags = Flags {
            ca_file: Some(std::ffi::OsString::from_vec(vec![0xff]).into()),
            serial: Some("synthetic-serial".into()),
            access_code: Some(format!("synthetic-{}", std::process::id())),
            ..Flags::default()
        };
        assert_eq!(
            secrets(
                &flags,
                kind_by_name("bambu").unwrap(),
                &mut Session { ask: None },
                &mut Answers::default()
            )
            .unwrap_err(),
            "Use a --ca-file path made of plain text."
        );
    }

    #[test]
    fn write_refusals_preserve_existing_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "original").unwrap();
        assert_eq!(
            write(&path, "replacement", false).unwrap_err(),
            format!(
                "{} already exists. Use --force to replace it.",
                path.display()
            )
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "original");
        let invalid = dir.path().join("invalid\0name");
        assert!(write(&invalid, "replacement", false)
            .unwrap_err()
            .starts_with(&format!("Cannot write {}:", invalid.display())));
        assert!(!invalid.exists());
        let nested = path.join("config.toml");
        assert!(write(&nested, "replacement", false)
            .unwrap_err()
            .starts_with(&format!(
                "Cannot create the folder for {}:",
                nested.display()
            )));
        assert_eq!(
            write(dir.path(), "replacement", true).unwrap_err(),
            format!(
                "{} is a folder. Choose a file with --output.",
                dir.path().display()
            )
        );
        let staged = path.with_file_name(format!("config.toml.init-{}", std::process::id()));
        std::fs::write(&staged, "stale").unwrap();
        assert!(write(&path, "replacement", true)
            .unwrap_err()
            .starts_with(&format!("Cannot write {}:", path.display())));
        // This run did not create that file, so it is left alone.
        assert_eq!(std::fs::read_to_string(&staged).unwrap(), "stale");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "original");
    }

    /// Scripted answers; records which prompts were asked as secrets.
    struct Script {
        answers: std::collections::VecDeque<&'static str>,
        shown: String,
        secrets: Vec<String>,
    }

    impl Script {
        fn new(answers: &[&'static str]) -> Self {
            Self {
                answers: answers.iter().copied().collect(),
                shown: String::new(),
                secrets: Vec::new(),
            }
        }
    }

    impl Ask for Script {
        fn say(&mut self, text: &str) -> Result<(), String> {
            self.shown.push_str(text);
            self.shown.push('\n');
            Ok(())
        }
        fn line(&mut self, prompt: &str) -> Result<String, String> {
            self.shown.push_str(prompt);
            let answer = self.answers.pop_front().ok_or("end of input")?;
            Ok(answer.trim().to_owned())
        }
        fn secret(&mut self, prompt: &str) -> Result<String, String> {
            self.secrets.push(prompt.to_owned());
            self.line(prompt)
        }
    }

    #[test]
    fn interactive_prusalink_uses_defaults_and_hides_the_key() {
        let mut script = Script::new(&[
            "9000", // not a kind: asked again
            "2",
            "192.168.1.30",
            "secret-key",
            "", // automatic storage
            "", // reported nozzle
            "Workbench MINI",
            "",
            "",
            "",
            "",
            "Prusament PLA",
        ]);
        let setup = build(&Flags::default(), Some(&mut script)).unwrap();
        assert_eq!(setup.kind, "prusalink");
        assert_eq!(setup.id, "workbench-mini");
        assert!(!setup.needs_trust);
        assert!(script.shown.contains("Choose a number from 1 to 12"));
        assert!(script.shown.contains("  8. repetier"));
        assert!(script.shown.contains("  9. bambu"));
        assert_eq!(script.secrets.len(), 1);
        assert!(script.secrets[0].contains("API key"));
        let config = crate::config::Config::from_text(&setup.text, None).unwrap();
        let printer = &config.printers[0];
        assert_eq!(printer.url.as_deref(), Some("http://192.168.1.30"));
        assert_eq!(printer.api_key.as_deref(), Some("secret-key"));
        assert_eq!(printer.model, "Prusa printer");
        assert_eq!(
            printer.printer_profile.as_deref(),
            Some("Original Prusa MINI & MINI+")
        );
        assert_eq!(printer.filament_profile.as_deref(), Some("Prusament PLA"));
        assert_eq!(config.slicer.unwrap().kind, "prusaslicer");
    }

    #[test]
    fn interactive_prusalink_falls_back_to_a_login() {
        let mut script = Script::new(&[
            "prusalink",
            "http://mk4.local",
            "",
            "maker",
            "",
            "pass\"word\\",
            "", // automatic storage
            "", // reported nozzle
            "",
            "",
            "",
            "",
            "",
            "",
        ]);
        let setup = build(&Flags::default(), Some(&mut script)).unwrap();
        assert_eq!(script.secrets.len(), 3, "key, then the password twice");
        let config = crate::config::Config::from_text(&setup.text, None).unwrap();
        let printer = &config.printers[0];
        assert_eq!(printer.api_key, None);
        assert_eq!(printer.username.as_deref(), Some("maker"));
        assert_eq!(printer.password.as_deref(), Some("pass\"word\\"));
    }

    #[test]
    fn interactive_pi_asks_for_storage_and_nozzle() {
        let flags = Flags {
            kind: Some("prusalink".into()),
            url: Some("http://127.0.0.1:1".into()),
            username: Some("workshop".into()),
            password: Some("test-password".into()),
            ..Flags::default()
        };
        let mut script = Script::new(&["local", "0.4", "MK3S", "", "", "", "", ""]);
        let setup = build(&flags, Some(&mut script)).unwrap();
        let config = crate::config::Config::from_text(&setup.text, None).unwrap();
        let printer = &config.printers[0];
        assert_eq!(printer.storage.as_deref(), Some("local"));
        assert_eq!(printer.nozzle_diameter, Some(0.4));
        assert_eq!(printer.username.as_deref(), Some("workshop"));
        assert!(script.shown.contains("Storage path name"));
        assert!(script.shown.contains("Installed nozzle diameter"));
    }

    #[test]
    fn interactive_bambu_can_leave_trust_for_later() {
        let mut script = Script::new(&[
            "bambu",
            "192.168.1.40",
            "01S00A000000000",
            "12345678",
            "", // no fingerprint yet
            "", // read it later
            "Bench A1",
            "a1",
            "Bambu Lab A1",
            "",
            "",
            "",
        ]);
        let setup = build(&Flags::default(), Some(&mut script)).unwrap();
        assert!(setup.needs_trust);
        assert!(script.shown.contains("slices with OrcaSlicer"));
        assert!(setup.text.contains("\nlan_control = false\n"));
        assert!(crate::config::Config::from_text(&setup.text, None).is_err());
        let config = crate::config::Config::from_text(&setup.text, Some("a1")).unwrap();
        assert!(!config.printers[0].lan_control);
    }

    #[test]
    fn a_piped_secret_goes_to_the_field_its_kind_uses() {
        for (kind, username, field) in [
            ("prusalink", None, "api_key"),
            ("PrusaLink", Some("workshop"), "password"),
            ("octoprint", None, "api_key"),
            ("moonraker", None, "api_key"),
            ("snapmaker-u1", None, "api_key"),
            ("repetier", None, "api_key"),
            ("duet", None, "password"),
            ("duet-sbc", None, "password"),
            ("bambu", None, "access_code"),
        ] {
            for ending in ["", "\n", "\r\n"] {
                let mut flags = Flags {
                    kind: Some(kind.into()),
                    username: username.map(String::from),
                    ..Flags::default()
                };
                let input = format!("synthetic secret{ending}");
                secret_from(&mut flags, input.as_bytes()).unwrap();
                let found: Vec<_> = [
                    ("api_key", &flags.api_key),
                    ("password", &flags.password),
                    ("access_code", &flags.access_code),
                ]
                .into_iter()
                .filter_map(|(name, value)| Some((name, value.clone()?)))
                .collect();
                assert_eq!(found, [(field, "synthetic secret".to_owned())], "{kind}");
                let error = secret_from(&mut flags, input.as_bytes()).unwrap_err();
                assert!(error.contains("not both"), "{error}");
            }
        }
    }

    #[test]
    fn a_bad_piped_secret_is_refused_without_repeating_it() {
        let longest = "x".repeat(MAX_ANSWER as usize);
        let bambu = |bytes: &[u8]| {
            let mut flags = Flags {
                kind: Some("bambu".into()),
                ..Flags::default()
            };
            secret_from(&mut flags, bytes).map(|()| flags.access_code.unwrap())
        };
        assert_eq!(
            bambu(format!("{longest}\r\n").as_bytes()),
            Ok(longest.clone())
        );
        for (bytes, message) in [
            (b"".to_vec(), "held no secret"),
            (b"\n".to_vec(), "held no secret"),
            (b"synthetic\nother\n".to_vec(), "more than one line"),
            (b"synthetic\xff".to_vec(), "not plain text"),
            (format!("{longest}x").into_bytes(), "longer than"),
        ] {
            let error = bambu(&bytes).unwrap_err();
            assert!(error.contains(message), "{error}");
            assert!(error.contains("Nothing was written."), "{error}");
            assert!(!error.contains("synthetic") && !error.contains("xxx"));
        }
        for kind in [None, Some("simulated"), Some("elegoo-sdcp")] {
            let mut flags = Flags {
                kind: kind.map(String::from),
                ..Flags::default()
            };
            assert!(secret_from(&mut flags, b"synthetic".as_slice()).is_err());
        }
    }

    fn synthetic_certificate(digit: &str) -> Fingerprint {
        Fingerprint {
            cert_sha256: digit.repeat(64),
            subject: "CN=TEST\u{1b}[2JSERIAL".into(),
            issuer: "CN=Synthetic CA".into(),
            not_before: "synthetic start".into(),
            not_after: "synthetic end".into(),
            instruction: "Compare this fingerprint.",
        }
    }

    fn bambu_flags() -> Flags {
        Flags {
            kind: Some("bambu".into()),
            host: Some("127.0.0.1".into()),
            serial: Some("TESTSERIAL".into()),
            access_code: Some("synthetic-code".into()),
            ..Flags::default()
        }
    }

    #[test]
    fn a_yes_reads_the_certificate_and_only_a_second_yes_trusts_it() {
        // No fingerprint yet, read now, then the trust answer; the rest use defaults.
        for (trust, accepted) in [("yes", true), ("Y", true), ("no", false), ("", false)] {
            let reads = std::cell::Cell::new(0);
            let read = |printer: &crate::config::Printer| {
                assert_eq!(printer.host.as_deref(), Some("127.0.0.1"));
                reads.set(reads.get() + 1);
                Ok(synthetic_certificate("a"))
            };
            let mut script = Script::new(&["", "maybe", "yes", trust, "", "a1", "", "", "", ""]);
            let setup = build_onto(&bambu_flags(), Some(&mut script), None, &read).unwrap();
            assert!(script.answers.is_empty());
            assert!(setup.read_certificate);
            assert_eq!(setup.needs_trust, !accepted);
            assert_eq!(reads.get(), if accepted { 2 } else { 1 });
            let config = crate::config::Config::from_text(&setup.text, Some("a1")).unwrap();
            let expected = accepted.then(|| "a".repeat(64));
            assert_eq!(config.printers[0].cert_sha256, expected);
            for shown in [
                "Type yes or no.",
                &"a".repeat(64),
                "CN=Synthetic CA",
                "synthetic start",
                "synthetic end",
                "Compare this fingerprint.",
                "trusts whatever answered",
            ] {
                assert!(script.shown.contains(shown), "{shown}: {}", script.shown);
            }
            assert!(!script.shown.contains('\u{1b}'), "{}", script.shown);
            assert!(!script.shown.contains("synthetic-code"));
        }
    }

    #[test]
    fn a_certificate_that_changes_while_answering_is_refused() {
        let reads = std::cell::Cell::new(0);
        let read = |_: &crate::config::Printer| {
            reads.set(reads.get() + 1);
            Ok(synthetic_certificate(if reads.get() == 1 {
                "a"
            } else {
                "b"
            }))
        };
        let flags = Flags {
            read_certificate: true,
            ..bambu_flags()
        };
        let mut script = Script::new(&["yes", "", "", "", "", "", ""]);
        let error = build_onto(&flags, Some(&mut script), None, &read)
            .err()
            .unwrap();
        assert!(error.contains("certificate changed"), "{error}");
        assert!(error.contains(&"b".repeat(64)), "{error}");
    }

    #[test]
    fn adding_stops_when_the_certificate_is_declined_or_left_for_later() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        write_new(
            &path,
            "[backend]\nkind = \"printers\"\n[slicer]\nkind = \"orcaslicer\"\n",
        )
        .unwrap();
        let existing = Existing::read(&path).unwrap();
        for (answers, reads, message) in [
            (["", "yes", "no"].as_slice(), 1, "was not accepted"),
            (["", "no"].as_slice(), 0, "init --add --read-certificate"),
        ] {
            let seen = std::cell::Cell::new(0);
            let read = |_: &crate::config::Printer| {
                seen.set(seen.get() + 1);
                Ok(synthetic_certificate("a"))
            };
            let mut script = Script::new(answers);
            let error = build_onto(&bambu_flags(), Some(&mut script), Some(&existing), &read)
                .err()
                .unwrap();
            assert!(error.contains(message), "{error}");
            assert!(error.contains("Nothing was written."), "{error}");
            assert_eq!(seen.get(), reads);
        }
    }

    #[test]
    fn reading_a_certificate_without_a_runtime_is_an_error() {
        let flags = Flags {
            read_certificate: true,
            ..bambu_flags()
        };
        let error = build(&flags, None).err().unwrap();
        assert!(error.contains("Nothing was written."), "{error}");
    }

    #[test]
    fn interactive_duet_asks_again_for_a_usable_nozzle() {
        let mut script = Script::new(&[
            "duet",
            "duet.local",
            "",
            "abc",
            "0",
            "0.6",
            "",
            "",
            "",
            "2",
            "",
            "",
            "",
        ]);
        let setup = build(&Flags::default(), Some(&mut script)).unwrap();
        let config = crate::config::Config::from_text(&setup.text, None).unwrap();
        let printer = &config.printers[0];
        assert_eq!(printer.nozzle_diameter, Some(0.6));
        assert_eq!(printer.password, None);
        assert_eq!(config.slicer.unwrap().kind, "orcaslicer");
        assert!(setup.text.contains("# password = "));
    }

    #[test]
    fn interactive_elegoo_and_end_of_input() {
        let mut script = Script::new(&["10", "2", "192.168.1.41", "", "", ""]);
        let setup = build(&Flags::default(), Some(&mut script)).unwrap();
        let config = crate::config::Config::from_text(&setup.text, None).unwrap();
        assert_eq!(config.printers[0].profile.as_deref(), Some("resin"));
        assert!(config.slicer.is_none());

        let mut short = Script::new(&["octoprint", "http://octopi.local"]);
        assert!(build(&Flags::default(), Some(&mut short)).is_err());
    }

    #[test]
    fn values_are_quoted_and_ids_are_derived() {
        assert_eq!(quote("a\"b\\c\u{7f}"), "\"a\\\"b\\\\c\\u007F\"");
        assert_eq!(slug("  Bench MINI+ #2 "), "bench-mini-2");
        assert_eq!(slug("!!!"), "printer");
        assert!(slug(&"x".repeat(100)).len() <= 64);
    }
}
