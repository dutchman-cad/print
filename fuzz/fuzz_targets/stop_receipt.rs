#![no_main]
use libfuzzer_sys::fuzz_target;
fuzz_target!(|data: &[u8]| {
    dutchman_print::safety::fuzz_stop_receipt(data);
});
