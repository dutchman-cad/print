//! This module is compiled inside `printers` to check saved state without a connection.
use super::*;

#[tokio::test]
async fn damaged_slot_fields_do_not_break_restoration_or_job_lookup_for_cancel() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("jobs.json");
    let config: crate::config::Config = toml::from_str("[backend]\nkind='printers'\n").unwrap();
    let backend = Printers::new(config).unwrap();
    for damaged in [
        serde_json::json!(false),
        serde_json::json!({"future":true}),
        serde_json::json!("invalid"),
    ] {
        let bytes = serde_json::to_vec(&serde_json::json!({"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa":{
            "slot_map":damaged.clone(),"slot_observation":damaged,"newer_field":true,
            "job":{"id":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","printer":"p","name":"Synthetic","state":"ready","estimate":{},"progress":null,"seconds_left":null},
            "path":"synthetic.gcode","digest":"synthetic","info":null,"remote":null,
            "attempted":false,"filename":"synthetic.gcode","profiles":null
        }})).unwrap();
        std::fs::write(&path, bytes).unwrap();
        backend.restore(&path).await.unwrap();
        assert_eq!(
            backend
                .job_printer("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
                .await
                .unwrap(),
            "p"
        );
        let jobs = backend.jobs.lock().await;
        let job = jobs.get("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa").unwrap();
        assert!(crate::slots::saved(&job.slot_map).is_err());
        assert!(crate::slots::check_snapshot(&job.slot_observation, vec![]).is_err());
    }
}
