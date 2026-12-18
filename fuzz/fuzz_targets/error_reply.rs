#![no_main]
use libfuzzer_sys::fuzz_target;
use std::sync::OnceLock;
fuzz_target!(|data: &[u8]| {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    let runtime = RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
    });
    let kind = data.first().copied().unwrap_or(0);
    // Bound work, but permit messages much larger than the reply cap. Invalid UTF-8
    // becomes replacement characters, just as at the HTTP text boundary.
    let payload = data.get(1..data.len().min(1 << 20)).unwrap_or_default();
    let message = String::from_utf8_lossy(payload).into_owned();
    for bytes in runtime
        .block_on(dutchman_print::fuzz_error_reply(kind, message))
        .unwrap()
    {
        assert!(bytes.len() <= dutchman_print::error_reply::MAX_BYTES);
        let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert!(value.get("error").unwrap().is_string());
        assert_eq!(
            value.get("sent"),
            (kind % 8 == 3).then_some(&serde_json::Value::Bool(false))
        );
    }
});
