//! `service-file`: prints a file that keeps `serve` running in the background. It never
//! installs, starts, or stops anything, and never puts a key or password in the file.

use std::io::Write as _;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

/// Name of the unit, launchd job, and scheduled task.
const NAME: &str = "dutchman-print";

/// Flags for `service-file`. The config and data folder come from the global options.
#[derive(clap::Args)]
pub struct Flags {
    /// Kind of file to write (default: the one for this system).
    #[arg(long = "for", value_enum)]
    pub system: Option<System>,
    /// Address the service listens on, as for serve.
    #[arg(long, env = "DUTCHMAN_PRINT_LISTEN", default_value = "127.0.0.1:8730")]
    pub listen: SocketAddr,
    /// Keep the service's messages in this file, as for serve.
    #[arg(long, value_name = "PATH")]
    pub log_file: Option<PathBuf>,
    /// File to write (default: standard output).
    #[arg(long)]
    pub output: Option<PathBuf>,
    /// Replace an existing file.
    #[arg(long)]
    pub force: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum System {
    /// A systemd user unit, for Linux.
    Systemd,
    /// A launchd agent, for macOS.
    Launchd,
    /// A scheduled task, for Windows.
    WindowsTask,
}

impl System {
    pub fn here() -> Self {
        if cfg!(windows) {
            Self::WindowsTask
        } else if cfg!(target_os = "macos") {
            Self::Launchd
        } else {
            Self::Systemd
        }
    }

    fn file_name(self) -> &'static str {
        match self {
            Self::Systemd => "dutchman-print.service",
            Self::Launchd => "dutchman-print.plist",
            Self::WindowsTask => "dutchman-print.xml",
        }
    }

    /// Folder below the home folder that the service manager reads; Windows imports instead.
    fn folder(self) -> Option<&'static str> {
        match self {
            Self::Systemd => Some(".config/systemd/user"),
            Self::Launchd => Some("Library/LaunchAgents"),
            Self::WindowsTask => None,
        }
    }
}

/// What goes into the file. Every path is absolute; none of it is secret.
pub struct Service {
    pub program: String,
    /// Arguments that choose the command line program, only for an AppImage.
    pub chooser: Vec<String>,
    pub config: String,
    pub data: String,
    pub listen: String,
    /// Where launchd puts messages when there is no `log_file`; the other systems do not use it.
    pub log: String,
    /// The file Print itself keeps its messages in.
    pub log_file: Option<String>,
    /// Windows account the task runs as; the other systems do not use it.
    pub user: String,
}

/// Runs `service-file`: checks everything, writes the file, then shows the commands to use it.
pub fn run(flags: &Flags, config: &Path, data: &Path) -> Result<(), String> {
    let system = flags.system.unwrap_or_else(System::here);
    let program = std::env::current_exe()
        .map_err(|_| "Cannot find where dutchman-print is installed. Run it by its full path.")?;
    let image = appimage(
        &program,
        std::env::var_os("APPIMAGE").map(PathBuf::from),
        std::env::var_os("APPDIR").map(PathBuf::from),
    );
    let home = home();
    let log_file = match &flags.log_file {
        Some(path) => {
            // The service would refuse it at each start, where nobody sees why.
            crate::log_file::check(path, data, config)?;
            Some(absolute("log file", path)?)
        }
        None => None,
    };
    let service = Service {
        program: absolute("program", image.as_deref().unwrap_or(&program))?,
        chooser: if image.is_some() {
            vec!["--run".into(), "dutchman-print".into()]
        } else {
            Vec::new()
        },
        config: absolute("config", config)?,
        data: absolute("data folder", data)?,
        listen: flags.listen.to_string(),
        log: match (system, &home) {
            _ if log_file.is_some() => String::new(),
            (System::Launchd, Some(home)) => {
                absolute("log", &home.join("Library/Logs/dutchman-print.log"))?
            }
            (System::Launchd, None) => {
                return Err("Cannot find your home folder for the log. Set HOME.".into())
            }
            _ => String::new(),
        },
        log_file,
        user: if system == System::WindowsTask {
            windows_user()?
        } else {
            String::new()
        },
    };
    let text = render(system, &service)?;
    let saved = match &flags.output {
        Some(output) => {
            let shown = absolute("output", output)?;
            crate::init::write(output, &text, flags.force)?;
            Some(shown)
        }
        None => {
            let mut out = std::io::stdout().lock();
            out.write_all(text.as_bytes())
                .and_then(|()| out.flush())
                .map_err(|err| format!("Cannot write the service file: {err}"))?;
            None
        }
    };
    let in_place = match (&saved, system.folder(), &home) {
        (Some(saved), Some(folder), Some(home)) => {
            Path::new(saved) == home.join(folder).join(system.file_name())
        }
        _ => false,
    };
    let mut message = steps(system, saved.as_deref(), in_place, &service);
    let mut notes = notes(system, flags.listen, config, data);
    notes.extend(log_note(system, &service).map(str::to_owned));
    for note in notes {
        message.push_str("\nNote: ");
        message.push_str(&note);
        message.push('\n');
    }
    // The file is already written, so a closed terminal here is not a failure.
    let _ = std::io::stderr().write_all(message.as_bytes());
    Ok(())
}

/// The AppImage file when this program runs from inside one. Its own path is in a temporary
/// mount that is gone at the next start.
fn appimage(program: &Path, image: Option<PathBuf>, mount: Option<PathBuf>) -> Option<PathBuf> {
    let mount = mount.filter(|mount| mount.is_absolute())?;
    image.filter(|image| image.is_absolute() && program.starts_with(mount))
}

fn home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)
}

fn windows_user() -> Result<String, String> {
    let read = |name| std::env::var(name).ok().filter(|value| !value.is_empty());
    let user = read("USERNAME").ok_or(
        "Cannot find your Windows account name for the task. Run this on Windows, or set USERNAME.",
    )?;
    Ok(match read("USERDOMAIN") {
        Some(domain) => format!("{domain}\\{user}"),
        None => user,
    })
}

/// The absolute form of a path, as text the file can hold.
fn absolute(what: &str, path: &Path) -> Result<String, String> {
    let path = std::path::absolute(path)
        .map_err(|err| format!("Cannot find the full {what} path: {err}"))?;
    let text = path.to_str().ok_or_else(|| {
        format!(
            "The {what} path is not plain text, which is not supported yet. Choose another path."
        )
    })?;
    check(what, text)?;
    Ok(text.to_owned())
}

/// Refuses characters that no service file can hold safely.
fn check(what: &str, text: &str) -> Result<(), String> {
    if text
        .chars()
        .any(|c| c.is_control() || matches!(c, '\u{fffe}' | '\u{ffff}'))
    {
        return Err(format!(
            "The {what} path contains a control character, so it cannot go in a service file. Choose another path."
        ));
    }
    Ok(())
}

/// The complete file for one system.
pub fn render(system: System, service: &Service) -> Result<String, String> {
    let empty = String::new();
    for (what, text) in [
        ("program", &service.program),
        ("config", &service.config),
        ("data folder", &service.data),
        ("listen address", &service.listen),
        ("log", &service.log),
        ("log file", service.log_file.as_ref().unwrap_or(&empty)),
        ("Windows account", &service.user),
    ] {
        check(what, text)?;
    }
    match system {
        System::Systemd => systemd(service),
        System::Launchd => Ok(launchd(service)),
        System::WindowsTask => windows_task(service),
    }
}

impl Service {
    fn arguments(&self) -> Vec<&str> {
        let mut arguments: Vec<&str> = self.chooser.iter().map(String::as_str).collect();
        arguments.extend([
            "--config",
            &self.config,
            "--data-dir",
            &self.data,
            "serve",
            "--listen",
            &self.listen,
        ]);
        if let Some(path) = &self.log_file {
            arguments.extend(["--log-file", path]);
        }
        arguments
    }
}

fn systemd(service: &Service) -> Result<String, String> {
    // systemd refuses to load such a unit, however the path is escaped.
    if service.program.contains(['\'', '"', '\\']) {
        return Err("The program path contains a quote or backslash, which systemd does not accept. Move dutchman-print to another folder.".into());
    }
    let mut command = systemd_word(&service.program);
    for argument in service.arguments() {
        command.push(' ');
        // Arguments also have $VARIABLES replaced; the program path does not.
        command.push_str(&systemd_word(argument).replace('$', "$$"));
    }
    Ok(format!(
        "# Written by dutchman-print service-file. Holds no keys or passwords.\n\
         [Unit]\n\
         Description=Dutchman Print\n\
         \n\
         [Service]\n\
         ExecStart={command}\n\
         Restart=on-failure\n\
         RestartSec=10s\n\
         # Print needs up to six seconds to shut down cleanly.\n\
         KillSignal=SIGTERM\n\
         TimeoutStopSec=10s\n\
         \n\
         [Install]\n\
         WantedBy=default.target\n"
    ))
}

/// One quoted word of an ExecStart line, without the `$` handling.
fn systemd_word(text: &str) -> String {
    let mut word = String::from("\"");
    for c in text.chars() {
        match c {
            '"' | '\\' => {
                word.push('\\');
                word.push(c);
            }
            '%' => word.push_str("%%"),
            _ => word.push(c),
        }
    }
    word.push('"');
    word
}

fn launchd(service: &Service) -> String {
    let mut arguments = String::new();
    for argument in std::iter::once(service.program.as_str()).chain(service.arguments()) {
        arguments.push_str(&format!("    <string>{}</string>\n", xml(argument)));
    }
    // With a log file Print keeps every message itself, within its size limit. Sending the
    // window there too would store each one twice, in a file that never stops growing.
    let log = if service.log_file.is_some() {
        String::new()
    } else {
        let log = xml(&service.log);
        format!(
            "  <key>StandardOutPath</key>\n  <string>{log}</string>\n  \
             <key>StandardErrorPath</key>\n  <string>{log}</string>\n"
        )
    };
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<!-- Written by dutchman-print service-file. Holds no keys or passwords. -->
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>{NAME}</string>
  <key>ProgramArguments</key>
  <array>
{arguments}  </array>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <dict>
    <key>SuccessfulExit</key>
    <false/>
  </dict>
  <key>ThrottleInterval</key>
  <integer>10</integer>
  <!-- Print needs up to six seconds to shut down cleanly. -->
  <key>ExitTimeOut</key>
  <integer>10</integer>
{log}</dict>
</plist>
"#
    )
}

fn windows_task(service: &Service) -> Result<String, String> {
    let empty = String::new();
    // Task Scheduler replaces %NAME% and $(NAME) and has no way to write them literally.
    for (what, text) in [
        ("program", &service.program),
        ("config", &service.config),
        ("data folder", &service.data),
        ("log file", service.log_file.as_ref().unwrap_or(&empty)),
    ] {
        if text.matches('%').count() > 1 || text.contains("$(") {
            return Err(format!(
                "The {what} path contains %…% or $(, which a Windows task would replace. This is not supported yet. Choose another path."
            ));
        }
    }
    let arguments: Vec<_> = service.arguments().into_iter().map(windows_word).collect();
    // Only ASCII and no encoding declaration, so the file also survives PowerShell's `>`,
    // which can save it as UTF-16.
    Ok(format!(
        r#"<?xml version="1.0"?>
<!-- Written by dutchman-print service-file. Holds no keys or passwords. -->
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Description>Dutchman Print</Description>
  </RegistrationInfo>
  <Triggers>
    <LogonTrigger>
      <Enabled>true</Enabled>
      <UserId>{user}</UserId>
    </LogonTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author">
      <UserId>{user}</UserId>
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>LeastPrivilege</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <!-- Never cut off a shutdown: stop Print with Ctrl-C in its window. -->
    <AllowHardTerminate>false</AllowHardTerminate>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <RestartOnFailure>
      <Interval>PT1M</Interval>
      <Count>100</Count>
    </RestartOnFailure>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{program}</Command>
      <Arguments>{arguments}</Arguments>
    </Exec>
  </Actions>
</Task>
"#,
        user = ascii(&xml(&service.user)),
        program = ascii(&xml(&service.program)),
        arguments = ascii(&xml(&arguments.join(" "))),
    ))
}

/// One word of a Windows command line: a backslash is only special before a quote.
fn windows_word(text: &str) -> String {
    let mut word = String::from("\"");
    let mut backslashes = 0;
    for c in text.chars() {
        match c {
            '\\' => backslashes += 1,
            '"' => {
                word.push_str(&"\\".repeat(backslashes));
                word.push('\\');
                backslashes = 0;
            }
            _ => backslashes = 0,
        }
        word.push(c);
    }
    word.push_str(&"\\".repeat(backslashes));
    word.push('"');
    word
}

fn xml(text: &str) -> String {
    let mut escaped = String::new();
    for c in text.chars() {
        match c {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            _ => escaped.push(c),
        }
    }
    escaped
}

fn ascii(text: &str) -> String {
    let mut escaped = String::new();
    for c in text.chars() {
        if c.is_ascii() {
            escaped.push(c);
        } else {
            escaped.push_str(&format!("&#x{:X};", u32::from(c)));
        }
    }
    escaped
}

/// Quotes a word for the shell the commands are typed in.
fn shell(system: System, text: &str) -> String {
    if system == System::WindowsTask {
        format!("\"{text}\"")
    } else {
        format!("'{}'", text.replace('\'', "'\\''"))
    }
}

/// Text for inside PowerShell single quotes, where curly quotes count as quotes too.
fn powershell_quoted(text: &str) -> String {
    let mut quoted = String::new();
    for c in text.chars() {
        if matches!(c, '\'' | '\u{2018}'..='\u{201b}') {
            quoted.push(c);
        }
        quoted.push(c);
    }
    quoted
}

/// The commands to install, start, read, and remove the service. Print never runs them.
/// `in_place` means the file is already where the service manager reads it.
pub fn steps(system: System, saved: Option<&str>, in_place: bool, service: &Service) -> String {
    let file = system.file_name();
    let mut text = match saved {
        Some(saved) => format!("Wrote {saved}. Nothing is installed or started yet.\n"),
        None => format!(
            "Nothing is installed or started yet. Save the text above as {file}, then run these in the same folder.\n"
        ),
    };
    let source = shell(system, saved.unwrap_or(file));
    let mut section = |title: &str, commands: &[String]| {
        text.push_str(&format!("\n{title}:\n"));
        for command in commands {
            text.push_str(&format!("  {command}\n"));
        }
    };
    let folder = system.folder().unwrap_or_default();
    let copy = || {
        if in_place {
            Vec::new()
        } else {
            vec![
                format!("mkdir -p ~/{folder}"),
                format!("cp {source} ~/{folder}/{file}"),
            ]
        }
    };
    // -F carries on after Print starts a new file.
    let follow = service
        .log_file
        .as_ref()
        .map(|path| format!("tail -F {}", shell(system, path)));
    match system {
        System::Systemd => {
            let mut install = copy();
            install.push("systemctl --user daemon-reload".into());
            section("Install", &install);
            section(
                "Start now and each time you sign in",
                &[format!("systemctl --user enable --now {file}")],
            );
            section(
                "Keep it running after you sign out, if you want that",
                &["loginctl enable-linger".into()],
            );
            let mut logs = vec![format!("journalctl --user -u {file} -f")];
            logs.extend(follow);
            section("See logs", &logs);
            section(
                "Stop and remove",
                &[
                    format!("systemctl --user disable --now {file}"),
                    format!("rm ~/{folder}/{file}"),
                    "systemctl --user daemon-reload".into(),
                ],
            );
        }
        System::Launchd => {
            let install = copy();
            if !install.is_empty() {
                section("Install", &install);
            }
            section(
                "Start now and each time you sign in",
                &[format!(
                    "launchctl bootstrap gui/$(id -u) ~/{folder}/{file}"
                )],
            );
            let logs = follow.unwrap_or_else(|| format!("tail -f {}", shell(system, &service.log)));
            section("See logs", &[logs]);
            section(
                "Stop and remove",
                &[
                    format!("launchctl bootout gui/$(id -u)/{NAME}"),
                    format!("rm ~/{folder}/{file}"),
                ],
            );
        }
        System::WindowsTask => {
            section(
                "Install; it then starts each time you sign in",
                &[format!("schtasks /Create /TN {NAME} /XML {source}")],
            );
            section("Start now", &[format!("schtasks /Run /TN {NAME}")]);
            if let Some(path) = &service.log_file {
                // PowerShell replaces nothing inside single quotes.
                section(
                    "See the last messages in the log file, in PowerShell",
                    &[format!(
                        "Get-Content -LiteralPath '{}' -Encoding UTF8 -Tail 100",
                        powershell_quoted(path)
                    )],
                );
            }
            section(
                "See logs in the window Print opens, and the task's state with",
                &[format!("schtasks /Query /TN {NAME} /V /FO LIST")],
            );
            section(
                "Stop with Ctrl-C in Print's window, wait for it to close, then remove",
                &[format!("schtasks /Delete /TN {NAME}")],
            );
        }
    }
    text
}

/// What to know about the messages of this service.
fn log_note(system: System, service: &Service) -> Option<&'static str> {
    match (system, service.log_file.is_some()) {
        (System::WindowsTask, true) => Some("the log file has the same access rules as its folder. Choose a folder only you can read."),
        (System::WindowsTask, false) => Some("messages are lost when Print's window closes. To keep them, add --log-file with a full path."),
        (System::Launchd, true) => Some("launchd keeps no second copy of the messages. If the log file stays empty, run the command from ProgramArguments in a terminal to see why."),
        _ => None,
    }
}

/// Things the file cannot settle by itself.
fn notes(system: System, listen: SocketAddr, config: &Path, data: &Path) -> Vec<String> {
    let mut notes = Vec::new();
    if system != System::here() {
        notes.push(
            "this file is for another system but has this computer's paths. Correct them before using it."
                .to_owned(),
        );
    } else if !config.exists() {
        notes.push(
            "the config file does not exist yet. Write it with dutchman-print init before starting the service."
                .to_owned(),
        );
    }
    if data.starts_with(std::env::temp_dir()) {
        notes.push(
            "the data folder is in the temporary folder, which the system can empty. To keep jobs and history, choose another with --data-dir."
                .to_owned(),
        );
    }
    let set = |name: &str| std::env::var_os(name).is_some_and(|value| !value.is_empty());
    if set("DUTCHMAN_PRINT_PASSWORD") || !listen.ip().is_loopback() {
        notes.push(format!(
            "the file never holds a password, and without one anyone who can reach {listen} can control jobs. See \"Service password\" in docs/print.md to give the service DUTCHMAN_PRINT_PASSWORD."
        ));
    }
    for (name, flag) in [
        ("DUTCHMAN_PRINT_USER", "--user"),
        ("DUTCHMAN_PRINT_PUBLIC_ORIGIN", "--public-origin"),
    ] {
        if set(name) {
            notes.push(format!(
                "{name} is set here, but the service will not see it. Add {flag} after serve in the file."
            ));
        }
    }
    notes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_program_inside_the_mount_belongs_to_the_appimage() {
        let find = |program: &str, image: &str, mount: &str| {
            let some = |text: &str| (!text.is_empty()).then(|| PathBuf::from(text));
            appimage(Path::new(program), some(image), some(mount))
        };
        let root = if cfg!(windows) { "C:" } else { "" };
        let path = |text: &str| format!("{root}{text}");
        let (image, mount) = (path("/apps/Print.AppImage"), path("/tmp/.mount_a"));
        let inside = path("/tmp/.mount_a/usr/bin/dutchman-print");
        assert_eq!(find(&inside, &image, &mount), Some(PathBuf::from(&image)));
        // Started by another AppImage, for example a terminal: this program is installed.
        assert_eq!(find(&path("/usr/bin/dutchman-print"), &image, &mount), None);
        assert_eq!(find(&inside, "", &mount), None);
        assert_eq!(find(&inside, &image, ""), None);
        assert_eq!(find(&inside, "Print.AppImage", &mount), None);
    }
}
