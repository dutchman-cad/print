#![no_main]
use libfuzzer_sys::fuzz_target;
fuzz_target!(|data: &[u8]| {
    let _ = dutchman_print::config::Config::from_text(
        std::str::from_utf8(data).unwrap_or_default(),
        None,
    );
});
