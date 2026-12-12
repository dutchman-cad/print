#![no_main]
use libfuzzer_sys::fuzz_target;
fuzz_target!(|data: &[u8]| {
    let _ = dutchman_print::snapmaker::http::Machine::from_connect(
        &serde_json::from_slice::<serde_json::Value>(data).unwrap_or_default(),
        "",
    );
    if let Ok(value) = serde_json::from_slice::<serde_json::Value>(data) {
        let machine = dutchman_print::snapmaker::http::Machine::from_connect(&value, "");
        let _ = dutchman_print::snapmaker::http::status(&Default::default(), &value, &machine);
    }
});
