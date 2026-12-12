#![no_main]
use libfuzzer_sys::fuzz_target;
fuzz_target!(|data: &[u8]| {
    let _ = dutchman_print::repetier::fuzz_parse(data);
});
