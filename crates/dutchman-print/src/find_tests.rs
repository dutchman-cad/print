//! `find` against built packets and a fake responder on loopback. Nothing here calls `run`
//! or `for_init`, the only functions that ask the real network.
use super::*;

#[path = "find/identify_tests.rs"]
mod identify_tests;

const SOURCE: IpAddr = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 10));

fn labels(name: &str) -> Name {
    name.split('.').map(|l| l.as_bytes().to_vec()).collect()
}

fn wire(name: &[Vec<u8>]) -> Vec<u8> {
    let mut bytes = Vec::new();
    for label in name {
        bytes.push(u8::try_from(label.len()).unwrap());
        bytes.extend(label);
    }
    bytes.push(0);
    bytes
}

fn record_for(name: Vec<u8>, kind: u16, life: u32, data: &[u8]) -> Vec<u8> {
    let mut bytes = name;
    bytes.extend(kind.to_be_bytes());
    // With the cache-flush bit real responders set.
    bytes.extend(0x8001u16.to_be_bytes());
    bytes.extend(life.to_be_bytes());
    bytes.extend(u16::try_from(data.len()).unwrap().to_be_bytes());
    bytes.extend(data);
    bytes
}

fn record(name: &[Vec<u8>], kind: u16, data: &[u8]) -> Vec<u8> {
    record_for(wire(name), kind, 120, data)
}

fn packet(records: &[Vec<u8>]) -> Vec<u8> {
    let count = u16::try_from(records.len()).unwrap().to_be_bytes();
    let mut bytes = vec![0, 0, 0x84, 0, 0, 0, count[0], count[1], 0, 0, 0, 0];
    bytes.extend(records.concat());
    bytes
}

fn instance(title: &[u8], service: &str) -> Name {
    let mut name = vec![title.to_vec()];
    name.extend(labels(service));
    name
}

fn pointer(title: &[u8], service: &str) -> Vec<u8> {
    record(&labels(service), TYPE_PTR, &wire(&instance(title, service)))
}

fn server(title: &[u8], service: &str, port: u16, host: &str) -> Vec<u8> {
    let mut data = vec![0, 0, 0, 0];
    data.extend(port.to_be_bytes());
    data.extend(wire(&labels(host)));
    record(&instance(title, service), TYPE_SRV, &data)
}

fn txt(title: &[u8], service: &str, entries: &[&str]) -> Vec<u8> {
    let mut data = Vec::new();
    for entry in entries {
        data.push(u8::try_from(entry.len()).unwrap());
        data.extend(entry.as_bytes());
    }
    record(&instance(title, service), TYPE_TXT, &data)
}

fn host(name: &str, ip: &str) -> Vec<u8> {
    match ip.parse().unwrap() {
        IpAddr::V4(ip) => record(&labels(name), TYPE_A, &ip.octets()),
        IpAddr::V6(ip) => record(&labels(name), TYPE_AAAA, &ip.octets()),
    }
}

const OCTOPRINT: &str = "_octoprint._tcp.local";
const MOONRAKER: &str = "_moonraker._tcp.local";

fn printer(title: &[u8], service: &str, port: u16, name: &str, ip: &str) -> Vec<Vec<u8>> {
    vec![
        pointer(title, service),
        server(title, service, port, name),
        host(name, ip),
    ]
}

fn taken(records: &[Vec<u8>]) -> Search {
    let mut search = Search::default();
    search.take(parse(&packet(records)).unwrap(), SOURCE);
    search
}

fn listed(records: &[Vec<u8>]) -> Report {
    report(&taken(records), &Known::default())
}

#[test]
fn a_full_answer_becomes_a_line_and_a_command() {
    let mut records = printer(b"Workbench", OCTOPRINT, 5000, "octopi.local", "192.0.2.10");
    records.push(txt(
        b"Workbench",
        OCTOPRINT,
        &["path=/octo/", "u=SyntheticUser", "p=SyntheticPass"],
    ));
    // Order does not matter.
    records.reverse();
    let report = listed(&records);
    let text = report.text();
    assert!(
        text.starts_with(
            "Workbench: octoprint at 192.0.2.10\n  dutchman-print init --kind octoprint --url \
             http://192.0.2.10:5000/octo\nAny device can announce any name."
        ),
        "{text}"
    );
    let json = serde_json::to_value(&report).unwrap();
    assert_eq!(
        json["printers"],
        serde_json::json!([{
            "name": "Workbench",
            "kind": "octoprint",
            "address": "192.0.2.10",
            "url": "http://192.0.2.10:5000/octo",
            "configured": null,
            "init": "dutchman-print init --kind octoprint --url http://192.0.2.10:5000/octo",
        }])
    );
    assert_eq!(json["more"], false);
    // A login in the announcement is never kept.
    assert!(!format!("{text}{json}").contains("Synthetic"));
}

#[test]
fn the_command_is_accepted_by_init() {
    for (ip, port) in [("192.0.2.10", 80), ("192.0.2.10", 7125), ("fd00::12", 443)] {
        let report = listed(&printer(b"Bench", MOONRAKER, port, "bench.local", ip));
        let found = &report.printers[0];
        let setup = crate::init::build(
            &crate::init::Flags {
                kind: Some(found.kind.into()),
                url: found.url.clone(),
                ..Default::default()
            },
            None,
        )
        .unwrap();
        assert!(setup.text.contains(found.url.as_deref().unwrap()));
    }
}

#[test]
fn compressed_names_are_followed() {
    // "_octoprint._tcp.local" sits at offset 12; everything later points back at it.
    let mut data = vec![4];
    data.extend(b"Mini");
    data.extend([0xc0, 12]);
    let first = record(&labels(OCTOPRINT), TYPE_PTR, &data);
    // The instance name starts right after the record header.
    let at = 12 + u16::try_from(first.len() - data.len()).unwrap();
    let owner = (0xc000 | at).to_be_bytes().to_vec();
    let mut srv = vec![0, 0, 0, 0, 0, 80];
    srv.extend(wire(&labels("mini.local")));
    let records = [
        first,
        record_for(owner, TYPE_SRV, 120, &srv),
        host("MINI.local", "192.0.2.7"),
    ];
    let report = listed(&records);
    assert_eq!(report.printers[0].name, "Mini");
    assert_eq!(
        report.printers[0].url.as_deref(),
        Some("http://192.0.2.7"),
        "{report:?}"
    );
}

#[test]
fn looping_and_oversized_names_are_refused() {
    let header = packet(&[vec![]]);
    let tail = [0, 12, 0, 1, 0, 0, 0, 9, 0, 0];
    for name in [
        vec![0xc0, 12],           // itself
        vec![0xc0, 14, 0xc0, 12], // a later one
        vec![1, b'a', 0xc0, 12],  // back to its own start
        vec![0x40, 0],            // a reserved length
        [1, b'a'].repeat(128),    // over 255 bytes, though each label is short
    ] {
        let mut bytes = header.clone();
        bytes.extend(&name);
        bytes.push(0);
        bytes.extend(tail);
        assert!(parse(&bytes).is_none(), "{name:?}");
        assert!(super::name(&bytes, 12).is_none(), "{name:?}");
    }
    assert!(super::name(&[0xc0], 0).is_none(), "half a pointer");
    // Pointers that only go back still stop after a fixed number of jumps.
    let mut chain = vec![0; 13];
    for target in 6..40u8 {
        chain.extend([0xc0, if target == 6 { 12 } else { target * 2 - 1 }]);
    }
    assert!(super::name(&chain, 13).is_some());
    assert!(super::name(&chain, 13 + 2 * 15).is_some());
    assert!(super::name(&chain, 13 + 2 * 16).is_none());
}

#[test]
fn every_truncation_and_changed_byte_is_harmless() {
    let mut records = printer(b"Workbench", OCTOPRINT, 5000, "octopi.local", "192.0.2.10");
    records.push(txt(b"Workbench", OCTOPRINT, &["path=/octo"]));
    let good = packet(&records);
    assert!(parse(&good).is_some());
    for length in 0..good.len() {
        assert!(parse(&good[..length]).is_none(), "{length}");
    }
    for at in 0..good.len() {
        for value in [0, 1, 12, 63, 64, 0x7f, 0xc0, 0xff] {
            let mut bytes = good.clone();
            bytes[at] = value;
            if let Some(records) = parse(&bytes) {
                let mut search = Search::default();
                search.take(records, SOURCE);
                let _ = report(&search, &Known::default()).text();
                let _ = search.questions();
            }
        }
    }
}

#[test]
fn questions_errors_and_goodbyes_are_not_answers() {
    let good = packet(&printer(b"A", OCTOPRINT, 80, "a.local", "192.0.2.1"));
    for (at, value) in [(2, 0x04), (2, 0x8c), (3, 0x03)] {
        let mut bytes = good.clone();
        bytes[at] = value;
        assert!(parse(&bytes).is_none());
    }
    let data = wire(&instance(b"A", OCTOPRINT));
    let gone = record_for(wire(&labels(OCTOPRINT)), TYPE_PTR, 0, &data);
    assert!(taken(&[gone]).found.is_empty());
}

#[test]
fn five_hundred_answers_are_capped_and_said_so() {
    let owner = wire(&labels(OCTOPRINT));
    let mut bytes = vec![0, 0, 0x84, 0, 0, 0, 1, 0xf4, 0, 0, 0, 0];
    for index in 0..500u16 {
        let data = [&[2][..], &index.to_be_bytes(), &[0xc0, 12]].concat();
        let name = if index == 0 {
            owner.clone()
        } else {
            vec![0xc0, 12]
        };
        bytes.extend(record_for(name, TYPE_PTR, 120, &data));
    }
    assert!(bytes.len() <= MAX_PACKET);
    let records = parse(&bytes).unwrap();
    assert_eq!(records.len(), 500);
    let mut search = Search::default();
    search.take(records, SOURCE);
    assert_eq!(search.found.len(), MAX_FOUND);
    assert_eq!(
        search.questions().len(),
        services().count() + MAX_FOLLOW_UPS
    );
    let report = report(&search, &Known::default());
    assert!(report.more);
    assert!(report.text().contains("only the first 64 are listed"));
}

#[test]
fn hostile_names_are_cleaned_for_display() {
    for (title, shown) in [
        (
            &b"\x1b[31mRed\r\nFake: line\x07\x00"[..],
            "[31mRedFake: line",
        ),
        ("a\u{202e}b\u{200b}c\u{9b}d".as_bytes(), "abcd"),
        (&b"Caf\xff"[..], "Caf\u{fffd}"),
        ("K\u{fc}che".as_bytes(), "K\u{fc}che"),
        (&b"\n\x01 "[..], "Unnamed printer"),
    ] {
        let report = listed(&printer(title, OCTOPRINT, 80, "a.local", "192.0.2.1"));
        assert_eq!(report.printers[0].name, shown);
        assert_eq!(report.text().lines().count(), 3, "{:?}", report.text());
    }
}

#[test]
fn only_a_plain_path_reaches_the_command() {
    for (entry, url) in [
        ("path=/", "http://192.0.2.1"),
        ("PATH=/a/b", "http://192.0.2.1/a/b"),
        ("path=/a;reboot", "http://192.0.2.1"),
        ("path=/$(id)", "http://192.0.2.1"),
        ("path=/a/../b", "http://192.0.2.1"),
        ("path=@evil.example/", "http://192.0.2.1"),
        ("path=//evil.example", "http://192.0.2.1"),
        ("path", "http://192.0.2.1"),
    ] {
        let mut records = printer(b"A", OCTOPRINT, 80, "a.local", "192.0.2.1");
        records.push(txt(b"A", OCTOPRINT, &[entry]));
        let report = listed(&records);
        assert_eq!(report.printers[0].url.as_deref(), Some(url), "{entry}");
    }
}

#[test]
fn the_reachable_address_is_chosen() {
    let choose = |ips: &[&str]| {
        let mut records = printer(b"A", OCTOPRINT, 80, "a.local", ips[0]);
        records.extend(ips[1..].iter().map(|ip| host("a.local", ip)));
        listed(&records).printers.remove(0)
    };
    // The one that answered beats a container network's address.
    let found = choose(&["172.17.0.1", "192.0.2.10", "fe80::1"]);
    assert_eq!(found.address.as_deref(), Some("192.0.2.10"));
    let found = choose(&["fd00::12", "169.254.3.4"]);
    assert_eq!(found.url.as_deref(), Some("http://[fd00::12]"));
    assert!(found.init.unwrap().ends_with("--url \"http://[fd00::12]\""));
    // Loopback, multicast and empty addresses belong to no other device.
    let found = choose(&[
        "127.0.0.1",
        "0.0.0.0",
        "224.0.0.251",
        "255.255.255.255",
        "::1",
    ]);
    assert_eq!((found.address, found.url, found.init), (None, None, None));
}

#[test]
fn what_cannot_be_used_says_what_to_do() {
    let report = listed(&printer(b"A", OCTOPRINT, 80, "a.local", "fe80::1"));
    assert_eq!(report.printers[0].address.as_deref(), Some("fe80::1"));
    assert!(report.printers[0].init.is_none());
    assert!(report.text().contains("(fe80::) are not supported yet"));

    let text = listed(&[pointer(b"A", MOONRAKER)]).text();
    assert!(text.starts_with("A: moonraker at an unknown address\n"));
    assert!(text.contains("did not announce a usable one"));

    let text = listed(&[]).text();
    for part in [
        "No printer answered.",
        "Guest networks and other subnets hide printers",
        "address on the printer's screen works",
    ] {
        assert!(text.contains(part), "{text}");
    }
}

#[test]
fn configured_printers_are_marked() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("farm.toml");
    let write = |text: &str| {
        let _ = std::fs::remove_file(&path);
        crate::init::write(&path, text, false).unwrap();
    };
    let mut text = "[backend]\nkind = \"printers\"\n[slicer]\nkind = \"prusaslicer\"\n".to_owned();
    for (id, url) in [
        ("by-ip", "http://192.0.2.1"),
        ("by-name", "http://OctoPi.local:5000/base"),
    ] {
        text.push_str(&format!(
            "[[printers]]\nid = \"{id}\"\nname = \"{id}\"\nmodel = \"Synthetic\"\n\
             kind = \"octoprint\"\nurl = \"{url}\"\napi_key = \"SyntheticKey99\"\n\
             printer_profile = \"P\"\nprint_profile = \"Q\"\nfilament_profile = \"F\"\n"
        ));
    }
    write(&text);
    Config::load(&path).unwrap();
    let search = taken(
        &[
            printer(b"A", OCTOPRINT, 80, "a.local", "192.0.2.1"),
            printer(b"B", OCTOPRINT, 5000, "octopi.local", "192.0.2.2"),
            // A second service on a configured machine is another printer.
            printer(b"C", OCTOPRINT, 5001, "octopi.local", "192.0.2.2"),
        ]
        .concat(),
    );
    let seen = report(&search, &Known::read(Some(path.clone())));
    let ids: Vec<_> = seen
        .printers
        .iter()
        .map(|p| p.configured.as_deref())
        .collect();
    assert_eq!(ids, [Some("by-ip"), Some("by-name"), None]);
    let text = seen.text();
    assert!(text
        .starts_with("A: octoprint at 192.0.2.1 (already in the config as by-ip)\nB: octoprint"));
    assert_eq!(text.matches(" init --add --kind octoprint").count(), 1);
    assert!(text.contains("farm.toml"));
    assert!(!text.contains("SyntheticKey99"));

    write("not a config");
    let seen = report(&search, &Known::read(Some(path.clone())));
    assert!(seen.printers.iter().all(|p| p.configured.is_none()));
    assert!(seen.text().contains("config-check to see why"));

    std::fs::remove_file(&path).unwrap();
    let seen = report(&search, &Known::read(Some(path)));
    assert!(!seen.text().contains("--add"));
    assert!(!seen.text().contains("config-check"));
}

/// Answers on loopback the way a device would, one record at a time, after some garbage.
#[tokio::test]
async fn search_asks_again_and_survives_garbage() {
    let responder = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let stranger = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let target = responder.local_addr().unwrap();
    let device = tokio::spawn(async move {
        let mut asked = Vec::new();
        let mut buffer = [0; 600];
        loop {
            let (length, from) = responder.recv_from(&mut buffer).await.unwrap();
            let question = &buffer[..length];
            // One question and nothing else: no answer, no command.
            assert_eq!(question[..12], [0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0]);
            let (name, end) = super::name(question, 12).unwrap();
            assert_eq!(end + 4, length);
            let kind = number(question, end).unwrap();
            asked.push(kind);
            let answer = if kind == TYPE_PTR && same(&name, &labels(OCTOPRINT)) {
                let fake = printer(b"Fake", OCTOPRINT, 80, "fake.local", "192.0.2.66");
                stranger.send_to(&packet(&fake), from).await.unwrap();
                for garbage in [&b"garbage"[..], &[0xff; 700], &[], &[0; 9001]] {
                    responder.send_to(garbage, from).await.unwrap();
                }
                pointer(b"Real", OCTOPRINT)
            } else if kind == TYPE_SRV {
                server(b"Real", OCTOPRINT, 5000, "real.local")
            } else if kind == TYPE_A {
                host("real.local", "192.0.2.5")
            } else {
                continue;
            };
            responder.send_to(&packet(&[answer]), from).await.unwrap();
            if kind == TYPE_A {
                return asked;
            }
        }
    });
    let start = Instant::now();
    let search = search(target, Duration::from_millis(4500)).await.unwrap();
    assert!(start.elapsed() < Duration::from_secs(10));
    let report = report(&search, &Known::default());
    assert_eq!(report.printers.len(), 1, "{report:?}");
    assert_eq!(report.printers[0].name, "Real");
    assert_eq!(
        report.printers[0].url.as_deref(),
        Some("http://192.0.2.5:5000")
    );
    let asked = device.await.unwrap();
    assert!(asked
        .iter()
        .all(|kind| [TYPE_PTR, TYPE_SRV, TYPE_TXT, TYPE_A, TYPE_AAAA].contains(kind)));
}

#[tokio::test]
async fn a_flood_does_not_extend_the_search() {
    let responder = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let target = responder.local_addr().unwrap();
    let flood = tokio::spawn(async move {
        let mut buffer = [0; 600];
        let (_, from) = responder.recv_from(&mut buffer).await.unwrap();
        loop {
            let _ = responder.send_to(b"garbage", from).await;
            tokio::task::yield_now().await;
        }
    });
    let start = Instant::now();
    let search = search(target, Duration::from_millis(300)).await.unwrap();
    assert!(start.elapsed() < Duration::from_secs(5));
    assert!(search.found.is_empty());
    flood.abort();
}
