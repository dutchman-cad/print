//! Saved crash boundaries, derived from real preparation and confirmed-start records.
use serde_json::Value;

pub const POINTS: [&str; 6] = [
    "prepared",
    "attempt_recorded",
    "upload_done",
    "start_sent",
    "outcome_confirmed",
    "cancelling",
];

pub fn checkpoint(prepared: &Value, confirmed: &Value, point: &str) -> Value {
    let mut saved = confirmed.clone();
    if point == "prepared" {
        return prepared.clone();
    }
    if point != "outcome_confirmed" && point != "cancelling" {
        saved["one"]["job"] = prepared["one"]["job"].clone();
        // The remote execution id is learned only by outcome reconciliation.
        saved["one"]["remote"] = Value::Null;
    }
    if point == "upload_done" {
        saved["one"]["attempted"] = Value::Bool(false);
    }
    saved["one"]["cancelling"] = Value::Bool(point == "cancelling");
    saved
}
