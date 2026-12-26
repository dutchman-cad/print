#![no_main]
use libfuzzer_sys::fuzz_target;
fuzz_target!(|data: &[u8]| {
    dutchman_print::upload::fuzz_bgcode(data);
});
