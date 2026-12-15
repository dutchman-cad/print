#![no_main]
use libfuzzer_sys::fuzz_target;
fuzz_target!(|data: &[u8]| {
    dutchman_print::moonraker::monitor::fuzz_parse(data);
});
