//! Offline access administration. Passwords are never command arguments or output.
use super::{password, Access, Role};
use std::{
    io::{IsTerminal as _, Write as _},
    path::{Path, PathBuf},
};
#[derive(clap::Args)]
pub struct Flags {
    #[command(subcommand)]
    pub command: Command,
}
#[derive(clap::Subcommand)]
pub enum Command {
    /// Add a login, storing a salted password hash in the private config.
    Add {
        name: String,
        #[arg(long, value_enum)]
        role: Role,
        #[arg(long)]
        password_file: Option<PathBuf>,
        #[arg(long = "printer")]
        printers: Vec<String>,
    },
    /// List names, roles and printer limits, never password material.
    List,
    /// Remove a named login. Restart the service to apply the change.
    Remove { name: String },
    /// Check a password locally; contacts no service or printer.
    Test {
        name: String,
        #[arg(long)]
        password_file: Option<PathBuf>,
    },
}
fn secret(path: Option<&Path>) -> Result<String, String> {
    if let Some(path) = path {
        return password::read(path);
    }
    if !std::io::stdin().is_terminal() {
        return Err(
            "Use --password-file without a terminal. A password argument is not supported.".into(),
        );
    }
    #[cfg(unix)]
    let quiet = crate::terminal_echo::EchoOff::new();
    #[cfg(windows)]
    let quiet = crate::console_echo::EchoOff::new();
    #[cfg(any(unix, windows))]
    if quiet.is_none() {
        return Err("Cannot hide the password. Use --password-file.".into());
    }
    #[cfg(not(any(unix, windows)))]
    return Err("A hidden password prompt is not supported yet. Use --password-file.".into());
    #[cfg(any(unix, windows))]
    {
        use crate::init::Ask as _;
        let answer = crate::init::Terminal::new().line("Password: ");
        drop(quiet);
        let _ = writeln!(std::io::stderr());
        let answer = answer?;
        if answer.is_empty() || answer.len() > 1024 {
            return Err("Use a password of 1 to 1024 bytes.".into());
        }
        Ok(answer)
    }
}
pub fn run(flags: Flags, path: PathBuf) -> Result<(), String> {
    let config = crate::config::Config::load(&path)?;
    match flags.command {
        Command::List => {
            for entry in config.access {
                println!(
                    "{} {} {}",
                    entry.name,
                    entry.role.label(),
                    entry
                        .printers
                        .map(|ids| ids.join(","))
                        .unwrap_or_else(|| "all printers".into())
                );
            }
            Ok(())
        }
        Command::Test {
            name,
            password_file,
        } => {
            let access = Access::load(&config, &path)?;
            let password = secret(password_file.as_deref())?;
            if access.authenticate(&name, &password).is_none() {
                return Err("Password did not match. Check the name and password file.".into());
            }
            println!("Password matched. Nothing was sent.");
            Ok(())
        }
        command => {
            use std::io::Read as _;
            let mut text = String::new();
            std::fs::File::open(&path)
                .and_then(|file| {
                    file.take(crate::config::MAX_CONFIG_BYTES + 1)
                        .read_to_string(&mut text)
                })
                .map_err(|_| "Cannot read private config. Check permissions.")?;
            if text.len() as u64 > crate::config::MAX_CONFIG_BYTES {
                return Err("Config exceeds 1 MiB. Reduce its size.".into());
            }
            let mut table: toml::Table = text
                .parse()
                .map_err(|_| "Cannot read config TOML. Check access fields.")?;
            let mut entries = table
                .remove("access")
                .and_then(|v| v.as_array().cloned())
                .unwrap_or_default();
            match command {
                Command::Add {
                    name,
                    role,
                    password_file,
                    printers,
                } => {
                    if config.access.iter().any(|entry| entry.name == name) {
                        return Err(
                            "That access name exists. Remove it before adding a replacement."
                                .into(),
                        );
                    }
                    let hash = password::hash(&secret(password_file.as_deref())?)?;
                    let mut entry = toml::Table::new();
                    entry.insert("name".into(), name.into());
                    entry.insert("role".into(), role.label().into());
                    entry.insert("password_hash".into(), hash.into());
                    if !printers.is_empty() {
                        entry.insert(
                            "printers".into(),
                            toml::Value::Array(
                                printers.into_iter().map(toml::Value::String).collect(),
                            ),
                        );
                    }
                    entries.push(toml::Value::Table(entry));
                }
                Command::Remove { name } => {
                    let before = entries.len();
                    entries.retain(|entry| {
                        entry.get("name").and_then(toml::Value::as_str) != Some(&name)
                    });
                    if entries.len() == before {
                        return Err("Access name not found. Use access list.".into());
                    }
                }
                _ => return Err("Choose access add, list, remove or test.".into()),
            }
            if !entries.is_empty() {
                table.insert("access".into(), toml::Value::Array(entries));
            }
            let text = toml::to_string_pretty(&table)
                .map_err(|_| "Cannot save access settings. Check the config.")?;
            if text.len() as u64 > crate::config::MAX_CONFIG_BYTES {
                return Err("Config exceeds 1 MiB. Reduce its size.".into());
            }
            crate::config::Config::from_text(&text, None)?;
            let stage = path.with_extension(format!("access-{}", crate::new_job_id()?));
            crate::private_write::Pending::create(&stage, &text)
                .and_then(|pending| pending.rename(&path))
                .map_err(|_| "Cannot save access settings. Check private config permissions.")?;
            println!("Access settings saved. Restart the service to apply them.");
            Ok(())
        }
    }
}
