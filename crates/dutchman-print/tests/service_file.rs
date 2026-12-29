//! `service-file` writes files that name the same paths `serve` would use, and nothing else.
//! No service manager is run; the files are parsed back here.
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use std::path::Path;
use std::process::{Command, Output, Stdio};

use dutchman_print::service_file::{render, steps, Service, System};

const PASSWORD: &str = "service-file-test-secret-41c9";

fn service(program: &str, config: &str, data: &str) -> Service {
    Service {
        program: program.into(),
        chooser: Vec::new(),
        config: config.into(),
        data: data.into(),
        listen: "127.0.0.1:8730".into(),
        log: "/Users/maker/Library/Logs/dutchman-print.log".into(),
        log_file: None,
        user: "WORKSHOP\\maker".into(),
    }
}

#[test]
fn an_appimage_is_started_by_its_own_file() {
    let mut service = service("/home/maker/Print.AppImage", "/c.toml", "/data");
    service.chooser = vec!["--run".into(), "dutchman-print".into()];
    let mut expected = arguments(&service);
    expected.splice(1..1, service.chooser.clone());
    let unit = render(System::Systemd, &service).unwrap();
    assert_eq!(read_unit(&unit), expected);
}

fn arguments(service: &Service) -> Vec<String> {
    [
        &service.program,
        "--config",
        &service.config,
        "--data-dir",
        &service.data,
        "serve",
        "--listen",
        &service.listen,
    ]
    .map(str::to_owned)
    .to_vec()
}

/// Splits an ExecStart value as systemd documents it: quotes, backslashes, `%%`, and `$$`.
fn read_unit(unit: &str) -> Vec<String> {
    let lines: Vec<_> = unit
        .lines()
        .filter_map(|line| line.strip_prefix("ExecStart="))
        .collect();
    assert_eq!(lines.len(), 1);
    let mut words = Vec::new();
    let mut chars = lines[0].chars().peekable();
    while chars.next_if_eq(&'"').is_some() {
        let mut word = String::new();
        loop {
            match chars.next().unwrap() {
                '"' => break,
                '\\' => {
                    let next = chars.next().unwrap();
                    assert!(matches!(next, '"' | '\\'), "Unknown escape \\{next}");
                    word.push(next);
                }
                '%' => {
                    assert_eq!(chars.next(), Some('%'), "A specifier would be replaced");
                    word.push('%');
                }
                // Variables are replaced in arguments, but not in the program path.
                '$' if !words.is_empty() => {
                    assert_eq!(chars.next(), Some('$'), "A variable would be replaced");
                    word.push('$');
                }
                c => word.push(c),
            }
        }
        words.push(word);
        assert!(matches!(chars.next(), None | Some(' ')));
    }
    assert_eq!(chars.next(), None);
    words
}

/// The text of every element, by name and in order. Refuses unbalanced tags and stray markup.
fn read_xml(xml: &str) -> Vec<(String, String)> {
    let mut found = Vec::new();
    let mut open: Vec<String> = Vec::new();
    let mut rest = xml;
    let mut text = String::new();
    while let Some(at) = rest.find('<') {
        text.push_str(&rest[..at]);
        rest = &rest[at..];
        if let Some(comment) = rest.strip_prefix("<!--") {
            let (body, after) = comment.split_once("-->").unwrap();
            assert!(!body.contains("--"));
            rest = after;
            continue;
        }
        let (tag, after) = rest[1..].split_once('>').unwrap();
        rest = after;
        if tag.starts_with(['?', '!']) || tag.ends_with('/') {
            continue;
        }
        if let Some(name) = tag.strip_prefix('/') {
            assert_eq!(open.pop().as_deref(), Some(name));
            found.push((name.to_owned(), unescape(&text)));
        } else {
            open.push(tag.split(' ').next().unwrap().to_owned());
        }
        text.clear();
    }
    assert!(open.is_empty(), "Unclosed: {open:?}");
    assert_eq!(rest.trim(), "");
    found
}

fn unescape(text: &str) -> String {
    let mut parts = text.split('&');
    let mut plain = parts.next().unwrap().to_owned();
    assert!(!plain.contains('>'));
    for part in parts {
        let (name, after) = part.split_once(';').unwrap();
        plain.push(match name {
            "amp" => '&',
            "lt" => '<',
            "gt" => '>',
            "quot" => '"',
            _ => {
                let code = name.strip_prefix("#x").unwrap();
                char::from_u32(u32::from_str_radix(code, 16).unwrap()).unwrap()
            }
        });
        plain.push_str(after);
    }
    plain
}

fn elements(found: &[(String, String)], name: &str) -> Vec<String> {
    found
        .iter()
        .filter(|(found, _)| found == name)
        .map(|(_, text)| text.clone())
        .collect()
}

/// Splits a Windows command line by the documented backslash and quote rules.
fn read_windows_arguments(line: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let (mut quoted, mut started, mut backslashes) = (false, false, 0);
    for c in line.chars() {
        if c == '\\' {
            backslashes += 1;
            started = true;
            continue;
        }
        if c == '"' {
            word.push_str(&"\\".repeat(backslashes / 2));
            if backslashes % 2 == 1 {
                word.push('"');
            } else {
                quoted = !quoted;
            }
            started = true;
        } else {
            word.push_str(&"\\".repeat(backslashes));
            if c == ' ' && !quoted {
                if started {
                    words.push(std::mem::take(&mut word));
                }
                started = false;
            } else {
                word.push(c);
                started = true;
            }
        }
        backslashes = 0;
    }
    assert!(!quoted, "Unclosed quote");
    word.push_str(&"\\".repeat(backslashes));
    if started {
        words.push(word);
    }
    words
}

#[test]
fn each_system_matches_its_golden_file() {
    let unit = service(
        "/opt/print/dutchman-print",
        "/home/maker/.config/dutchman-print/config.toml",
        "/home/maker/print data",
    );
    assert_eq!(
        render(System::Systemd, &unit).unwrap(),
        include_str!("golden/service-file/dutchman-print.service")
    );
    let agent = service(
        "/usr/local/bin/dutchman-print",
        "/Users/maker/Library/Application Support/dutchman-print/config.toml",
        "/Users/maker/print data",
    );
    assert_eq!(
        render(System::Launchd, &agent).unwrap(),
        include_str!("golden/service-file/dutchman-print.plist")
    );
    let task = service(
        r"C:\Program Files\Dutchman Print\dutchman-print.exe",
        r"C:\Users\maker\AppData\Roaming\dutchman-print\config.toml",
        r"D:\print data\",
    );
    assert_eq!(
        render(System::WindowsTask, &task).unwrap(),
        include_str!("golden/service-file/dutchman-print.xml")
    );
}

#[test]
fn difficult_paths_read_back_unchanged() {
    for name in [
        "two  spaces",
        "double\"quote",
        "single'quote",
        "100% done",
        "%h and %%",
        "$HOME and ${HOME} and $$",
        "R&D <new> &amp;",
        "back\\slash\\",
        "\\\"mixed\\\\\"",
        "Werkstätte 工房 🖨",
        "; # [x] = -->",
    ] {
        let service = service(
            &format!("/opt/{name}/dutchman-print"),
            &format!("/home/{name}/config.toml"),
            &format!("/data/{name}"),
        );
        let expected = arguments(&service);

        // systemd does not accept quotes and backslashes in the program path, only after it.
        if name.contains(['\'', '"', '\\']) {
            let err = render(System::Systemd, &service).unwrap_err();
            assert!(err.contains("The program path"), "{err}");
            let plain = Service {
                program: "/opt/p".into(),
                chooser: Vec::new(),
                config: service.config.clone(),
                data: service.data.clone(),
                listen: service.listen.clone(),
                log: String::new(),
                log_file: None,
                user: String::new(),
            };
            let unit = render(System::Systemd, &plain).unwrap();
            assert_eq!(read_unit(&unit), arguments(&plain), "{name}");
        } else {
            let unit = render(System::Systemd, &service).unwrap();
            assert_eq!(read_unit(&unit), expected, "{name}");
        }

        let plist = read_xml(&render(System::Launchd, &service).unwrap());
        let strings = elements(&plist, "string");
        // The label is first, and the two log paths are last.
        assert_eq!(strings[1..strings.len() - 2], expected, "{name}");

        // Windows would replace a %NAME% pair, so those are refused instead.
        if name.matches('%').count() > 1 {
            continue;
        }
        let task = render(System::WindowsTask, &service).unwrap();
        assert!(task.is_ascii(), "{name}");
        let task = read_xml(&task);
        assert_eq!(elements(&task, "Command"), [service.program.as_str()]);
        assert_eq!(
            read_windows_arguments(&elements(&task, "Arguments")[0]),
            expected[1..],
            "{name}"
        );
    }
}

#[test]
fn control_characters_are_refused_for_every_system() {
    for system in [System::Systemd, System::Launchd, System::WindowsTask] {
        for bad in ["\n", "\r", "\t", "\0", "\u{1b}", "\u{7f}", "\u{85}"] {
            let path = format!("/a{bad}b");
            for (what, service) in [
                ("program", service(&path, "/c", "/d")),
                ("config", service("/p", &path, "/d")),
                ("data folder", service("/p", "/c", &path)),
            ] {
                let err = render(system, &service).unwrap_err();
                assert!(err.contains(what), "{err}");
                assert!(err.contains("control character"), "{err}");
                assert!(!err.contains(bad), "{err:?}");
            }
        }
    }
}

#[test]
fn paths_a_windows_task_would_replace_are_refused() {
    for path in [r"C:\%TEMP%\x", r"C:\$(Arg0)\x"] {
        let service = service("p", "c", path);
        let err = render(System::WindowsTask, &service).unwrap_err();
        assert!(err.contains("not supported yet"), "{err}");
        assert!(render(System::Systemd, &service).is_ok());
    }
}

#[test]
fn commands_quote_the_file_and_skip_copying_it_onto_itself() {
    let service = service("/p", "/c", "/d");
    let text = steps(System::Systemd, Some("/x/it's.service"), false, &service);
    assert!(text.contains(r"cp '/x/it'\''s.service' ~/.config/systemd/user/dutchman-print.service"));
    for system in [System::Systemd, System::Launchd] {
        let text = steps(system, Some("/x/y"), true, &service);
        assert!(!text.contains("cp "), "{text}");
    }
    for (system, expected) in [
        (
            System::Systemd,
            vec![
                "systemctl --user enable --now dutchman-print.service",
                "journalctl --user -u dutchman-print.service",
                "systemctl --user disable --now dutchman-print.service",
            ],
        ),
        (
            System::Launchd,
            vec!["launchctl bootstrap ", "tail -f ", "launchctl bootout "],
        ),
        (
            System::WindowsTask,
            vec![
                "schtasks /Create /TN dutchman-print /XML \"dutchman-print.xml\"",
                "schtasks /Run ",
                "schtasks /Query ",
                "schtasks /Delete ",
            ],
        ),
    ] {
        let text = steps(system, None, false, &service);
        let guide = include_str!("../../../docs/print.md");
        for command in expected {
            assert!(text.contains(command), "{text}");
            assert!(
                guide.contains(command.trim_end()),
                "Not in guide: {command}"
            );
        }
        assert!(!text.contains("sudo"));
    }
}

/// Runs `service-file` with every folder inside `dir`.
fn run(dir: &Path, before: &[&str], after: &[&str]) -> Output {
    command(dir, before, after).output().unwrap()
}

fn command(dir: &Path, before: &[&str], after: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_dutchman-print"));
    for name in ["CONFIG", "DATA", "LISTEN", "USER", "PUBLIC_ORIGIN"] {
        command.env_remove(format!("DUTCHMAN_PRINT_{name}"));
    }
    command
        .args(before)
        .arg("service-file")
        .args(after)
        .current_dir(dir)
        .env("HOME", dir)
        .env("USERNAME", "maker")
        .env("USERDOMAIN", "WORKSHOP")
        .env("DUTCHMAN_PRINT_PASSWORD", PASSWORD)
        .stdin(Stdio::null());
    command
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn listing(dir: &Path) -> Vec<std::ffi::OsString> {
    let mut names: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    names.sort();
    names
}

#[test]
fn relative_paths_become_absolute_and_the_password_stays_out() {
    let dir = tempfile::tempdir().unwrap();
    for system in ["systemd", "launchd", "windows-task"] {
        // A Windows program path has backslashes, which systemd does not accept.
        if cfg!(windows) && system == "systemd" {
            continue;
        }
        let out = run(
            dir.path(),
            &["--config", "my config.toml", "--data-dir", "jobs"],
            &["--for", system, "--listen", "127.0.0.1:9001"],
        );
        let (stdout, stderr) = (text(&out.stdout), text(&out.stderr));
        assert!(out.status.success(), "{stderr}");
        assert!(!stdout.contains(PASSWORD) && !stderr.contains(PASSWORD));
        assert!(stderr.contains("Service password"), "{stderr}");
        let words = match system {
            "systemd" => read_unit(&stdout)[1..].to_vec(),
            "launchd" => {
                let strings = elements(&read_xml(&stdout), "string");
                strings[2..strings.len() - 2].to_vec()
            }
            _ => read_windows_arguments(&elements(&read_xml(&stdout), "Arguments")[0]),
        };
        // The program sees its folder with links resolved, as on macOS.
        let dir = dir.path().canonicalize().unwrap();
        assert_eq!(words[0], "--config");
        assert!(Path::new(&words[1]).is_absolute());
        assert!(words[1].ends_with("my config.toml"));
        assert!(Path::new(&words[3]).is_absolute());
        assert!(words[3].ends_with("jobs"));
        if cfg!(unix) {
            assert_eq!(Path::new(&words[1]), dir.join("my config.toml"));
            assert_eq!(Path::new(&words[3]), dir.join("jobs"));
        }
        assert_eq!(words[4..], ["serve", "--listen", "127.0.0.1:9001"]);
    }
    assert!(listing(dir.path()).is_empty(), "Something was written");
}

#[cfg(unix)]
#[test]
fn environment_and_defaults_match_serve() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("env.toml");
    let data = dir.path().join("env-data");
    let out = command(dir.path(), &[], &["--for", "systemd"])
        .env("DUTCHMAN_PRINT_CONFIG", &config)
        .env("DUTCHMAN_PRINT_DATA", &data)
        .env("DUTCHMAN_PRINT_LISTEN", "[::1]:9002")
        .output()
        .unwrap();
    let words = read_unit(&text(&out.stdout));
    assert_eq!(Path::new(&words[2]), config);
    assert_eq!(Path::new(&words[4]), data);
    assert_eq!(words[7], "[::1]:9002");

    let help = |name: &str| {
        let out = Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
            .args([name, "-h"])
            .env_remove("DUTCHMAN_PRINT_LISTEN")
            .env("COLUMNS", "200")
            .output()
            .unwrap();
        text(&out.stdout)
    };
    for name in ["serve", "service-file"] {
        assert!(help(name).contains("[default: 127.0.0.1:8730]"), "{name}");
    }
    let out = run(dir.path(), &[], &["--for", "systemd"]);
    let words = read_unit(&text(&out.stdout));
    assert_eq!(words[7], "127.0.0.1:8730");
    assert_eq!(
        Path::new(&words[4]),
        std::env::temp_dir().join("dutchman-print")
    );
    assert!(text(&out.stderr).contains("--data-dir"));
}

#[test]
fn an_existing_file_is_kept_unless_forced() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("print.plist");
    std::fs::write(&path, "keep").unwrap();
    let args = ["--for", "launchd", "--output", "print.plist"];
    let out = run(dir.path(), &[], &args);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    let stderr = text(&out.stderr);
    assert!(stderr.contains("already exists. Use --force"), "{stderr}");
    assert!(!stderr.contains("launchctl"), "{stderr}");
    assert_eq!(std::fs::read(&path).unwrap(), b"keep");

    let out = run(dir.path(), &[], &[&args[..], &["--force"]].concat());
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(out.stdout.is_empty());
    let strings = elements(
        &read_xml(&std::fs::read_to_string(&path).unwrap()),
        "string",
    );
    assert_eq!(strings.len(), 11);
    assert_eq!(listing(dir.path()), ["print.plist"]);
}

#[cfg(unix)]
#[test]
fn refused_paths_write_nothing() {
    use std::os::unix::ffi::OsStrExt as _;
    let dir = tempfile::tempdir().unwrap();
    let not_text = std::ffi::OsStr::from_bytes(b"bad\xff");
    for system in ["systemd", "launchd", "windows-task"] {
        let args = ["--for", system, "--output", "new/file"];
        let out = run(dir.path(), &["--data-dir", "a\nb"], &args);
        assert_eq!(out.status.code(), Some(1));
        assert!(text(&out.stderr).contains("control character"));
        let out = command(dir.path(), &[], &args)
            .env("DUTCHMAN_PRINT_CONFIG", not_text)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1));
        assert!(text(&out.stderr).contains("not plain text"));
        let out = run(dir.path(), &[], &["--for", system, "--output", "a\u{1b}b"]);
        assert_eq!(out.status.code(), Some(1));
        assert!(text(&out.stderr).contains("control character"));
    }
    let out = command(dir.path(), &[], &["--for", "windows-task"])
        .env_remove("USERNAME")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    assert!(text(&out.stderr).contains("USERNAME"));
    assert!(listing(dir.path()).is_empty(), "Something was written");
}

fn with_log(mut service: Service, path: &str) -> Service {
    service.log_file = Some(path.into());
    service
}

#[test]
fn a_log_file_matches_its_golden_file_on_each_system() {
    let unit = service(
        "/opt/print/dutchman-print",
        "/home/maker/.config/dutchman-print/config.toml",
        "/home/maker/print data",
    );
    assert_eq!(
        render(
            System::Systemd,
            &with_log(unit, "/home/maker/print logs/print.log")
        )
        .unwrap(),
        include_str!("golden/service-file/dutchman-print-log.service")
    );
    let agent = service(
        "/usr/local/bin/dutchman-print",
        "/Users/maker/Library/Application Support/dutchman-print/config.toml",
        "/Users/maker/print data",
    );
    // launchd stores no second copy, although a path for one is known.
    assert_eq!(
        render(
            System::Launchd,
            &with_log(agent, "/Users/maker/print logs/print.log")
        )
        .unwrap(),
        include_str!("golden/service-file/dutchman-print-log.plist")
    );
    let task = service(
        r"C:\Program Files\Dutchman Print\dutchman-print.exe",
        r"C:\Users\maker\AppData\Roaming\dutchman-print\config.toml",
        r"D:\print data\",
    );
    assert_eq!(
        render(
            System::WindowsTask,
            &with_log(task, r"D:\print logs\print.log")
        )
        .unwrap(),
        include_str!("golden/service-file/dutchman-print-log.xml")
    );
}

#[test]
fn log_file_paths_are_quoted_or_refused_and_the_steps_read_them() {
    let path = "/logs/it's $HOME & \"100%\"/print.log";
    let service = with_log(service("/p", "/c", "/d"), path);
    let unit = render(System::Systemd, &service).unwrap();
    assert_eq!(read_unit(&unit)[8..], ["--log-file", path]);
    let plist = read_xml(&render(System::Launchd, &service).unwrap());
    let strings = elements(&plist, "string");
    assert_eq!(strings[strings.len() - 2..], ["--log-file", path]);
    for system in [System::Systemd, System::Launchd] {
        let text = steps(system, None, false, &service);
        let follow = r#"tail -F '/logs/it'\''s $HOME & "100%"/print.log'"#;
        assert!(text.contains(follow), "{text}");
    }
    let text = steps(System::WindowsTask, None, false, &service);
    let read = "Get-Content -LiteralPath '/logs/it''s $HOME & \"100%\"/print.log' -Encoding UTF8";
    assert!(text.contains(read), "{text}");

    for bad in [r"C:\%TEMP%\x.log", r"C:\$(Arg0)\x.log"] {
        let service = with_log(self::service("p", "c", "d"), bad);
        let err = render(System::WindowsTask, &service).unwrap_err();
        assert!(err.contains("log file") && err.contains("not supported yet"));
    }
    for system in [System::Systemd, System::Launchd, System::WindowsTask] {
        let service = with_log(self::service("p", "c", "d"), "/a\nb.log");
        let err = render(system, &service).unwrap_err();
        assert!(err.contains("log file") && err.contains("control character"));
    }
}

#[test]
fn log_file_option_is_made_absolute_and_checked_as_serve_does() {
    let dir = tempfile::tempdir().unwrap();
    let before = ["--data-dir", "jobs"];
    for system in ["systemd", "launchd", "windows-task"] {
        if cfg!(windows) && system == "systemd" {
            continue;
        }
        let out = run(
            dir.path(),
            &before,
            &["--for", system, "--log-file", "print.log"],
        );
        let (stdout, stderr) = (text(&out.stdout), text(&out.stderr));
        assert!(out.status.success(), "{stderr}");
        let words = match system {
            "systemd" => read_unit(&stdout),
            "launchd" => elements(&read_xml(&stdout), "string"),
            _ => read_windows_arguments(&elements(&read_xml(&stdout), "Arguments")[0]),
        };
        assert_eq!(words[words.len() - 2], "--log-file");
        let path = Path::new(&words[words.len() - 1]);
        assert!(path.is_absolute() && path.ends_with("print.log"));
        assert!(!stdout.contains("StandardErrorPath"));
        if system == "windows-task" {
            assert!(stderr.contains("Get-Content"), "{stderr}");
            assert!(stderr.contains("access rules"), "{stderr}");
        }
    }
    for path in [".", "jobs/safety.json", "jobs/print.txt"] {
        std::fs::create_dir_all(dir.path().join("jobs")).unwrap();
        let out = run(dir.path(), &before, &["--log-file", path]);
        assert_eq!(out.status.code(), Some(1), "{path}");
        assert!(out.stdout.is_empty());
        assert!(text(&out.stderr).contains("as the log file"), "{path}");
    }
}
