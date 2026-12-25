//! Shell adapters query the same clap tree that parses commands, never a copied command list.
use clap::{Arg, Command, ValueEnum};
use std::{
    io::{self, Read as _, Write as _},
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(Clone, Copy, ValueEnum)]
pub enum Shell {
    Bash,
    Zsh,
    Fish,
    Powershell,
}

pub fn completions(shell: Shell) -> Result<(), String> {
    let script = match shell {
        Shell::Bash => {
            r#"# Source this file in bash.
_dutchman_print() {
    local candidate
    COMPREPLY=()
    while IFS= read -r candidate; do
        COMPREPLY+=("$candidate")
    done < <(dutchman-print _complete -- "${COMP_WORDS[@]:1:COMP_CWORD}")
}
complete -F _dutchman_print dutchman-print
"#
        }
        Shell::Zsh => {
            r#"# Source this file in zsh (after compinit).
_dutchman_print() {
    local -a candidates
    candidates=("${(@f)$(dutchman-print _complete -- "${words[@]:1:$((CURRENT-1))}")}")
    compadd -- "${candidates[@]}"
}
compdef _dutchman_print dutchman-print
"#
        }
        Shell::Fish => {
            r#"# Source this file in fish.
function __dutchman_print_candidates
    set -l words (commandline -opc)
    set -e words[1]
    dutchman-print _complete -- $words (commandline -ct)
end
complete -c dutchman-print -f -a '(__dutchman_print_candidates)'
"#
        }
        Shell::Powershell => {
            r#"# Dot-source this file in PowerShell.
Register-ArgumentCompleter -Native -CommandName dutchman-print -ScriptBlock {
    param($wordToComplete, $commandAst, $cursorPosition)
    $words = @($commandAst.CommandElements | Select-Object -Skip 1 | Where-Object { $_.Extent.StartOffset -lt $cursorPosition } | ForEach-Object { $_.Value })
    if ($wordToComplete -eq '') { $words += '' }
    & dutchman-print _complete -- @words | ForEach-Object {
        [System.Management.Automation.CompletionResult]::new($_, $_, 'ParameterValue', $_)
    }
}
"#
        }
    };
    write(script)
}
fn write(text: &str) -> Result<(), String> {
    io::stdout()
        .write_all(text.as_bytes())
        .map_err(|_| "Cannot write shell documentation. Check the output pipe.".into())
}

/// Does not open a socket, construct a backend, take a service lock, or write a file.
/// Slow local storage is abandoned after 150 ms; damage means no id suggestions.
pub fn complete(
    mut command: Command,
    words: &[String],
    config: Option<&Path>,
    data: Option<&Path>,
) -> Result<(), String> {
    if words.len() > 128 || words.iter().any(|w| w.len() > 4096) {
        return Ok(());
    }
    command.build();
    let (mut candidates, kind) = candidates(&command, words);
    if let Some(kind) = kind {
        let config = option(words, "--config")
            .map(PathBuf::from)
            .or_else(|| config.map(Path::to_owned));
        let data = option(words, "--data-dir")
            .map(PathBuf::from)
            .or_else(|| data.map(Path::to_owned));
        let (send, recv) = std::sync::mpsc::sync_channel(1);
        let _ = std::thread::Builder::new()
            .name("completion-ids".into())
            .spawn(move || {
                let _ = send.send(local_ids(&kind, config.as_deref(), data.as_deref()));
            });
        if let Ok(ids) = recv.recv_timeout(Duration::from_millis(150)) {
            candidates.extend(ids);
        }
    }
    let prefix = words.last().map(String::as_str).unwrap_or("");
    candidates.sort();
    candidates.dedup();
    let text = candidates
        .into_iter()
        .filter(|s| {
            s.starts_with(prefix)
                && s.len() <= 256
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_:./=".contains(&b))
        })
        .take(512)
        .map(|s| format!("{s}\n"))
        .collect::<String>();
    write(&text)
}
fn option<'a>(words: &'a [String], flag: &str) -> Option<&'a str> {
    for (index, word) in words.iter().enumerate() {
        if word == flag {
            return words.get(index + 1).map(String::as_str);
        }
        if let Some(value) = word.strip_prefix(flag).and_then(|s| s.strip_prefix('=')) {
            return Some(value);
        }
    }
    None
}
fn values(arg: &Arg) -> Vec<String> {
    arg.get_value_parser()
        .possible_values()
        .map(|values| {
            values
                .filter(|v| !v.is_hide_set())
                .map(|v| v.get_name().to_owned())
                .collect()
        })
        .unwrap_or_default()
}
fn kind(arg: &Arg, command: &Command) -> Option<String> {
    match arg.get_id().as_str() {
        "printer" => Some("printer".into()),
        "job" => Some("job".into()),
        "id" if matches!(command.get_name(), "remove" | "move" | "dispatch") => {
            Some("queue".into())
        }
        _ => None,
    }
}
/// The static half of completion is also pure and tested against arbitrary clap trees.
pub fn candidates(command: &Command, words: &[String]) -> (Vec<String>, Option<String>) {
    let mut current = command;
    let mut value_for = None;
    let mut position = 1;
    for word in words.iter().take(words.len().saturating_sub(1)) {
        if value_for.take().is_some() {
            continue;
        }
        if let Some(sub) = current.find_subcommand(word) {
            current = sub;
            position = 1;
            continue;
        }
        if word.starts_with('-') {
            let (flag, assigned) = word
                .split_once('=')
                .map_or((word.as_str(), false), |(f, _)| (f, true));
            let arg = current.get_arguments().find(|arg| {
                arg.get_long()
                    .is_some_and(|long| flag.strip_prefix("--") == Some(long))
                    || arg
                        .get_short()
                        .is_some_and(|short| flag == format!("-{short}"))
            });
            if let Some(arg) = arg.filter(|a| a.get_action().takes_values() && !assigned) {
                value_for = Some(arg);
            }
        } else {
            position += 1;
        }
    }
    if let Some(arg) = value_for {
        return (values(arg), kind(arg, current));
    }
    let prefix = words.last().map(String::as_str).unwrap_or("");
    if !prefix.starts_with('-') {
        if let Some(arg) = current
            .get_positionals()
            .find(|arg| arg.get_index() == Some(position))
        {
            return (values(arg), kind(arg, current));
        }
    }
    let mut result = current
        .get_subcommands()
        .filter(|c| !c.is_hide_set())
        .map(|c| c.get_name().to_owned())
        .collect::<Vec<_>>();
    for arg in current.get_arguments().filter(|a| !a.is_hide_set()) {
        if let Some(long) = arg.get_long() {
            result.push(format!("--{long}"));
        }
        if let Some(short) = arg.get_short() {
            result.push(format!("-{short}"));
        }
    }
    (result, None)
}
fn local_ids(kind: &str, config: Option<&Path>, data: Option<&Path>) -> Vec<String> {
    if kind == "printer" {
        let path = config
            .map(Path::to_owned)
            .or_else(|| std::env::var_os("DUTCHMAN_PRINT_CONFIG").map(PathBuf::from))
            .or_else(|| crate::config::default_path().ok());
        return path
            .and_then(|p| crate::config::Config::load(&p).ok())
            .map(|c| c.printers.into_iter().take(64).map(|p| p.id).collect())
            .unwrap_or_default();
    }
    let root = data
        .map(Path::to_owned)
        .or_else(|| std::env::var_os("DUTCHMAN_PRINT_DATA").map(PathBuf::from))
        .unwrap_or_else(|| std::env::temp_dir().join("dutchman-print"));
    if kind == "job" {
        return std::fs::read_dir(root)
            .ok()
            .into_iter()
            .flatten()
            .take(1024)
            .filter_map(Result::ok)
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|id| crate::validate_job_id(id).is_ok())
            .take(512)
            .collect();
    }
    let path = root.join("queue.json");
    if !std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_file() && m.len() <= 1 << 20) {
        return Vec::new();
    }
    let mut bytes = Vec::new();
    let read =
        std::fs::File::open(path).and_then(|file| file.take((1 << 20) + 1).read_to_end(&mut bytes));
    if read.is_err() || bytes.len() > 1 << 20 {
        return Vec::new();
    }
    let Ok(rows) = serde_json::from_slice::<Vec<serde_json::Value>>(&bytes) else {
        return Vec::new();
    };
    rows.iter()
        .take(100)
        .filter_map(|r| r.get("id").and_then(serde_json::Value::as_str))
        .filter(|id| crate::validate_job_id(id).is_ok())
        .map(str::to_owned)
        .collect()
}
fn roff(text: &str) -> String {
    // Every line is emitted as a macro argument, never as executable roff input.
    text.replace('\\', "\\e")
        .replace('"', "\\(dq")
        .replace(['\n', '\r'], " ")
        .replace('-', "\\-")
}
pub fn manpage(mut command: Command) -> Result<(), String> {
    command.build();
    let mut text = String::from(".TH DUTCHMAN-PRINT 1\n.SH NAME\ndutchman\\-print \\- local printer companion\n.SH SYNOPSIS\n.B dutchman\\-print [OPTIONS] COMMAND\n.SH DESCRIPTION\nRead, prepare, and explicitly confirm print jobs. Watch sends only status reads.\n.SH COMMANDS\n");
    describe(&command, "dutchman-print", &mut text);
    text.push_str(".SH ENVIRONMENT\n.TP\n.B NO_COLOR\nDisable watch colors.\n.TP\n.B DUTCHMAN_PRINT_PASSWORD\nService password; never pass it as a command argument.\n.SH EXIT STATUS\n0: success. 1: runtime failure or a watched job failed, was cancelled, or ended unresolved.\n2: invalid arguments. Watch interrupted by Ctrl-C exits 130.\n.SH SEE ALSO\n.B dutchman\\-print COMMAND \\-\\-help\n");
    write(&text)
}
fn describe(command: &Command, path: &str, text: &mut String) {
    text.push_str(&format!(".TP\n.B \"{}\"\n", roff(path)));
    if let Some(about) = command.get_about() {
        text.push_str(&format!(".B \"{}\"\n", roff(&about.to_string())));
    }
    for arg in command.get_arguments().filter(|a| !a.is_hide_set()) {
        let name = arg
            .get_long()
            .map(|s| format!("--{s}"))
            .unwrap_or_else(|| arg.get_id().as_str().to_owned());
        text.push_str(&format!(".TP\n.B \"{}\"\n", roff(&name)));
        if let Some(help) = arg.get_help() {
            text.push_str(&format!(".B \"{}\"\n", roff(&help.to_string())));
        }
    }
    for sub in command.get_subcommands().filter(|c| !c.is_hide_set()) {
        describe(sub, &format!("{path} {}", sub.get_name()), text);
    }
}
