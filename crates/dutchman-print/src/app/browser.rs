//! Only system openers; no shell and no address supplied by a remote peer.
use std::process::Stdio;
use std::time::Duration;

pub(super) fn file_url(path: &std::path::Path) -> String {
    let path = path.to_string_lossy().replace('\\', "/");
    let mut url = if path.starts_with('/') {
        "file://"
    } else {
        "file:///"
    }
    .to_owned();
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || b"/-._~:".contains(&byte) {
            url.push(char::from(byte));
        } else {
            url.push_str(&format!("%{byte:02X}"));
        }
    }
    url
}

pub(super) async fn open(url: &str) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    let mut command = tokio::process::Command::new("/usr/bin/open");
    #[cfg(windows)]
    let mut command = {
        // Do not search PATH or the current directory for rundll32.
        let system = std::env::var_os("SystemRoot")
            .ok_or("Cannot find Windows. Open the address in your browser.")?;
        let mut command = tokio::process::Command::new(
            std::path::PathBuf::from(system).join("System32/rundll32.exe"),
        );
        command.arg("url.dll,FileProtocolHandler");
        command
    };
    #[cfg(not(any(windows, target_os = "macos")))]
    let mut command = tokio::process::Command::new("xdg-open");
    command
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    let opened = tokio::time::timeout(Duration::from_secs(10), command.status()).await;
    if matches!(opened, Ok(Ok(status)) if status.success()) {
        Ok(())
    } else {
        Err(format!(
            "Cannot open the browser. Open {url} in your browser."
        ))
    }
}
