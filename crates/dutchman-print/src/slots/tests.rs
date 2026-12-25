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
fn every_slot_field_has_an_api_table_entry() {
    crate::api_field_docs::assert_fields(&loaded()[0], "### Filament slot fields");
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
