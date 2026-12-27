use super::*;
use serde_json::{json, Value};

fn update(cache: &mut BambuSlots, value: Value) {
    cache.update(value.as_object().unwrap());
}
fn loaded() -> Vec<Slot> {
    let mut cache = BambuSlots::default();
    update(
        &mut cache,
        json!({"ams":{"ams":[{"id":"0","tray":[
        {"id":"0","tray_type":"PLA","tray_color":"FF0000FF","remain":50},
        {"id":"1","tray_type":"PETG","tray_color":"000000FF"},
        {"id":"2"}, {"id":"3","tray_type":"PLA","tray_color":"00FF00FF"}
    ]}],"tray_now":"0"}}),
    );
    cache.slots()
}

#[test]
fn one_unit_and_external_spool_with_unknown_values() {
    let slots = loaded();
    assert_eq!(slots.len(), 4);
    assert_eq!(slots[0].unit, Some(0));
    assert_eq!(slots[0].material.as_deref(), Some("PLA"));
    assert_eq!(slots[0].color.as_deref(), Some("#FF0000FF"));
    assert_eq!(slots[0].remaining_percent, Some(50));
    assert_eq!(slots[0].active, Some(true));
    assert_eq!(slots[1].active, Some(false));
    assert_eq!(slots[2].empty, Some(true));
    assert!(slots
        .iter()
        .all(|s| s.source.contains("not confirmed on a real printer")));
    let mut cache = BambuSlots::default();
    update(
        &mut cache,
        json!({"vt_tray":{"id":"254","tray_type":"Unknown polymer","tray_color":"bad","remain":101}}),
    );
    let external = cache.slots().pop().unwrap();
    assert_eq!(external.slot, 254);
    assert_eq!(external.material.as_deref(), Some("Unknown polymer"));
    assert_eq!(external.unit, None);
    assert_eq!(external.remaining_percent, None);
    assert_eq!(external.color, None);
    assert!(words(&[external]).starts_with("External spool:"));
}

#[test]
fn four_units_have_absolute_slot_numbers_and_bounded_deltas() {
    let mut cache = BambuSlots::default();
    let units: Vec<_> = (0..4).map(|unit| json!({"id":unit,"tray":(0..4).map(|slot| json!({"id":slot,"tray_type":"PLA"})).collect::<Vec<_>>()})).collect();
    update(&mut cache, json!({"ams":{"ams":units}}));
    assert_eq!(cache.slots().len(), 16);
    assert_eq!(cache.slots()[15].unit, Some(3));
    assert_eq!(cache.slots()[15].slot, 15);
    update(
        &mut cache,
        json!({"ams":{"ams":[{"id":3,"tray":[{"id":3,"remain":"20"}]}]}}),
    );
    assert_eq!(cache.slots()[15].material.as_deref(), Some("PLA"));
    assert_eq!(cache.slots()[15].remaining_percent, Some(20));
    update(
        &mut cache,
        json!({"ams":{"ams":[{"id":3,"tray":[{"id":3}]}]}}),
    );
    assert_eq!(cache.slots()[15].material, None);
    assert_eq!(cache.slots()[15].empty, Some(true));
    update(&mut cache, json!({"ams":{"ams":[{"id":0,"tray":[]}]}}));
    assert_eq!(cache.slots().len(), 12);
    update(&mut cache, json!({"ams":{"ams":[{"id":4}]}}));
    assert!(cache.slots().is_empty());
    for value in [
        json!(null),
        json!([{"id":0},{"id":0}]),
        json!(vec![json!({"id":0}); 5]),
    ] {
        update(&mut cache, json!({"ams":{"ams":value}}));
        assert!(cache.slots().is_empty());
    }
}

#[test]
fn malformed_and_replaced_spools_do_not_keep_old_attributes() {
    let mut cache = BambuSlots::default();
    update(
        &mut cache,
        json!({"vt_tray":{"tray_type":"PLA","tray_color":"FF0000","remain":30}}),
    );
    update(
        &mut cache,
        json!({"vt_tray":{"tray_type":false,"remain":-1}}),
    );
    assert_eq!(cache.slots()[0].material, None);
    assert_eq!(cache.slots()[0].empty, None);
    assert_eq!(cache.slots()[0].color, None);
    update(
        &mut cache,
        json!({"vt_tray":{"tray_type":"x".repeat(129),"tray_color":"\u{1b}"}}),
    );
    assert_eq!(cache.slots()[0].material, None);
    update(&mut cache, json!({"vt_tray":{}}));
    assert_eq!(cache.slots()[0].empty, Some(true));
    update(&mut cache, json!({"vt_tray":null}));
    assert_eq!(cache.slots()[0].empty, None);
}

#[test]
fn tool_backends_use_only_the_identities_in_status() {
    let moon = moonraker(
        &json!({"extruder":{},"extruder1":{},"extruder63":{},"extruder64":{},"extruder99999999":{},"toolhead":{"extruder":"extruder1"}}),
    );
    assert_eq!(moon.len(), 3);
    assert_eq!(moon[1].active, Some(true));
    let octo = octoprint(&json!({"temperature":{"tool0":{},"tool1":{},"tool64":{},"bed":{}}}));
    assert_eq!(octo.len(), 2);
    let duet = duet(
        &json!([{"number":0},{"number":2},{"number":99}]),
        &json!({"currentTool":2}),
    );
    assert_eq!(duet.len(), 2);
    assert_eq!(duet[1].active, Some(true));
    for slot in moon.iter().chain(&octo).chain(&duet) {
        assert_eq!(slot.material, None);
        assert_eq!(slot.empty, None);
        assert_eq!(slot.remaining_percent, None);
    }
    assert_eq!(words(&[]), "Filament slots: not reported.");
}

#[test]
fn map_validation_is_shared_and_explicit_mapping_wins() {
    assert_eq!(
        parse_map("1=3,2=0").unwrap(),
        Map::from([("1".into(), 3), ("2".into(), 0)])
    );
    for text in [
        "",
        "0=1",
        "65=1",
        "1=16",
        "1=254",
        "1=2,1=3",
        "1=0,",
        "01=0",
        "1=00",
        "1=-1",
        " 1=0",
        "1 =0",
        "1=0\n",
        &"1".repeat(257),
    ] {
        assert!(parse_map(text).is_err(), "{text:?}");
    }
    let printer = crate::config::Printer {
        kind: Some("bambu".into()),
        ams_mapping: parse_map("1=0").unwrap(),
        ..Default::default()
    };
    assert_eq!(
        configured(&printer, None).unwrap().ams_mapping,
        printer.ams_mapping
    );
    assert_eq!(
        configured(&printer, Some("1=3")).unwrap().ams_mapping,
        parse_map("1=3").unwrap()
    );
    assert!(configured(&crate::config::Printer::default(), Some("1=0")).is_err());
    for bad in [json!(false), json!({}), json!("1=99")] {
        assert!(saved(&bad).is_err());
    }
}

fn archive(settings: &[u8]) -> Vec<u8> {
    use std::io::Write;
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    zip.start_file(
        "Metadata/project_settings.config",
        zip::write::SimpleFileOptions::default(),
    )
    .unwrap();
    zip.write_all(settings).unwrap();
    zip.finish().unwrap().into_inner()
}
fn review(bytes: &[u8], slots: &[Slot], explicit: &Map) -> String {
    let mut estimate = crate::backend::Estimate::default();
    append_review(&mut estimate, bytes, slots, explicit, None);
    estimate.note.unwrap()
}

#[test]
fn sliced_file_review_suggests_only_exact_unique_matches() {
    let bytes = archive(
        br##"{"filament_type":["PLA","PETG"],"filament_colour":["#00FF00FF","#000000FF"]}"##,
    );
    let text = review(&bytes, &loaded(), &Map::new());
    assert!(text.contains("--slot-map 1=3,2=1"), "{text}");
    assert!(text.contains("never applied automatically"));
    assert!(text.contains("Slot 2 is empty"));
    let text = review(&bytes, &loaded(), &parse_map("1=0,2=1").unwrap());
    assert!(text.contains("Using configured ams_mapping: 1=0,2=1"));
    assert!(text.contains("Selected slot 0 does not report a matching"));
    assert!(!text.contains("Suggested mapping"));
    let text = review(b"; filament_type = PLA;ABS\nG28\n", &loaded(), &Map::new());
    assert!(text.contains("Several slots fit filament 1 equally"));
    assert!(text.contains("No reported slot matches filament 2"));
    assert!(!text.contains("--slot-map"));
}

#[test]
fn damaged_unknown_and_oversized_metadata_stays_advisory() {
    for bytes in [
        b"PKbroken".to_vec(),
        archive(b"{"),
        archive(&vec![b' '; (1 << 20) + 1]),
        archive(br#"{"filament_type":[null]}"#),
    ] {
        let text = review(&bytes, &loaded(), &Map::new());
        assert!(text.contains("not reported"));
        assert!(!text.contains("--slot-map"));
    }
    let mut estimate = crate::backend::Estimate::default();
    append_review(
        &mut estimate,
        b"",
        &[],
        &parse_map("1=3").unwrap(),
        Some("1=3"),
    );
    assert!(estimate.note.unwrap().contains("Selected --slot-map 1=3"));
}

#[test]
fn saved_snapshot_ignores_future_fields_but_refuses_changes_and_damage() {
    let slots = loaded();
    let mut saved = snapshot(slots.clone()).unwrap();
    saved[0]["future"] = json!(true);
    assert!(check_snapshot(&saved, slots.clone()).is_ok());
    let mut changed = slots.clone();
    changed[0].material = Some("ABS".into());
    assert!(check_snapshot(&saved, changed).is_err());
    let mut changed = slots.clone();
    changed[0].color = Some("#000000FF".into());
    assert!(check_snapshot(&saved, changed).is_err());
    let mut moving = slots.clone();
    moving[0].remaining_percent = Some(49);
    moving[0].active = Some(false);
    assert!(check_snapshot(&saved, moving).is_ok());
    for bad in [json!(false), json!({}), json!([{}])] {
        assert!(check_snapshot(&bad, slots.clone()).is_err());
    }
    let mut choice = start::capture(Some("1=3"), slots.clone()).unwrap();
    choice["observation"] = Value::Null;
    assert!(start::check(&choice, slots.clone(), b"").is_err());
    for key in ["0", "01", "65"] {
        let mut choice = start::capture(Some("1=3"), slots.clone()).unwrap();
        choice["map"] = serde_json::to_value(Map::from([(key.to_owned(), 3)])).unwrap();
        assert!(start::check(&choice, slots.clone(), b"").is_err());
    }
    assert!(check_snapshot(&Value::Null, slots).is_ok());
}

use crate::backend::{Backend, Error, Estimate, Job, Options, Printer, Reply};
use std::{path::Path, sync::Arc, time::Duration};

struct Telemetry {
    printer: tokio::sync::RwLock<Printer>,
    note: tokio::sync::RwLock<String>,
}
impl Backend for Telemetry {
    fn bed_ready(&self, _: &str, _: Option<&str>) -> bool {
        true
    }
    fn printers(&self) -> Reply<'_, Vec<Printer>> {
        Box::pin(async { Ok(vec![self.printer.read().await.clone()]) })
    }
    fn prepare<'a>(
        &'a self,
        _: &'a str,
        _: &'a Path,
        _: &'a str,
        _: Options,
    ) -> Reply<'a, Estimate> {
        Box::pin(async { Ok(Estimate::default()) })
    }
    fn start<'a>(&'a self, id: &'a str) -> Reply<'a, Job> {
        crate::backend::coverage_tests::Bare.start(id)
    }
    fn cancel<'a>(&'a self, id: &'a str) -> Reply<'a, Job> {
        crate::backend::coverage_tests::Bare.cancel(id)
    }
    fn pause<'a>(&'a self, id: &'a str) -> Reply<'a, Job> {
        crate::backend::coverage_tests::Bare.pause(id)
    }
    fn resume<'a>(&'a self, id: &'a str) -> Reply<'a, Job> {
        crate::backend::coverage_tests::Bare.resume(id)
    }
    fn job<'a>(&'a self, id: &'a str) -> Reply<'a, Job> {
        Box::pin(async move {
            let mut job = crate::backend::coverage_tests::Bare.job(id).await?;
            job.estimate.note = Some(self.note.read().await.clone());
            Ok(job)
        })
    }
    fn forget<'a>(&'a self, _: &'a str) -> Reply<'a, ()> {
        Box::pin(async { Ok(()) })
    }
}
fn telemetry() -> Arc<Telemetry> {
    let mut printer = crate::backend::coverage_tests::printer();
    printer.slots = loaded();
    printer.controls = crate::backend::ALL_CONTROLS
        .iter()
        .map(|s| (*s).into())
        .collect();
    Arc::new(Telemetry {
        printer: tokio::sync::RwLock::new(printer),
        note: tokio::sync::RwLock::new("Selected --slot-map 1=3".into()),
    })
}
fn intent(action: &str) -> crate::confirmation::Intent {
    crate::confirmation::Intent {
        action: action.into(),
        printer: "p".into(),
        job: (action != "stop").then(|| "one".into()),
    }
}

#[tokio::test]
async fn changed_slots_or_saved_map_refuse_start_confirmation_without_a_send() {
    for change in ["material", "color", "empty", "map"] {
        let backend = telemetry();
        let safety = crate::safety::Safety::new(backend.clone());
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("input.3mf");
        std::fs::write(&file, b"synthetic unchanged bytes").unwrap();
        safety
            .prepare("one", &file, "p", Options::default())
            .await
            .unwrap();
        let confirmations = crate::confirmation::Confirmations::new(None);
        let challenge = confirmations
            .issue(
                &safety,
                intent("start"),
                Duration::ZERO,
                Duration::from_secs(60),
            )
            .await
            .unwrap();
        assert!(challenge.summary.contains("--slot-map 1=3"));
        match change {
            "material" => backend.printer.write().await.slots[0].material = Some("ABS".into()),
            "color" => backend.printer.write().await.slots[0].color = Some("#123456FF".into()),
            "empty" => backend.printer.write().await.slots[0].empty = Some(true),
            _ => *backend.note.write().await = "Selected --slot-map 1=0".into(),
        }
        let error = confirmations
            .consume(
                &safety,
                &challenge.id,
                &intent("start"),
                None,
                Duration::ZERO,
            )
            .await
            .unwrap_err();
        assert!(matches!(error, Error::NotSent(_)), "{change}: {error}");
        assert!(error.to_string().contains("changed since you confirmed"));
    }
}

#[tokio::test]
async fn slot_changes_do_not_invalidate_stop_or_cancel() {
    for action in ["stop", "cancel"] {
        let backend = telemetry();
        {
            let mut printer = backend.printer.write().await;
            printer.state = crate::backend::PrinterState::Printing;
            printer.job_id = Some("live".into());
            printer.job_name = Some("Synthetic".into());
        }
        let safety = crate::safety::Safety::new(backend.clone());
        let confirmations = crate::confirmation::Confirmations::new(None);
        let challenge = confirmations
            .issue(
                &safety,
                intent(action),
                Duration::ZERO,
                Duration::from_secs(60),
            )
            .await
            .unwrap();
        backend.printer.write().await.slots.clear();
        *backend.note.write().await = "Damaged slot review".into();
        confirmations
            .consume(
                &safety,
                &challenge.id,
                &intent(action),
                None,
                Duration::ZERO,
            )
            .await
            .unwrap();
    }
}

#[test]
fn optional_map_damage_is_local_and_known_file_filament_numbers_are_checked() {
    let options: Options = serde_json::from_value(json!({"slot_map":{"damaged":true}})).unwrap();
    assert!(options.validate().is_err());
    let options: Options = serde_json::from_value(json!({"future":true,"slot_map":"1=3"})).unwrap();
    assert!(options.validate().is_ok());
    let bytes = archive(br#"{"filament_type":["PLA"]}"#);
    assert!(check_file_map(&bytes, Some("1=3")).is_ok());
    assert!(check_file_map(&bytes, Some("1=3,2=0")).is_err());
    let text = review(
        &archive(br##"{"filament_type":["PLA"],"filament_colour":["#00FF00"]}"##),
        &loaded(),
        &Map::new(),
    );
    assert!(text.contains("--slot-map 1=3"));
    assert!(text.contains("ams_mapping = { \"1\" = 3 }"));
}

#[test]
fn every_slot_field_has_an_api_table_entry() {
    crate::api_field_docs::assert_fields(&loaded()[0], "### Filament slot fields");
}

#[test]
fn selected_map_drives_the_existing_payload_without_using_suggestions() {
    use std::io::Write;
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, bytes) in [
        ("Metadata/plate_1.gcode", b"G1 X0\n".as_slice()),
        (
            "Metadata/project_settings.config",
            br#"{"filament_type":["PLA","PETG"]}"#.as_slice(),
        ),
    ] {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(bytes).unwrap();
    }
    let bytes = zip.finish().unwrap().into_inner();
    let original = crate::config::Printer {
        kind: Some("bambu".into()),
        ams_mapping: parse_map("1=0,2=1").unwrap(),
        ..Default::default()
    };
    let config = configured(&original, Some("1=3,2=0")).unwrap();
    let payload = crate::bambu::start_payload(&config, "job.gcode.3mf", "job", &bytes, 1).unwrap();
    assert_eq!(payload["print"]["ams_mapping"], json!([3, 0]));
    assert_eq!(original.ams_mapping, parse_map("1=0,2=1").unwrap());
    let mut estimate = Estimate::default();
    append_review(
        &mut estimate,
        &bytes,
        &loaded(),
        &config.ams_mapping,
        Some("1=3,2=0"),
    );
    assert!(estimate
        .note
        .unwrap()
        .contains("Selected --slot-map 1=3,2=0"));
    let payload =
        crate::bambu::start_payload(&original, "job.gcode.3mf", "job", &bytes, 1).unwrap();
    assert_eq!(payload["print"]["ams_mapping"], json!([0, 1]));
}

#[test]
fn report_text_does_not_repeat_private_connection_values() {
    let mut slots = loaded();
    slots[0].material = Some("access-code".into());
    slots[0].name = Some("printer.private".into());
    redact(
        &mut slots,
        &[Some("access-code"), Some("printer.private"), None],
    );
    let report = serde_json::to_string(&slots).unwrap();
    assert!(!report.contains("access-code"));
    assert!(!report.contains("printer.private"));
}

#[test]
fn slot_review_keeps_spool_usage_and_cost_measurements_separate() {
    let mut estimate = Estimate {
        filaments: vec![crate::spools::Filament {
            slot: 7,
            filament_g: Some(12.5),
            material: Some("PLA".into()),
        }],
        cost_filaments: vec![crate::cost::Measurement {
            profile: Some("PLA".into()),
            material: Some("PLA".into()),
            milligrams: 12500,
        }],
        ..Default::default()
    };
    let before = serde_json::to_value(&estimate).unwrap();
    append_review(
        &mut estimate,
        &archive(br#"{"filament_type":["PLA"]}"#),
        &loaded(),
        &parse_map("1=3").unwrap(),
        Some("1=3"),
    );
    let after = serde_json::to_value(&estimate).unwrap();
    assert_eq!(before["filaments"], after["filaments"]);
    assert_eq!(before["cost_filaments"], after["cost_filaments"]);
}
