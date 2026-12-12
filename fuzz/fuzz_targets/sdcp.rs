#![no_main]
use libfuzzer_sys::fuzz_target;
fuzz_target!(|data: &[u8]| {
    let _ = dutchman_print::elegoo_sdcp::report(
        &Default::default(),
        &serde_json::from_slice::<serde_json::Value>(data).unwrap_or_default(),
    );
});
