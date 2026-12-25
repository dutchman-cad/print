use super::{
    Check,
    ResultKind::{Broken, Fine},
};
use crate::{
    backend::{Backend, Error, PrinterState},
    config::{Config, Printer},
};
use futures_util::{stream::FuturesUnordered, StreamExt as _};
use std::{net::SocketAddr, sync::Arc, time::Duration};

pub(super) async fn check(config: Option<&Config>) -> Vec<Check> {
    let Some(config) = config else {
        return vec![Check::unknown(
            "printers",
            "Printer checks need a valid config.",
            "Fix config-file first, then run doctor again.",
        )];
    };
    let mut pending = FuturesUnordered::new();
    for (i, printer) in config.printers.iter().enumerate() {
        pending.push(one(config, printer, i + 1));
    }
    let mut groups = Vec::new();
    while let Some(group) = pending.next().await {
        groups.push(group);
    }
    groups.sort_by_key(|(number, _)| *number);
    if groups.is_empty() {
        return vec![Check::unknown(
            "printers",
            "No printers are configured.",
            "Run init --add to configure a printer, or keep using the empty fleet.",
        )];
    }
    groups.into_iter().flat_map(|(_, checks)| checks).collect()
}

fn endpoint(printer: &Printer) -> Option<(String, u16)> {
    if let Some(url) = &printer.url {
        let uri: hyper::Uri = url.parse().ok()?;
        let host = uri
            .host()?
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_owned();
        let port = uri
            .port_u16()
            .unwrap_or(if uri.scheme_str() == Some("https") {
                443
            } else {
                80
            });
        return Some((host, port));
    }
    let port = printer.port.unwrap_or(match printer.kind.as_deref()? {
        "bambu" => 8883,
        "elegoo-sdcp" if printer.profile.as_deref() == Some("centauri") => 80,
        "elegoo-sdcp" => 3030,
        "snapmaker-2" => 8080,
        "snapmaker-j1" => 8888,
        _ => return None,
    });
    Some((printer.host.clone()?, port))
}

async fn one(config: &Config, printer: &Printer, number: usize) -> (usize, Vec<Check>) {
    let prefix = format!("printer-{number}");
    let mut checks = Vec::new();
    if config.backend.kind == "simulated" {
        checks.push(Check::new(
            format!("{prefix}.connection"),
            Fine,
            "This printer is simulated; no network connection is needed.",
            "No change needed.",
        ));
    } else if printer.proxy.is_some() {
        checks.push(Check::unknown(format!("{prefix}.proxy"), "A configured proxy carries printer traffic; direct DNS and port probes were skipped.", "Check the proxy's reachability, credentials, CONNECT permission and certificate trust."));
    } else if let Some((host, port)) = endpoint(printer) {
        match tokio::time::timeout(
            Duration::from_secs(2),
            tokio::net::lookup_host((host.as_str(), port)),
        )
        .await
        {
            Ok(Ok(addresses)) => {
                let addresses: Vec<SocketAddr> = addresses.take(8).collect();
                if addresses.is_empty() {
                    checks.push(Check::new(
                        format!("{prefix}.dns"),
                        Broken,
                        "The printer name resolved to no addresses.",
                        "Correct the address in config or repair local DNS.",
                    ));
                } else {
                    checks.push(Check::new(
                        format!("{prefix}.dns"),
                        Fine,
                        "The printer address resolves.",
                        "No change needed.",
                    ));
                    let connects = async {
                        for address in addresses {
                            if tokio::net::TcpStream::connect(address).await.is_ok() {
                                return true;
                            }
                        }
                        false
                    };
                    let connected = tokio::time::timeout(Duration::from_secs(2), connects)
                        .await
                        .unwrap_or(false);
                    checks.push(Check::new(format!("{prefix}.port"), if connected { Fine } else { Broken },
                        if connected { "The configured TCP port accepts a connection." } else { "The printer port refused a connection or did not answer within two seconds." },
                        if connected { "No change needed; this does not establish authentication." } else { "Check power, the configured port, the local network and firewall permissions." }));
                }
            }
            _ => checks.push(Check::new(
                format!("{prefix}.dns"),
                Broken,
                "The printer name could not be resolved within two seconds.",
                "Check the address, local DNS, VPN and network connection.",
            )),
        }
    } else {
        checks.push(Check::unknown(
            format!("{prefix}.port"),
            "A separate port probe is not supported yet for this address.",
            "Use the protocol check below and check the configured address.",
        ));
    }
    if config.backend.kind != "simulated" && printer.proxy.is_none() {
        let environment = [
            "HTTP_PROXY",
            "HTTPS_PROXY",
            "ALL_PROXY",
            "http_proxy",
            "https_proxy",
            "all_proxy",
        ]
        .iter()
        .any(|key| std::env::var_os(key).is_some());
        checks.push(if environment {
            Check::unknown(format!("{prefix}.proxy"), "Proxy environment variables are set; Print uses only the configured printer proxy.", "Check whether your network requires printer.proxy; do not paste proxy URLs into an issue.")
        } else { Check::new(format!("{prefix}.proxy"), Fine, "No printer proxy or proxy environment setting was found.", "No change needed.") });
    }
    let backend: Result<Arc<dyn Backend>, String> = if config.backend.kind == "simulated" {
        let mut single = config.clone();
        single.printers = vec![printer.clone()];
        crate::simulated::Simulated::new(single, Arc::new(crate::simulated::WallClock))
            .map(|b| Arc::new(b) as Arc<dyn Backend>)
    } else {
        let mut single = config.clone();
        single.printers = vec![printer.clone()];
        crate::printers::Printers::one_shot(single).map(|b| Arc::new(b) as Arc<dyn Backend>)
    };
    match backend {
        Ok(backend) => {
            checks.extend(
                reads(
                    backend.as_ref(),
                    &printer.id,
                    &prefix,
                    printer.kind.as_deref(),
                )
                .await,
            );
            // Ends telemetry workers without restoring/saving state or running reconciliation.
            let _ = tokio::time::timeout(Duration::from_secs(1), backend.shutdown()).await;
        }
        Err(_) => checks.push(Check::new(
            format!("{prefix}.protocol"),
            Broken,
            "The read-only printer connection could not be initialized.",
            "Run config-check --slicer; check certificate trust and the configured printer kind.",
        )),
    }
    checks.push(Check::unknown(format!("{prefix}.clock-difference"), "Printer clock comparison is not supported yet by the normalized status report.", "Compare the printer's clock with this computer and enable automatic time synchronization where available."));
    (number, checks)
}

pub(super) async fn reads(
    backend: &dyn Backend,
    id: &str,
    prefix: &str,
    kind: Option<&str>,
) -> Vec<Check> {
    let mut previous = None;
    let mut checks = Vec::new();
    for step in 1..=2 {
        let result = tokio::time::timeout(Duration::from_secs(4), backend.printer(id)).await;
        let (status, message, advice) = match result {
            Ok(Ok(printer)) if printer.state != PrinterState::Offline => {
                let stable = previous.is_none_or(|state| state == printer.state);
                previous = Some(printer.state);
                if matches!(printer.state, PrinterState::Error | PrinterState::Attention) {
                    (Broken, "The printer reports an error or needs attention.", "Inspect the printer's screen and follow its instructions before attempting a job.")
                } else if stable {
                    (Fine, "The configured protocol returned a readable status within four seconds.", "Compare the reported machine with the printer's screen; no machine action is needed.")
                } else {
                    (super::ResultKind::LookAtThis, "The printer changed state between the two reads.", "Check the printer's screen and run doctor again if the change was unexpected.")
                }
            }
            Ok(Err(Error::Authentication)) => {
                (Broken, "The printer rejected sign-in.", credentials(kind))
            }
            Ok(Ok(printer)) if printer.detail.as_deref().is_some_and(authentication) => {
                (Broken, "The printer rejected sign-in.", credentials(kind))
            }
            Err(_) => (
                Broken,
                "The status read exceeded its four-second deadline.",
                "Check the printer's power and network; other printers are checked independently.",
            ),
            _ => (
                Broken,
                "The printer did not return usable status for the configured protocol.",
                credentials(kind),
            ),
        };
        checks.push(Check::new(
            format!("{prefix}.status-{step}"),
            status,
            message,
            advice,
        ));
    }
    // A valid normalized reply establishes protocol compatibility, not physical identity.
    checks.push(Check::unknown(
        format!("{prefix}.machine-identity"),
        "Independent machine model and serial verification is not supported yet.",
        "Compare the configured kind and machine identity with the printer's own screen.",
    ));
    checks
}
fn authentication(detail: &str) -> bool {
    let detail = detail.to_ascii_lowercase();
    ["authentication", "unauthorized", "sign-in", "forbidden"]
        .iter()
        .any(|word| detail.contains(*word))
}
fn credentials(kind: Option<&str>) -> &'static str {
    match kind {
        Some("prusalink") => "Check PrusaLink's address, API key or digest username and password, and certificate trust.",
        Some("octoprint") => "Check the OctoPrint address and user or application API key; confirm OctoPrint can read its printer.",
        Some("moonraker" | "snapmaker-u1") => "Check the Moonraker address, API key or trusted-client settings, and Klipper connection.",
        Some("duet" | "duet-sbc") => "Check the Duet address, password and standalone versus SBC kind; confirm its web interface is available.",
        Some("repetier") => "Check the Repetier-Server address, API key and printer slug.",
        Some("bambu") => "Check LAN mode, address, serial, access code and pinned certificate; keep cloud credentials out of config.",
        Some("elegoo-sdcp") => "Check the SDCP address, profile and mainboard ID; confirm the printer supports that SDCP profile.",
        Some("snapmaker-2") => "Check the Snapmaker address and token, and approve access on its touchscreen.",
        Some("snapmaker-j1") => "Check the Snapmaker address and SACP port; this connection monitors installed modules only.",
        _ => "Check the simulated printer's offline setting and configured fault.",
    }
}
