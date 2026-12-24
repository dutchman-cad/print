//! Which addresses in a browser mean this service.
//!
//! A web page elsewhere can point its own name at this computer. The browser then takes the
//! service for a part of that page, which could read the jobs and send commands. A password keeps
//! it out, because a browser sends it to the real address only. Without one, the name must be known.

use axum::body::HttpBody as _;
use axum::extract::Request;
use axum::http::{header, uri::Authority, HeaderMap, HeaderValue, Method, Uri};
use std::sync::OnceLock;

pub(crate) const REFUSAL: &str = "Use this computer's IP address or its own name, set DUTCHMAN_PRINT_PASSWORD, or start the service with --public-origin for this address.";

pub(crate) const JSON_ONLY: &str =
    "Send this request with Content-Type: application/json, or without a body.";

/// Whether the request comes from a program or from one of this service's own pages. A page
/// elsewhere can also send to this computer's address, but its browser then says where from.
pub(crate) fn sent_from_here(headers: &HeaderMap, public_origin: &[String]) -> bool {
    let from =
        |headers: &HeaderMap| dutchman_serve::hardening::allowed_origin(headers, public_origin);
    from(headers)
        && headers.get_all(header::ORIGIN).iter().count() <= 1
        && headers.get_all(header::REFERER).iter().all(|page| {
            let Some(origin) = page
                .to_str()
                .ok()
                .and_then(|page| page.parse::<Uri>().ok())
                .and_then(|page| Some(format!("{}://{}", page.scheme_str()?, page.authority()?)))
                .and_then(|origin| HeaderValue::from_str(&origin).ok())
            else {
                return false;
            };
            let mut same = HeaderMap::new();
            if let Some(host) = headers.get(header::HOST) {
                same.insert(header::HOST, host.clone());
            }
            same.insert(header::ORIGIN, origin);
            from(&same)
        })
}

/// Whether a command has a body that any web page may send without asking first, such as a form.
/// Uploads take files instead of JSON, and check their own types.
pub(crate) fn plain_form(request: &Request) -> bool {
    if !matches!(*request.method(), Method::POST | Method::DELETE)
        || ["/api/v1/jobs", "/slicer/api/files/local"].contains(&request.uri().path())
    {
        return false;
    }
    let mut kinds = request.headers().get_all(header::CONTENT_TYPE).iter();
    match (kinds.next(), kinds.next()) {
        (None, _) => !request.body().is_end_stream(),
        (Some(kind), None) => !kind.to_str().is_ok_and(|kind| {
            let kind = kind.split(';').next().unwrap_or_default();
            kind.trim().eq_ignore_ascii_case("application/json")
        }),
        _ => true,
    }
}

/// Whether the request names this computer or a configured public origin.
pub(crate) fn known(headers: &HeaderMap, config: &crate::ServerConfig) -> bool {
    static NAME: OnceLock<String> = OnceLock::new();
    let own = NAME.get_or_init(name);
    known_as(headers, &config.public_origin, own, config.on_network)
}

#[cfg(unix)]
fn name() -> String {
    let system = rustix::system::uname();
    system.nodename().to_string_lossy().into_owned()
}
#[cfg(windows)]
fn name() -> String {
    // COMPUTERNAME holds only the first 15 characters.
    use winapi_util::sysinfo::{get_computer_name, ComputerNameKind};
    get_computer_name(ComputerNameKind::DnsHostname)
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn known_as(headers: &HeaderMap, public_origin: &[String], own: &str, on_network: bool) -> bool {
    let mut sent = headers.get_all(header::HOST).iter();
    // Browsers always send Host. Like the origin check, allow tools that do not.
    let Some(value) = sent.next() else {
        return true;
    };
    let Some(authority) = value
        .to_str()
        .ok()
        .filter(|text| sent.next().is_none() && !text.contains('@'))
        .and_then(|text| text.parse::<Authority>().ok())
    else {
        return false;
    };
    let host = plain(authority.host());
    let bare = host
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(&host);
    // An address cannot be pointed anywhere else.
    if bare.parse::<std::net::IpAddr>().is_ok() || bare == "localhost" {
        return true;
    }
    let own = plain(own);
    let short = own.split('.').next().unwrap_or_default();
    let mine = !short.is_empty()
        && (host == own
            || host == short
            // Names with these endings exist only on the local network.
            || host.strip_prefix(short).is_some_and(|ending| {
                [".local", ".lan", ".internal", ".home.arpa"].contains(&ending)
            }));
    // A computer can have another local name than the one it gives itself, such as on a Mac or after
    // a rename. Only a device on the same network can take such a name, and when the service
    // listens there, that device can reach it anyway.
    let local = on_network
        && host
            .strip_suffix(".local")
            .is_some_and(|name| !name.is_empty() && !name.contains('.'));
    mine || local
        || public_origin.iter().any(|origin| {
            origin
                .parse::<Uri>()
                .ok()
                .and_then(|uri| uri.host().map(plain))
                .is_some_and(|public| public == host)
        })
}

fn plain(name: &str) -> String {
    name.trim_end_matches('.').to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn known_to(own: &str, host: &str) -> bool {
        let mut headers = HeaderMap::new();
        headers.insert(header::HOST, host.parse().unwrap());
        known_as(&headers, &["https://cad.example.org".into()], own, false)
    }

    #[test]
    fn addresses_own_names_and_public_origins_are_known() {
        for host in [
            "127.0.0.1:8730",
            "192.168.1.20:8730",
            "[::1]:8730",
            "[fd00::12]",
            "localhost:8730",
            "LocalHost.",
            "farmbox:8730",
            "FarmBox.local:8730",
            "farmbox.local.:8730",
            "farmbox.lan",
            "farmbox.home.arpa",
            "cad.example.org",
            "CAD.example.org:443",
        ] {
            assert!(known_to("farmbox", host), "{host}");
            assert!(known_to("FarmBox.local", host), "{host}");
        }
        assert!(known_to("shop.example.net", "shop.example.net:8730"));
        assert!(known_as(&HeaderMap::new(), &[], "", false));
    }

    #[test]
    fn other_names_are_not_known() {
        for host in [
            "evil.example:8730",
            "127.0.0.1.evil.example",
            "localhost.evil.example",
            "farmbox.evil.example",
            "farmboxx",
            "farmbox.local.evil.example",
            "printbox.local",
            "cad.example.org.evil.example",
            "user@127.0.0.1",
            "",
            ".local",
            "example.net",
        ] {
            for own in ["farmbox", "farmbox.example.net", ""] {
                assert!(!known_to(own, host), "{own}: {host}");
            }
        }
        // Two names in one request are not guessed at.
        let mut headers = HeaderMap::new();
        headers.append(header::HOST, "127.0.0.1".parse().unwrap());
        headers.append(header::HOST, "evil.example".parse().unwrap());
        assert!(!known_as(&headers, &[], "farmbox", true));
    }

    #[test]
    fn any_local_name_is_known_when_the_service_is_on_the_network() {
        for (host, expected) in [
            ("printbox.local:8730", true),
            ("PrintBox-2.local.", true),
            ("sub.printbox.local", false),
            (".local", false),
            ("printbox.lan", false),
            ("printbox.local.evil.example", false),
        ] {
            let mut headers = HeaderMap::new();
            headers.insert(header::HOST, host.parse().unwrap());
            assert_eq!(known_as(&headers, &[], "farmbox", true), expected, "{host}");
            assert!(!known_as(&headers, &[], "farmbox", false), "{host}");
        }
    }

    #[test]
    fn this_computer_knows_its_name() {
        assert!(!name().is_empty());
    }
}
