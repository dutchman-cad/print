//! Shared synthetic CLI fixtures.
use serde_json::Value;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

pub const PRINTER: &str = "[[printers]]\nid = \"demo\"\nname = \"Demo\"\nmodel = \"Synthetic\"\n";

pub fn private(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
}
pub fn config(root: &Path, text: &str) -> PathBuf {
    let path = root.join("config.toml");
    private(&path, text);
    path
}
pub fn simulated(root: &Path, printer: &str) -> PathBuf {
    config(root, &format!("[backend]\nkind = \"simulated\"\n{printer}"))
}
pub fn model(path: &Path) {
    let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
    zip.start_file("3D/test.model", zip::write::SimpleFileOptions::default())
        .unwrap();
    zip.write_all(b"<model/>").unwrap();
    zip.finish().unwrap();
}
pub fn arguments(root: &Path, config: &Path) -> Vec<std::ffi::OsString> {
    vec![
        "--config".into(),
        config.into(),
        "--data-dir".into(),
        root.join("data").into(),
    ]
}
pub fn cli(root: &Path, config: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_dutchman-print"));
    command
        .args(arguments(root, config))
        .env_remove("DUTCHMAN_PRINT_PASSWORD")
        .stdin(Stdio::null());
    command
}
pub fn run(root: &Path, config: &Path, args: &[&str]) -> Output {
    cli(root, config).args(args).output().unwrap()
}
pub fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}
pub fn json(out: Output) -> Value {
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    serde_json::from_slice(&out.stdout).unwrap()
}

pub fn start(root: &Path, config: &Path) -> String {
    let part = root.join("part.3mf");
    model(&part);
    let out = run(
        root,
        config,
        &[
            "print",
            part.to_str().unwrap(),
            "--printer",
            "demo",
            "--bed-clear",
            "--yes",
            "--json",
        ],
    );
    let job = json(out);
    assert_eq!(job["state"], "printing");
    job["id"].as_str().unwrap().into()
}
pub fn state(root: &Path, config: &Path, id: &str) -> String {
    json(run(root, config, &["status", id]))["state"]
        .as_str()
        .unwrap()
        .into()
}
