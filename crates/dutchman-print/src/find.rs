//! `find`: lists printers that announce themselves with multicast DNS service discovery
//! (RFC 6762 and RFC 6763). It asks the standard question and reads the answers. It connects to
//! a device it finds only for `--identify` (see `identify`), never signs in to or commands one,
//! and treats every answer as untrusted.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::PathBuf;
use std::time::Duration;

use serde::Serialize;
use tokio::time::Instant;

use crate::config::Config;

mod identify;

use identify::{Probe, WEB, WEB_SERVICE};

/// The multicast DNS group and port every responder listens on (RFC 6762, section 3).
const MULTICAST: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(224, 0, 0, 251)), 5353);
/// The largest multicast DNS message (RFC 6762, section 17).
const MAX_PACKET: usize = 9000;
/// The longest name on the wire, with its length bytes (RFC 1035).
const MAX_NAME: usize = 255;
const MAX_JUMPS: usize = 16;
/// As many printers as one config holds.
const MAX_FOUND: usize = crate::config::MAX_PRINTERS;
const MAX_ADDRESSES: usize = 16;
const MAX_PATH: usize = 128;
/// How long `find` and `init` listen unless told otherwise.
pub(crate) const DEFAULT_SECONDS: u64 = 4;
/// Questions about incomplete answers, added when the search asks again.
const MAX_FOLLOW_UPS: usize = 32;

const TYPE_A: u16 = 1;
const TYPE_PTR: u16 = 12;
const TYPE_TXT: u16 = 16;
const TYPE_AAAA: u16 = 28;
const TYPE_SRV: u16 = 33;
const CLASS_IN: u16 = 1;

struct Service {
    kind: &'static str,
    title: &'static str,
    /// The first label of the service type; `_tcp.local` follows it.
    label: &'static str,
}

const SERVICES: [Service; 2] = [
    Service {
        kind: "octoprint",
        title: "OctoPrint",
        label: "_octoprint",
    },
    Service {
        kind: "moonraker",
        title: "Moonraker",
        label: "_moonraker",
    },
];

/// Every service the search asks for.
fn services() -> impl Iterator<Item = &'static Service> {
    SERVICES.iter().chain(std::iter::once(&WEB_SERVICE))
}

impl Service {
    fn name(&self) -> Name {
        [self.label, "_tcp", "local"]
            .iter()
            .map(|label| label.as_bytes().to_vec())
            .collect()
    }
}

#[derive(clap::Args)]
pub struct Flags {
    /// How long to listen, from 1 to 30 seconds.
    #[arg(long, default_value_t = DEFAULT_SECONDS, value_parser = clap::value_parser!(u64).range(1..=30))]
    pub seconds: u64,
    /// Also check devices with a web page for PrusaLink and Duet. Sends each one at most two
    /// plain GET requests, /api/version and /rr_model, without a key; at most 32 in total.
    #[arg(long)]
    pub identify: bool,
    #[arg(long)]
    pub json: bool,
}

/// One printer that announced itself.
#[derive(Debug, Serialize)]
pub struct Found {
    pub name: String,
    pub kind: &'static str,
    /// Its IP address, or null when no usable one was announced.
    pub address: Option<String>,
    /// The value for `init --url`, or null when Print cannot use the address.
    pub url: Option<String>,
    /// The id of the configured printer with this address and port.
    pub configured: Option<String>,
    /// The command that writes this printer's config, unless it is already configured.
    pub init: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub printers: Vec<Found>,
    /// Whether more printers answered than are listed.
    pub more: bool,
    /// What limited the result, and what to do next.
    pub notes: Vec<String>,
}

impl Report {
    pub fn text(&self) -> String {
        let mut text = String::new();
        for printer in &self.printers {
            text.push_str(&format!(
                "{}: {} at {}",
                printer.name,
                printer.kind,
                printer.address.as_deref().unwrap_or("an unknown address")
            ));
            if let Some(id) = &printer.configured {
                text.push_str(&format!(" (already in the config as {id})"));
            }
            text.push('\n');
            if let Some(init) = &printer.init {
                text.push_str(&format!("  {init}\n"));
            }
        }
        for note in &self.notes {
            text.push_str(&format!("{note}\n"));
        }
        text
    }
}

/// Asks the local network once a person has typed `find`.
pub async fn run(flags: &Flags, config: Option<PathBuf>) -> Result<Report, String> {
    let known = Known::read(config);
    let mut search = search(MULTICAST, Duration::from_secs(flags.seconds))
        .await
        .map_err(|err| {
            format!(
                "Cannot search the local network: {err}. Check that this computer is connected, \
                 or run dutchman-print init with the address on the printer's screen."
            )
        })?;
    identify::settle(&mut search, &known);
    if flags.identify {
        identify::identify(&mut search, &Probe::ALL, &|address| address).await;
    }
    Ok(report(&search, &known))
}

/// The search for `init`, once a person has said yes to it. `adding` is the config that the
/// printer goes into; printers already in it are marked. A `kind` that only its web page tells
/// apart is asked for there, and no other kind is.
pub(crate) async fn for_init(adding: Option<PathBuf>, kind: &str) -> Result<Report, String> {
    let known = adding
        .map(|path| Known::read(Some(path)))
        .unwrap_or_default();
    let mut search = search(MULTICAST, Duration::from_secs(DEFAULT_SECONDS))
        .await
        .map_err(|err| format!("Cannot search the local network: {err}."))?;
    identify::settle(&mut search, &known);
    if let Some(probe) = Probe::of(kind) {
        identify::identify(&mut search, &[probe], &|address| address).await;
    }
    Ok(report(&search, &known))
}

/// The product name of a printer kind that a search can find, or `None` for other kinds.
pub(crate) fn title(kind: &str) -> Option<&'static str> {
    SERVICES
        .iter()
        .find(|service| service.kind == kind)
        .map(|service| service.title)
        .or_else(|| Probe::of(kind).map(Probe::title))
}

/// The address `init` asks a web page for to recognize this kind, or `None` when the
/// announcement alone names it.
pub(crate) fn asks_for(kind: &str) -> Option<&'static str> {
    Probe::of(kind).map(Probe::target)
}

/// What the config says about printers that are already set up.
#[derive(Default)]
struct Known {
    config: Option<Config>,
    /// The file exists, so `init` has to add to it.
    exists: bool,
    /// ` --config FILE`, when the commands need it.
    argument: String,
}

impl Known {
    fn read(config: Option<PathBuf>) -> Self {
        let Some(path) = config.or_else(|| crate::config::default_path().ok()) else {
            return Self::default();
        };
        let exists = std::fs::symlink_metadata(&path).is_ok();
        Self {
            config: exists.then(|| Config::load(&path).ok()).flatten(),
            exists,
            argument: crate::terminal_line(&crate::init::config_argument(&path)),
        }
    }

    fn id(&self, printer: &Announced) -> Option<String> {
        self.entry(printer)
            .map(|printer| crate::terminal_line(&printer.id))
    }

    /// The kind the config gives this address and port.
    fn kind(&self, printer: &Announced) -> Option<&'static str> {
        let kind = self.entry(printer)?.kind.as_deref()?;
        crate::config::PRINTER_KINDS
            .iter()
            .copied()
            .find(|known| *known == kind)
    }

    fn entry(&self, printer: &Announced) -> Option<&crate::config::Printer> {
        let (port, target) = printer.service.as_ref()?;
        let target = target
            .iter()
            .map(|label| String::from_utf8_lossy(label))
            .collect::<Vec<_>>()
            .join(".");
        let same = |url: &str| {
            let Ok(uri) = url.parse::<axum::http::Uri>() else {
                return false;
            };
            let default = if uri.scheme_str() == Some("https") {
                443
            } else {
                80
            };
            let Some(host) = crate::http_host(&uri) else {
                return false;
            };
            uri.port_u16().unwrap_or(default) == *port
                && match host.parse::<IpAddr>() {
                    Ok(ip) => printer.addresses.contains(&ip),
                    Err(_) => host.trim_end_matches('.').eq_ignore_ascii_case(&target),
                }
        };
        self.config
            .iter()
            .flat_map(|config| &config.printers)
            .find(|printer| printer.url.as_deref().is_some_and(same))
    }
}

fn report(search: &Search, known: &Known) -> Report {
    let mut link_local = false;
    let mut unknown = false;
    let mut printers: Vec<Found> = search
        .found
        .iter()
        .filter(|printer| printer.kind != WEB)
        .map(|printer| {
            let address = printer.address();
            let url = address.and_then(|ip| printer.url(ip));
            link_local |= address.is_some() && url.is_none();
            unknown |= address.is_none();
            let configured = known.id(printer);
            let init = match (&url, &configured) {
                (Some(url), None) => Some(format!(
                    "dutchman-print{} init{} --kind {} --url {}",
                    known.argument,
                    if known.exists { " --add" } else { "" },
                    printer.kind,
                    // Some shells expand the brackets of an IPv6 address.
                    if url.contains('[') {
                        format!("\"{url}\"")
                    } else {
                        url.clone()
                    }
                )),
                _ => None,
            };
            Found {
                name: printer.title(),
                kind: printer.kind,
                address: address.map(|ip| ip.to_string()),
                url,
                configured,
                init,
            }
        })
        .collect();
    printers.sort_by(|a, b| (&a.name, a.kind, &a.url).cmp(&(&b.name, b.kind, &b.url)));

    let mut notes = Vec::new();
    if printers.is_empty() {
        let kinds = if search.identified.is_some() {
            "find --identify looks for OctoPrint, Moonraker, PrusaLink and Duet; other kinds are \
             not supported yet."
        } else {
            "find looks for OctoPrint and Moonraker, and with --identify also for PrusaLink and \
             Duet; other kinds are not supported yet."
        };
        notes.push(format!(
            "No printer answered. Guest networks and other subnets hide printers, and some \
             printers don't announce themselves. {kinds}"
        ));
        notes.push(
            "The address on the printer's screen works too: run dutchman-print init and enter it."
                .to_owned(),
        );
    } else {
        notes.push(
            "Any device can announce any name. Check the address on the printer's screen before \
             you give Print its key."
                .to_owned(),
        );
    }
    if unknown {
        notes.push(
            "A printer listed without an address did not announce a usable one. Use the address \
             on its screen."
                .to_owned(),
        );
    }
    if link_local {
        notes.push(
            "IPv6 link-local addresses (fe80::) are not supported yet. Use the IPv4 address on \
             the printer's screen."
                .to_owned(),
        );
    }
    if search.more {
        notes.push(format!(
            "More than {MAX_FOUND} printers answered; only the first {MAX_FOUND} are listed."
        ));
    }
    notes.extend(identify::notes(search, known));
    if known.exists && known.config.is_none() {
        notes.push(
            "The config could not be read, so printers already in it are not marked. Run \
             dutchman-print config-check to see why."
                .to_owned(),
        );
    }
    Report {
        printers,
        more: search.more,
        notes,
    }
}

/// Labels of a DNS name, without the final empty one.
type Name = Vec<Vec<u8>>;

/// DNS names ignore ASCII case.
fn same(a: &[Vec<u8>], b: &[Vec<u8>]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.eq_ignore_ascii_case(b))
}

/// A printer built up from the records that describe it.
struct Announced {
    kind: &'static str,
    name: Name,
    /// Port and host name.
    service: Option<(u16, Name)>,
    path: String,
    addresses: Vec<IpAddr>,
    /// Where an answer about it came from: an address this computer can reach.
    source: IpAddr,
}

impl Announced {
    fn title(&self) -> String {
        let label = self.name.first().map(Vec::as_slice).unwrap_or_default();
        let text: String = String::from_utf8_lossy(label)
            .chars()
            .filter(|c| !c.is_control() && !invisible(*c))
            .collect();
        match text.trim() {
            "" => "Unnamed printer".into(),
            text => text.into(),
        }
    }

    /// The announced address most likely to work from here.
    fn address(&self) -> Option<IpAddr> {
        self.addresses.iter().copied().min_by_key(|ip| match ip {
            IpAddr::V6(ip) if ip.is_unicast_link_local() => 4,
            ip if *ip == self.source => 0,
            IpAddr::V4(ip) if ip.is_link_local() => 3,
            IpAddr::V4(_) => 1,
            IpAddr::V6(_) => 2,
        })
    }

    fn url(&self, ip: IpAddr) -> Option<String> {
        let (port, _) = self.service.as_ref()?;
        let host = match ip {
            IpAddr::V4(ip) => ip.to_string(),
            // It needs the name of a network interface, which a config address cannot hold.
            IpAddr::V6(ip) if ip.is_unicast_link_local() => return None,
            IpAddr::V6(ip) => format!("[{ip}]"),
        };
        let path = &self.path;
        Some(match port {
            80 => format!("http://{host}{path}"),
            443 => format!("https://{host}{path}"),
            port => format!("http://{host}:{port}{path}"),
        })
    }
}

/// Characters that hide or reorder text without being control characters.
pub(crate) fn invisible(c: char) -> bool {
    matches!(c,
        '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
        | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e007f}')
}

#[derive(Default)]
struct Search {
    found: Vec<Announced>,
    more: bool,
    /// Whether more web pages answered than are kept.
    more_web: bool,
    /// What `--identify` did, once it ran.
    identified: Option<identify::Outcome>,
}

impl Search {
    /// Adds what one packet says. A packet may list records in any order.
    fn take(&mut self, records: Vec<Record>, source: IpAddr) {
        let mut details = Vec::new();
        let mut addresses = Vec::new();
        for record in records {
            match record.data {
                Data::Pointer(instance) => self.add(&record.name, instance, source),
                Data::Address(ip) => addresses.push((record.name, ip)),
                data => details.push((record.name, data)),
            }
        }
        for (name, data) in details {
            let Some(printer) = self.found.iter_mut().find(|p| same(&p.name, &name)) else {
                continue;
            };
            match data {
                Data::Service { port, target } if port != 0 && printer.service.is_none() => {
                    printer.service = Some((port, target));
                }
                Data::Path(path) if printer.path.is_empty() => printer.path = path,
                _ => {}
            }
        }
        for (name, ip) in addresses {
            for printer in &mut self.found {
                let described = printer
                    .service
                    .as_ref()
                    .is_some_and(|(_, target)| same(target, &name));
                if described
                    && printer.addresses.len() < MAX_ADDRESSES
                    && !printer.addresses.contains(&ip)
                {
                    printer.addresses.push(ip);
                    if ip == source {
                        printer.source = source;
                    }
                }
            }
        }
    }

    fn add(&mut self, service: &[Vec<u8>], instance: Name, source: IpAddr) {
        let Some(kind) = services()
            .find(|known| same(&known.name(), service))
            .map(|known| known.kind)
        else {
            return;
        };
        // An instance is one label in front of the service type.
        if !instance.get(1..).is_some_and(|rest| same(rest, service))
            || self.found.iter().any(|p| same(&p.name, &instance))
        {
            return;
        }
        // Counted apart, so web pages cannot push printers out of the list.
        let web = kind == WEB;
        let alike = self.found.iter().filter(|p| (p.kind == WEB) == web);
        if alike.count() >= MAX_FOUND {
            *(if web {
                &mut self.more_web
            } else {
                &mut self.more
            }) = true;
            return;
        }
        self.found.push(Announced {
            kind,
            name: instance,
            service: None,
            path: String::new(),
            addresses: Vec::new(),
            source,
        });
    }

    /// The question for each service, then questions about answers that left something out.
    fn questions(&self) -> Vec<Vec<u8>> {
        let services = services().map(|service| question(&service.name(), TYPE_PTR));
        let kept = |web: bool| self.found.iter().filter(move |p| (p.kind == WEB) == web);
        // Printers first: the number of these questions is limited.
        let missing = kept(false)
            .chain(kept(true))
            .flat_map(|printer| match &printer.service {
                None => vec![
                    question(&printer.name, TYPE_SRV),
                    question(&printer.name, TYPE_TXT),
                ],
                Some((_, target)) if printer.addresses.is_empty() => {
                    vec![question(target, TYPE_A), question(target, TYPE_AAAA)]
                }
                Some(_) => Vec::new(),
            });
        services.chain(missing.take(MAX_FOLLOW_UPS)).collect()
    }
}

/// Asks `target` and collects answers until `wait` is over. Only `run` and `for_init`
/// pass the real group.
async fn search(target: SocketAddr, wait: Duration) -> std::io::Result<Search> {
    let local = if target.ip().is_loopback() {
        Ipv4Addr::LOCALHOST
    } else {
        Ipv4Addr::UNSPECIFIED
    };
    // A port of our own makes this a one-shot question, answered directly to this socket
    // (RFC 6762, sections 5.1 and 6.7), so a responder on this computer keeps port 5353.
    let socket = tokio::net::UdpSocket::bind((local, 0)).await?;
    let mut search = Search::default();
    let start = Instant::now();
    let deadline = start + wait;
    let mut sent = false;
    let mut failure = None;
    for question in search.questions() {
        match socket.send_to(&question, target).await {
            Ok(_) => sent = true,
            Err(err) => failure = Some(err),
        }
    }
    if let (false, Some(err)) = (sent, failure) {
        return Err(err);
    }
    // Ask again after 1, 3, 7 and 15 seconds: datagrams get lost, and answers can be partial.
    let mut pause = Duration::from_secs(1);
    let mut again = start + pause;
    let mut buffer = vec![0; MAX_PACKET + 1];
    loop {
        // Checked for every packet, so a flood cannot extend the search.
        let now = Instant::now();
        if now >= deadline {
            return Ok(search);
        }
        if now >= again {
            pause *= 2;
            again = now + pause;
            for question in search.questions() {
                let _ = socket.send_to(&question, target).await;
            }
        }
        match tokio::time::timeout_at(deadline.min(again), socket.recv_from(&mut buffer)).await {
            Err(_) => {}
            // Some systems report an earlier datagram's failure here; keep listening.
            Ok(Err(_)) => tokio::time::sleep(Duration::from_millis(10)).await,
            Ok(Ok((length, from))) => {
                // Real answers come from the multicast DNS port.
                if from.port() == target.port() && length <= MAX_PACKET {
                    if let Some(records) = buffer.get(..length).and_then(parse) {
                        search.take(records, from.ip().to_canonical());
                    }
                }
            }
        }
    }
}

fn question(name: &[Vec<u8>], kind: u16) -> Vec<u8> {
    // Id 0, no flags, one question.
    let mut packet = vec![0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0];
    for label in name {
        // Parsed labels hold at most 63 bytes.
        packet.push(u8::try_from(label.len()).unwrap_or(0));
        packet.extend(label);
    }
    packet.push(0);
    packet.extend(kind.to_be_bytes());
    packet.extend(CLASS_IN.to_be_bytes());
    packet
}

struct Record {
    name: Name,
    data: Data,
}

enum Data {
    Pointer(Name),
    Service { port: u16, target: Name },
    Path(String),
    Address(IpAddr),
}

/// Reads a whole answer packet, or nothing: one bad record makes the rest untrustworthy.
/// Each record takes at least 11 bytes, so the packet size also bounds the record count.
fn parse(packet: &[u8]) -> Option<Vec<Record>> {
    let flags = number(packet, 2)?;
    // Only answers (first bit), with a standard operation and no error code.
    if flags & 0x8000 == 0 || flags & 0x780f != 0 {
        return None;
    }
    let questions = number(packet, 4)?;
    let mut count = 0u32;
    for at in [6, 8, 10] {
        count += u32::from(number(packet, at)?);
    }
    let mut at = 12;
    for _ in 0..questions {
        at = name(packet, at)?.1.checked_add(4)?;
    }
    let mut records = Vec::new();
    for _ in 0..count {
        let (owner, next) = name(packet, at)?;
        let kind = number(packet, next)?;
        // The first bit asks caches to drop older records.
        let class = number(packet, next.checked_add(2)?)? & 0x7fff;
        let life = packet.get(next.checked_add(4)?..next.checked_add(8)?)?;
        let start = next.checked_add(10)?;
        let end = start.checked_add(usize::from(number(packet, next.checked_add(8)?)?))?;
        let bytes = packet.get(start..end)?;
        at = end;
        // A lifetime of zero says the service is going away.
        if class != CLASS_IN || life == [0; 4] {
            continue;
        }
        let whole_name =
            |from: usize| name(packet, from).and_then(|(name, stop)| (stop == end).then_some(name));
        let data = match kind {
            TYPE_PTR => Some(Data::Pointer(whole_name(start)?)),
            TYPE_SRV => Some(Data::Service {
                port: number(bytes, 4)?,
                target: whole_name(start.checked_add(6)?)?,
            }),
            TYPE_TXT => path(bytes)?.map(Data::Path),
            TYPE_A => usable(IpAddr::from(<[u8; 4]>::try_from(bytes).ok()?)),
            TYPE_AAAA => usable(IpAddr::from(<[u8; 16]>::try_from(bytes).ok()?)),
            _ => None,
        };
        if let Some(data) = data {
            records.push(Record { name: owner, data });
        }
    }
    Some(records)
}

fn number(bytes: &[u8], at: usize) -> Option<u16> {
    let bytes = bytes.get(at..at.checked_add(2)?)?;
    Some(u16::from_be_bytes(bytes.try_into().ok()?))
}

/// Reads a name and returns it with the position after it. A compressed name may only point
/// further back each time, so it cannot loop.
fn name(packet: &[u8], start: usize) -> Option<(Name, usize)> {
    let mut labels = Name::new();
    let mut at = start;
    let mut earliest = start;
    let mut after = None;
    let mut size = 1;
    let mut jumps = 0;
    loop {
        let length = *packet.get(at)?;
        let next = at.checked_add(1)?;
        match length {
            0 => return Some((labels, after.unwrap_or(next))),
            1..=63 => {
                let end = next.checked_add(usize::from(length))?;
                size += usize::from(length) + 1;
                if size > MAX_NAME {
                    return None;
                }
                labels.push(packet.get(next..end)?.to_vec());
                at = end;
            }
            0xc0.. => {
                let target = usize::from(number(packet, at)? & 0x3fff);
                jumps += 1;
                if target >= earliest || jumps > MAX_JUMPS {
                    return None;
                }
                after = after.or(at.checked_add(2));
                earliest = target;
                at = target;
            }
            _ => return None,
        }
    }
}

/// The base path from a TXT record; `None` when the record is malformed. Other keys, which can
/// include a login, are never kept.
fn path(mut bytes: &[u8]) -> Option<Option<String>> {
    let mut found = None;
    while let Some((length, rest)) = bytes.split_first() {
        let (entry, rest) = rest.split_at_checked(usize::from(*length))?;
        bytes = rest;
        if let (None, Some((key, value))) = (&found, entry.split_at_checked(5)) {
            if key.eq_ignore_ascii_case(b"path=") {
                found = Some(safe_path(value).unwrap_or_default());
            }
        }
    }
    Some(found.filter(|path| !path.is_empty()))
}

/// Only a plain path goes into an address and a command to copy.
fn safe_path(value: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(value).ok()?.trim_end_matches('/');
    let plain = |part: &str| {
        !matches!(part, "" | "." | "..")
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.~".contains(&b))
    };
    (text.len() <= MAX_PATH && text.strip_prefix('/')?.split('/').all(plain))
        .then(|| text.to_owned())
}

/// Leaves out addresses that no other device can have.
fn usable(ip: IpAddr) -> Option<Data> {
    let ip = ip.to_canonical();
    let usable = match ip {
        IpAddr::V4(ip) => !matches!(ip.octets(), [0, ..]) && !ip.is_broadcast(),
        IpAddr::V6(ip) => ip != Ipv6Addr::UNSPECIFIED,
    };
    (usable && !ip.is_loopback() && !ip.is_multicast()).then_some(Data::Address(ip))
}

#[cfg(test)]
#[path = "find_tests.rs"]
mod tests;
