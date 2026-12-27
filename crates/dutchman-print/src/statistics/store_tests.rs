use super::*;
use crate::statistics::tests::record;
fn now() -> OffsetDateTime {
    parse_time("2026-12-25T00:00:00Z").unwrap()
}
fn journal(root: &Path, records: &[Record]) {
    let mut text = String::new();
    for r in records {
        text.push_str(&serde_json::to_string(r).unwrap());
        text.push('\n');
    }
    std::fs::write(root.join("history.jsonl"), text).unwrap();
}
#[tokio::test]
async fn rollover_and_restart_keep_more_than_ten_thousand_without_double_counting() {
    let dir = tempfile::tempdir().unwrap();
    let records: Vec<_> = (0..10000).map(|i| record(i, "a", "done", 60)).collect();
    journal(dir.path(), &records);
    crate::history::append(dir.path(), &record(10000, "a", "done", 60))
        .await
        .unwrap();
    assert_eq!(
        crate::history::journal(dir.path()).await.unwrap().len(),
        10000
    );
    for _ in 0..2 {
        let r = query(dir.path(), &Filter::default(), now()).await.unwrap();
        assert_eq!(r.totals.count, 10001);
        assert_eq!(r.totals.seconds, 600060);
    }
    crate::history::append(dir.path(), &record(10000, "a", "done", 60))
        .await
        .unwrap();
    assert_eq!(
        query(dir.path(), &Filter::default(), now())
            .await
            .unwrap()
            .totals
            .count,
        10001
    );
    let f = Filter {
        since: Some("2026-12-01T00:00:00Z".into()),
        ..Filter::default()
    };
    let r = query(dir.path(), &f, now()).await.unwrap();
    assert_eq!(r.totals.count, 10000);
    assert!(r.notes.iter().any(|n| n.contains("retained 10,000")));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(
            std::fs::metadata(dir.path().join("statistics.json"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
}
#[tokio::test]
async fn checkpoint_before_rotation_replays_once_and_receipt_correction_does_not_change_identity() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = record(1, "a", "cancelled", 60);
    journal(dir.path(), &[r.clone()]);
    archive(dir.path(), &r).await.unwrap();
    archive(dir.path(), &r).await.unwrap();
    assert_eq!(
        query(dir.path(), &Filter::default(), now())
            .await
            .unwrap()
            .totals
            .count,
        1
    );
    // An ordinary history receipt correction can happen after checkpoint and before retry.
    r.outcome = "stopped".into();
    journal(dir.path(), &[r.clone()]);
    archive(dir.path(), &r).await.unwrap();
    assert_eq!(
        query(dir.path(), &Filter::default(), now())
            .await
            .unwrap()
            .totals
            .count,
        1
    );
    assert_eq!(
        query(dir.path(), &Filter::default(), now())
            .await
            .unwrap()
            .totals
            .stopped,
        1
    );
    journal(dir.path(), &[record(2, "a", "done", 60)]);
    assert_eq!(
        query(dir.path(), &Filter::default(), now())
            .await
            .unwrap()
            .totals
            .count,
        2
    );
}
#[tokio::test]
async fn damage_is_preserved_and_incomplete_marker_survives_restart() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("statistics.json"), "{broken").unwrap();
    journal(dir.path(), &[record(1, "a", "done", 1)]);
    for _ in 0..2 {
        let r = query(dir.path(), &Filter::default(), now()).await.unwrap();
        assert_eq!(r.totals.count, 1);
        assert!(r.notes.iter().any(|n| n.contains("incomplete")));
    }
    let copies: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| {
            p.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("statistics.damaged-")
        })
        .collect();
    assert_eq!(copies.len(), 1);
    assert_eq!(std::fs::read_to_string(&copies[0]).unwrap(), "{broken");
}
#[tokio::test]
async fn unknown_fields_are_ignored_and_size_limit_is_enforced() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("statistics.json"),
        r#"{"version":1,"future":{"x":1}}"#,
    )
    .unwrap();
    assert_eq!(
        query(dir.path(), &Filter::default(), now())
            .await
            .unwrap()
            .totals
            .count,
        0
    );
    let file = std::fs::File::create(dir.path().join("statistics.json")).unwrap();
    file.set_len(MAX_BYTES + 1).unwrap();
    drop(file);
    let r = query(dir.path(), &Filter::default(), now()).await.unwrap();
    assert!(r.notes.iter().any(|n| n.contains("incomplete")));
}

#[tokio::test]
async fn recovery_marker_keeps_gap_visible_if_restart_interrupts_quarantine() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("statistics-recovery.json"),
        br#"{"incomplete":true}"#,
    )
    .unwrap();
    let report = query(dir.path(), &Filter::default(), now()).await.unwrap();
    assert!(report.notes.iter().any(|n| n.contains("incomplete")));
}
#[tokio::test]
async fn a_new_print_is_recorded_when_statistics_cannot_be_saved() {
    let dir = tempfile::tempdir().unwrap();
    let records: Vec<_> = (0..10000).map(|i| record(i, "a", "done", 60)).collect();
    journal(dir.path(), &records);
    // A folder in the way can be neither read nor replaced.
    std::fs::create_dir(dir.path().join("statistics.json")).unwrap();
    crate::history::append(dir.path(), &record(10000, "a", "done", 60))
        .await
        .unwrap();
    let kept = crate::history::journal(dir.path()).await.unwrap();
    assert_eq!(kept.len(), 10000);
    assert_eq!(
        kept.last().unwrap().job_id,
        record(10000, "a", "done", 60).job_id
    );
}

#[tokio::test]
async fn byte_rotation_replay_counts_every_evicted_record_once() {
    let root = tempfile::tempdir().unwrap();
    let records = vec![
        super::super::tests::record(1, "a", "done", 60),
        super::super::tests::record(2, "a", "failed", 60),
        super::super::tests::record(3, "a", "done", 60),
    ];
    // A failed journal replacement leaves its archived prefix in the old journal.
    archive_prefix(root.path(), &records, 2).await.unwrap();
    archive_prefix(root.path(), &records, 2).await.unwrap();
    let saved = load(root.path()).await.unwrap();
    assert_eq!(saved.totals.count, 2);
    assert_eq!(saved.totals.done, 1);
    let bytes: Vec<u8> = records
        .iter()
        .flat_map(|record| {
            let mut bytes = serde_json::to_vec(record).unwrap();
            bytes.push(b'\n');
            bytes
        })
        .collect();
    std::fs::write(root.path().join("history.jsonl"), bytes).unwrap();
    let report = query(root.path(), &Filter::default(), OffsetDateTime::now_utc())
        .await
        .unwrap();
    assert_eq!(report.totals.count, 3);
    assert_eq!(report.totals.done, 2);
    archive_prefix(root.path(), &records, 3).await.unwrap();
    assert_eq!(load(root.path()).await.unwrap().totals.count, 3);
}
