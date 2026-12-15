//! Change proxy variables only in a dedicated test process, never in a shared runtime.
pub async fn check_in_child() -> bool {
    const MARKER: &str = "DUTCHMAN_PROXY_ENVIRONMENT_TEST_CHILD";
    if std::env::var_os(MARKER).is_some() {
        return false;
    }
    let proxy = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", proxy.local_addr().unwrap());
    let mut command = tokio::process::Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", "proxy_environment_is_ignored", "--nocapture"])
        .env(MARKER, "1")
        .env("NO_PROXY", "")
        .env("no_proxy", "")
        .kill_on_drop(true);
    for variable in [
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "http_proxy",
        "https_proxy",
        "all_proxy",
    ] {
        command.env(variable, &address);
    }
    let output = tokio::time::timeout(std::time::Duration::from_secs(90), command.output())
        .await
        .expect("proxy environment child timed out")
        .unwrap();
    assert!(
        output.status.success(),
        "proxy environment child failed:\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(100), proxy.accept())
            .await
            .is_err(),
        "client contacted an environment proxy"
    );
    true
}
