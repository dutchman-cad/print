//! An already sliced file that may go to other printers: which ones the queue proposes, and that
//! each prepares and checks the file for itself. Simulated and mock printers only.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
use axum::{
    body::Body,
    http::{Method, Request},
    Router,
};
use dutchman_print::{config::Config, printers::Printers, simulated::Simulated};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Arc;
use tower::ServiceExt as _;

#[path = "helpers/controls.rs"]
mod controls;
#[path = "helpers/duet.rs"]
mod duet;
#[path = "helpers/ipv6.rs"]
mod ipv6;
#[path = "helpers/moonraker.rs"]
mod moonraker;
use moonraker::stalled_reply;

const GCODE: &str = "; estimated printing time (normal mode) = 1m\n; filament used [mm] = 120\nT0\nG1 X0\n; printer_model = MINI\n; nozzle_diameter = 0.4\n";
const UNNAMED: &str = "This file is already sliced and names no printer model, so Print cannot tell whether it fits another printer. Set the target to the printer it was added for, or add the other printer's own file with that printer.";
const WAITING: &str = "No compatible idle printer with a cleared bed is available.";

struct Farm {
    app: Router,
}

fn settings(dir: &Path) -> dutchman_print::ServerConfig {
    let mut settings = dutchman_print::ServerConfig::default();
    settings.storage.data_dir = dir.into();
    settings.storage.min_free = 0;
    settings
}

/// Simulated printers from id, model and `sliced_for`.
fn farm(dir: &Path, printers: &[(&str, &str, &str)]) -> Farm {
    let mut config = String::from("[backend]\nkind='simulated'\n");
    for (id, model, sliced_for) in printers {
        config.push_str(&format!(
            "[[printers]]\nid='{id}'\nname='{id}'\nmodel='{model}'\nsliced_for=[{sliced_for}]\n"
        ));
    }
    let clock = Arc::new(dutchman_print::simulated::SystemClock::default());
    let backend = Simulated::new(toml::from_str(&config).unwrap(), clock).unwrap();
    Farm {
        app: dutchman_print::router(Arc::new(backend), settings(dir)),
    }
}

/// Mock printers in this order, each with an id and named MINI unless its config says otherwise.
fn real(dir: &Path, printers: Vec<(&str, Config)>) -> Farm {
    let mut all: Option<Config> = None;
    for (id, mut config) in printers {
        let mut printer = config.printers.remove(0);
        printer.id = id.into();
        printer.name = id.into();
        printer.slicer = Some("none".into());
        printer.printer_profile = None;
        printer.print_profile = None;
        // The other kinds report no filament, so it is what the configuration says.
        printer.filament_profile = Some("PLA".into());
        printer.nozzle_type = Some("brass".into());
        // What a Duet does not report.
        printer.setup = Some("shelf".into());
        printer.plate_type = Some("Textured PEI Plate".into());
        if printer.model == "Test model" {
            printer.model = "MINI".into();
        }
        config.slicer = None;
        all.get_or_insert(config).printers.push(printer);
    }
    let backend = Printers::new(all.unwrap()).unwrap();
    Farm {
        app: dutchman_print::router(Arc::new(backend), settings(dir)),
    }
}

impl Farm {
    async fn send(
        &self,
        method: Method,
        path: &str,
        content_type: &str,
        body: impl Into<Body>,
    ) -> (u16, Value) {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header("content-type", content_type)
            .header(
                "Plugin-Confirmation",
                dutchman_print::new_job_id().unwrap().repeat(2),
            )
            .body(body.into())
            .unwrap();
        let response = self.app.clone().oneshot(request).await.unwrap();
        let status = response.status().as_u16();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        (status, serde_json::from_slice(&bytes).unwrap_or_default())
    }
    async fn post(&self, path: &str, body: Value) -> (u16, Value) {
        self.send(Method::POST, path, "application/json", body.to_string())
            .await
    }
    async fn get(&self, path: &str) -> Value {
        let (status, reply) = self
            .send(Method::GET, path, "application/json", Body::empty())
            .await;
        assert_eq!(status, 200, "{path}: {reply}");
        reply
    }
    async fn upload(&self, printer: &str, gcode: &str) -> String {
        let path = format!("/api/v1/jobs?printer={printer}&name=part.gcode");
        let (status, job) = self
            .send(Method::POST, &path, "text/x.gcode", gcode.to_owned())
            .await;
        assert_eq!(status, 201, "{job}");
        job["id"].as_str().unwrap().into()
    }
    /// Uploads for one printer and queues for a target. Returns the entry.
    async fn add(&self, printer: &str, target: &str) -> Value {
        let job = self.upload(printer, GCODE).await;
        let (status, entry) = self
            .post("/api/v1/queue", json!({"job":job,"target":target}))
            .await;
        assert_eq!(status, 201, "{entry}");
        entry
    }
    async fn clear(&self, printer: &str) {
        let ask = json!({"action":"clear","printer":printer});
        let (status, asked) = self.post("/api/v1/confirmations", ask).await;
        assert_eq!(status, 201, "{asked}");
        let path = format!("/api/v1/printers/{printer}/clear");
        let (status, reply) = self.post(&path, json!({"confirmation":asked["id"]})).await;
        assert_eq!(status, 204, "{reply}");
    }
    /// The proposed printer of each entry, or the reason.
    async fn proposals(&self) -> Vec<String> {
        let proposals = self.get("/api/v1/queue/proposals").await;
        let text = |p: &Value| {
            p["printer"]
                .as_str()
                .or(p["reason"].as_str())
                .unwrap()
                .to_owned()
        };
        proposals.as_array().unwrap().iter().map(text).collect()
    }
    async fn ask(&self, entry: &Value, printer: &str) -> (u16, Value) {
        let path = format!(
            "/api/v1/queue/{}/confirmations",
            entry["id"].as_str().unwrap()
        );
        self.post(&path, json!({"printer":printer})).await
    }
    /// Reviews and starts an entry. Returns the question and the started job.
    async fn start(&self, entry: &Value, printer: &str) -> (String, Value) {
        let (status, asked) = self.ask(entry, printer).await;
        assert_eq!(status, 201, "{asked}");
        let path = format!("/api/v1/queue/{}/dispatch", entry["id"].as_str().unwrap());
        let (status, job) = self.post(&path, json!({"confirmation":asked["id"]})).await;
        assert_eq!(status, 200, "{job}");
        (asked["summary"].as_str().unwrap().into(), job)
    }
}

#[tokio::test]
async fn any_goes_to_an_identical_printer_with_its_own_job_and_review() {
    let dir = tempfile::tempdir().unwrap();
    let farm = farm(
        dir.path(),
        &[("a", "MINI", ""), ("xl", "XL", ""), ("b", "mini", "")],
    );
    let entry = farm.add("a", "any").await;
    assert_eq!(entry["file_model"], "MINI");
    // Nothing is proposed before a bed check, and never to another model.
    farm.clear("xl").await;
    assert_eq!(farm.proposals().await, [WAITING]);
    farm.clear("b").await;
    assert_eq!(farm.proposals().await, ["b"]);
    assert_eq!(farm.ask(&entry, "a").await.0, 409);
    assert_eq!(farm.ask(&entry, "xl").await.0, 409);
    let (question, job) = farm.start(&entry, "b").await;
    assert!(
        question.contains("names the printer model \"MINI\", which matches this printer"),
        "{question}"
    );
    assert_eq!(job["printer"], "b");
    assert_eq!(job["state"], "printing");
    assert_eq!(job["estimate"]["sliced"], true);
    assert_ne!(job["id"], entry["job"]);
    // The new job holds the same bytes.
    let copy = dir.path().join(job["id"].as_str().unwrap());
    assert_eq!(
        std::fs::read_to_string(copy.join("input.gcode")).unwrap(),
        GCODE
    );
}

#[tokio::test]
async fn the_default_stays_and_a_file_without_a_name_is_refused_elsewhere() {
    let dir = tempfile::tempdir().unwrap();
    let farm = farm(dir.path(), &[("a", "MINI", ""), ("b", "MINI", "")]);
    let entry = farm.add("a", "a").await;
    assert_eq!(entry.get("file_model"), None);
    farm.clear("b").await;
    assert_eq!(farm.proposals().await, [WAITING]);
    assert_eq!(farm.ask(&entry, "b").await.0, 409);

    let unnamed = GCODE.replace("; printer_model = MINI\n", "");
    let job = farm.upload("a", &unnamed).await;
    for target in ["any", "b"] {
        let body = json!({"job":job,"target":target,"copies":2});
        let (status, reply) = farm.post("/api/v1/queue", body).await;
        assert_eq!(status, 409, "{reply}");
        assert_eq!(reply["error"], UNNAMED);
    }
    let body = json!({"job":job,"target":"a"});
    assert_eq!(farm.post("/api/v1/queue", body).await.0, 201);
}

#[tokio::test]
async fn sliced_for_on_only_one_printer_opens_only_that_one() {
    let dir = tempfile::tempdir().unwrap();
    let farm = farm(
        dir.path(),
        &[
            ("a", "MINI", ""),
            ("plain", "Original Prusa MINI+", ""),
            ("listed", "Original Prusa MINI+", "'MINI'"),
        ],
    );
    farm.add("a", "plain").await;
    farm.add("a", "any").await;
    farm.clear("plain").await;
    let proposals = farm.proposals().await;
    // The named printer's refusal says what to do.
    assert!(
        proposals[0].contains("printer plain is configured as model")
            && proposals[0].ends_with("sliced_for = [\"MINI\"]"),
        "{proposals:?}"
    );
    assert_eq!(proposals[1], WAITING);
    farm.clear("listed").await;
    assert_eq!(farm.proposals().await[1], "listed");
}

#[tokio::test]
async fn copies_print_on_two_printers_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let farm = farm(dir.path(), &[("a", "MINI", ""), ("b", "MINI", "")]);
    let job = farm.upload("a", GCODE).await;
    let body = json!({"job":job,"target":"any","copies":3});
    let (status, entries) = farm.post("/api/v1/queue", body).await;
    assert_eq!(status, 201, "{entries}");
    farm.clear("a").await;
    farm.clear("b").await;
    assert_eq!(farm.proposals().await, ["a", "b", WAITING]);
    let (_, first) = farm.start(&entries[0], "a").await;
    let (_, second) = farm.start(&entries[1], "b").await;
    assert_eq!(first["printer"], "a");
    assert_eq!(second["printer"], "b");
    // The list names the bed check that the last copy waits for.
    for printer in ["a", "b"] {
        let ask = json!({"action":"stop","printer":printer});
        let (_, asked) = farm.post("/api/v1/confirmations", ask).await;
        let path = format!("/api/v1/printers/{printer}/stop");
        let (status, _) = farm.post(&path, json!({"confirmation":asked["id"]})).await;
        assert_eq!(status, 200);
    }
    let list = farm.get("/api/v1/queue?details=true").await;
    assert_eq!(list.as_array().unwrap().len(), 1);
    assert_eq!(list[0]["bed_check"], "a");
    farm.clear("b").await;
    assert_eq!(farm.proposals().await, ["b"]);
    farm.start(&entries[2], "b").await;
}

#[tokio::test]
async fn an_entry_survives_a_restart_and_follows_the_new_configuration() {
    let dir = tempfile::tempdir().unwrap();
    let entry = {
        let farm = farm(dir.path(), &[("a", "MINI", ""), ("b", "MINI", "")]);
        farm.add("a", "any").await
    };
    // The same machine now has another model, so the file is no longer for it.
    {
        let farm = farm(dir.path(), &[("a", "MINI", ""), ("b", "XL", "")]);
        farm.clear("b").await;
        // It waits for a bed check on the first printer instead.
        assert!(farm.proposals().await[0].contains("Check the bed"));
        assert_eq!(farm.ask(&entry, "b").await.0, 409);
    }
    let farm = farm(dir.path(), &[("a", "MINI", ""), ("b", "MINI", "")]);
    farm.clear("b").await;
    assert_eq!(farm.proposals().await, ["b"]);
    let (_, job) = farm.start(&entry, "b").await;
    assert_eq!(job["printer"], "b");
}

#[tokio::test]
async fn a_stored_file_that_changed_is_never_prepared_for_another_printer() {
    let dir = tempfile::tempdir().unwrap();
    let farm = farm(dir.path(), &[("a", "MINI", ""), ("b", "MINI", "")]);
    let entry = farm.add("a", "any").await;
    let stored = dir
        .path()
        .join(entry["job"].as_str().unwrap())
        .join("input.gcode");
    std::fs::write(stored, GCODE.replace("X0", "X9")).unwrap();
    farm.clear("b").await;
    let (status, reply) = farm.ask(&entry, "b").await;
    assert_eq!(status, 409, "{reply}");
    assert!(reply["error"].as_str().unwrap().contains("changed"));
}

/// The nozzle that a Duet's owner configured for it.
fn nozzle(mut config: Config, diameter: f64) -> Config {
    config.printers[0].nozzle_diameter = Some(diameter);
    config
}

#[tokio::test]
async fn real_kinds_check_nozzle_and_kind_and_send_the_same_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let (a, wide, twin) = (
        duet::Fake::new().await,
        duet::Fake::new().await,
        duet::Fake::new().await,
    );
    let klipper = moonraker::Fake::new().await;
    let farm = real(
        dir.path(),
        vec![
            ("a", a.config()),
            ("wide", nozzle(wide.config(), 0.6)),
            ("klipper", klipper.config()),
            ("twin", twin.config()),
        ],
    );
    let any = farm.add("a", "any").await;
    farm.add("a", "wide").await;
    farm.add("a", "klipper").await;
    farm.clear("wide").await;
    farm.clear("klipper").await;
    let proposals = farm.proposals().await;
    assert_eq!(proposals[0], WAITING);
    assert!(
        proposals[1].contains("nozzle is 0.6 mm"),
        "{}",
        proposals[1]
    );
    assert!(
        proposals[2].contains("sliced for a duet printer, but printer klipper is a moonraker"),
        "{}",
        proposals[2]
    );
    for printer in ["wide", "klipper"] {
        assert_eq!(farm.ask(&any, printer).await.0, 409);
    }
    farm.clear("twin").await;
    assert_eq!(farm.proposals().await[0], "twin");
    let (question, job) = farm.start(&any, "twin").await;
    assert!(question.contains("\"MINI\""), "{question}");
    assert_eq!(job["printer"], "twin");
    assert_eq!(job["state"], "printing");
    {
        let machine = twin.shared.machine.lock().await;
        assert_eq!(machine.files.len(), 1);
        assert!(machine.files.values().all(|f| f == GCODE.as_bytes()));
    }
    for other in [&a, &wide] {
        assert!(other.shared.machine.lock().await.files.is_empty());
        assert!(other.commands().await.is_empty());
    }
    assert!(klipper.commands().await.is_empty());
}

#[tokio::test]
async fn a_configuration_changed_after_the_review_needs_a_new_check() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (duet::Fake::new().await, duet::Fake::new().await);
    let entry = {
        let farm = real(dir.path(), vec![("a", a.config()), ("b", b.config())]);
        let entry = farm.add("a", "any").await;
        farm.clear("b").await;
        let (status, asked) = farm.ask(&entry, "b").await;
        assert_eq!(status, 201, "{asked}");
        entry
    };
    // Prepared for b, which now has another nozzle.
    let farm = real(
        dir.path(),
        vec![("a", a.config()), ("b", nozzle(b.config(), 0.6))],
    );
    farm.clear("b").await;
    assert_eq!(farm.proposals().await, [WAITING]);
    assert_eq!(farm.ask(&entry, "b").await.0, 409);
    assert!(b.commands().await.is_empty());
}

#[tokio::test]
async fn a_printer_removed_from_the_configuration_blocks_only_what_needs_it() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (duet::Fake::new().await, duet::Fake::new().await);
    {
        let farm = real(dir.path(), vec![("a", a.config()), ("b", b.config())]);
        farm.add("a", "any").await;
        farm.add("a", "b").await;
    }
    {
        // Without the first printer nothing says which kind the file is for.
        let farm = real(dir.path(), vec![("b", b.config())]);
        farm.clear("b").await;
        for reason in farm.proposals().await {
            assert!(
                reason.contains("added for a printer that is no longer"),
                "{reason}"
            );
        }
    }
    let farm = real(dir.path(), vec![("a", a.config())]);
    farm.clear("a").await;
    let proposals = farm.proposals().await;
    assert_eq!(proposals[0], "a");
    assert!(
        proposals[1].starts_with("Printer b is no longer in the configuration."),
        "{}",
        proposals[1]
    );
}

#[tokio::test]
async fn another_firmware_or_an_unread_source_is_never_taken_as_identical() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (moonraker::Fake::new().await, moonraker::Fake::new().await);
    b.shared.machine.lock().await.mcu_version = "other".into();
    let farm = real(dir.path(), vec![("a", a.config()), ("b", b.config())]);
    let entry = farm.add("a", "b").await;
    farm.clear("b").await;
    let reason = farm.proposals().await.remove(0);
    assert!(
        reason.contains("their firmware version of mcu differs"),
        "{reason}"
    );
    assert_eq!(farm.ask(&entry, "b").await.0, 409);
    assert!(a.commands().await.is_empty() && b.commands().await.is_empty());
}

#[tokio::test]
async fn a_klipper_setting_that_changes_the_print_keeps_printers_apart() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (moonraker::Fake::new().await, moonraker::Fake::new().await);
    b.shared.machine.lock().await.settings["safe_z_home"] =
        json!({"home_xy_position": [125.0, 105.0]});
    let farm = real(dir.path(), vec![("a", a.config()), ("b", b.config())]);
    let entry = farm.add("a", "b").await;
    farm.clear("b").await;
    let reason = farm.proposals().await.remove(0);
    assert!(reason.contains("[safe_z_home]"), "{reason}");
    assert_eq!(farm.ask(&entry, "b").await.0, 409);
    assert!(a.commands().await.is_empty() && b.commands().await.is_empty());
}

#[tokio::test]
async fn both_printers_are_read_again_right_before_the_other_one_prepares() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (moonraker::Fake::new().await, moonraker::Fake::new().await);
    let farm = real(dir.path(), vec![("a", a.config()), ("b", b.config())]);
    let entry = farm.add("a", "any").await;
    farm.clear("b").await;
    assert_eq!(farm.proposals().await, ["b"]);
    // The match is still cached, but the source can no longer be read.
    a.shared.machine.lock().await.auth = true;
    let (status, reply) = farm.ask(&entry, "b").await;
    assert_eq!(status, 409, "{reply}");
    let error = reply["error"].as_str().unwrap();
    assert!(
        error.contains("cannot read the setup of printer a"),
        "{error}"
    );
    assert!(a.commands().await.is_empty() && b.commands().await.is_empty());
}

#[tokio::test]
async fn the_second_printers_copy_has_its_own_review_and_preview() {
    // Only the PNG signature, which is all that keeping a preview looks at.
    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (moonraker::Fake::new().await, moonraker::Fake::new().await);
    let farm = real(dir.path(), vec![("a", a.config()), ("b", b.config())]);
    let gcode = format!("; thumbnail begin 16x16 12\n; iVBORw0KGgo=\n; thumbnail end\n{GCODE}");
    let first = farm.upload("a", &gcode).await;
    let body = json!({"job":first,"target":"b"});
    let (status, entry) = farm.post("/api/v1/queue", body).await;
    assert_eq!(status, 201, "{entry}");
    farm.clear("a").await;
    farm.clear("b").await;
    // The person reviews the first printer's job, and does not start it.
    let ask = json!({"action":"start","printer":"a","job":first});
    let (status, review) = farm.post("/api/v1/confirmations", ask).await;
    assert_eq!(status, 201, "{review}");

    let (status, asked) = farm.ask(&entry, "b").await;
    assert_eq!(status, 201, "{asked}");
    let path = format!("/api/v1/queue/{}/dispatch", entry["id"].as_str().unwrap());
    let (status, reply) = farm.post(&path, json!({"confirmation":review["id"]})).await;
    assert!(status >= 400, "{status} {reply}");
    assert!(a.commands().await.is_empty() && b.commands().await.is_empty());

    let (status, job) = farm.post(&path, json!({"confirmation":asked["id"]})).await;
    assert_eq!(status, 200, "{job}");
    assert_eq!(job["printer"], "b");
    let second = job["id"].as_str().unwrap();
    assert_ne!(second, first);
    let (status, _) = farm
        .send(
            Method::GET,
            &format!("/api/v1/jobs/{second}/preview.png"),
            "application/json",
            Body::empty(),
        )
        .await;
    assert_eq!(status, 200);
    // In the new job's own folder, not borrowed from the first one.
    let kept = dir.path().join(second).join("preview.png");
    assert_eq!(std::fs::read(kept).unwrap(), PNG);
    assert!(a.commands().await.is_empty());
}
