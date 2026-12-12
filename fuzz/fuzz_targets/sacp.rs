#![no_main]
use libfuzzer_sys::fuzz_target;
fuzz_target!(|data: &[u8]| {
    let _ = dutchman_print::snapmaker::sacp::parse_modules(data);
    let _ = dutchman_print::snapmaker::sacp::parse_machine(data);
    let mut decoder = dutchman_print::snapmaker::sacp::Decoder::default();
    for chunk in data.chunks(17) {
        decoder.push(chunk);
        while decoder.next_packet().is_some() {}
    }
});
