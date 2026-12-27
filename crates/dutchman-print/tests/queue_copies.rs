//! Queueing several copies of one part: simulated printers only, no printer connections.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
use std::collections::BTreeSet;
use std::io::{Cursor, Write as _};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use dutchman_print::simulated::{Clock, Simulated};
use dutchman_print::{new_job_id, router, ServerConfig};
use http_body_util::BodyExt as _;
use serde_json::{json, Value};
use tower::ServiceExt as _;

const FARM: &str = "[backend]\nkind='simulated'\n[[printers]]\nid='demo'\nname='Demo'\nmodel='Example'\n[[printers]]\nid='second'\nname='Second'\nmodel='Example'\n";
const UNCERTAIN: &str = "[backend]\nkind='simulated'\n[[printers]]\nid='demo'\nname='Demo'\nmodel='Example'\nuncertain_controls=['start']\n";

#[derive(Default)]
struct TestClock(AtomicU64);
impl Clock for TestClock {
    fn now(&self) -> Duration {
        Duration::from_secs(self.0.load(Ordering::SeqCst))
    }
}
struct Farm {
    app: Router,
    clock: Arc<TestClock>,
}
impl Farm {
    fn start(dir: &Path, config: &str, clock: Arc<TestClock>, min_free: u64) -> Self {
        let backend = Simulated::new(toml::from_str(config).unwrap(), clock.clone()).unwrap();
        let mut settings = ServerConfig {
            clock: clock.clone(),
            ..Default::default()
        };
        settings.storage.data_dir = dir.to_path_buf();
        settings.storage.min_free = min_free;
        Self {
            app: router(Arc::new(backend), settings),
            clock,
        }
    }
    fn new(dir: &Path) -> Self {
        Self::start(dir, FARM, Arc::default(), 0)
    }
    /// A new router and backend: only the files in the data folder survive.
    fn restart(self, dir: &Path) -> Self {
        let Self { app, clock } = self;
        drop(app);
        Self::start(dir, FARM, clock, 0)
    }
    async fn send(&self, request: Request<Body>) -> (StatusCode, Value) {
        let response = self.app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap()
        };
        (status, value)
    }
    async fn get(&self, path: &str) -> Value {
        let (status, value) = self
            .send(Request::get(path).body(Body::empty()).unwrap())
            .await;
        assert_eq!(status, StatusCode::OK, "{path}: {value}");
        value
    }
    async fn post(&self, path: &str, body: Value) -> (StatusCode, Value) {
        self.send(
            Request::post(path)
                .header("content-type", "application/json")
                .header("Plugin-Confirmation", new_job_id().unwrap().repeat(2))
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
    }
    async fn delete(&self, path: &str) -> (StatusCode, Value) {
        self.send(Request::delete(path).body(Body::empty()).unwrap())
            .await
    }
    async fn upload(&self) -> String {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, text) in [
            ("3D/demo.model", "<model/>"),
            ("[Content_Types].xml", "<Types/>"),
        ] {
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
        let (status, job) = self
            .send(
                Request::post("/api/v1/jobs?printer=demo&name=bracket.3mf")
                    .header("content-type", "model/3mf")
                    .body(Body::from(zip.finish().unwrap().into_inner()))
                    .unwrap(),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{job}");
        job["id"].as_str().unwrap().to_owned()
    }
    async fn copies(&self, job: &str, copies: Value) -> (StatusCode, Value) {
        self.post(
            "/api/v1/queue",
            json!({"job":job,"target":"any","copies":copies}),
        )
        .await
    }
    /// Upload one part and queue this many copies of it.
    async fn add(&self, copies: usize) -> Vec<Value> {
        let job = self.upload().await;
        let (status, added) = self.copies(&job, json!(copies)).await;
        assert_eq!(status, StatusCode::CREATED, "{added}");
        let added = added.as_array().unwrap().clone();
        assert_eq!(added[0]["job"], job.as_str());
        added
    }
    async fn queue(&self) -> Vec<Value> {
        self.get("/api/v1/queue").await.as_array().unwrap().clone()
    }
    async fn clear(&self, printer: &str) {
        let (status, c) = self
            .post(
                "/api/v1/confirmations",
                json!({"action":"clear","printer":printer}),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{c}");
        let path = format!("/api/v1/printers/{printer}/clear");
        let (status, reply) = self.post(&path, json!({"confirmation":c["id"]})).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{reply}");
    }
    async fn dispatch(&self, entry: &Value, printer: &str) -> (StatusCode, Value) {
        let path = format!("/api/v1/queue/{}", text(entry, "id"));
        let (status, c) = self
            .post(&format!("{path}/confirmations"), json!({"printer":printer}))
            .await;
        assert_eq!(status, StatusCode::CREATED, "{c}");
        self.post(&format!("{path}/dispatch"), json!({"confirmation":c["id"]}))
            .await
    }
    /// Let jobs outlive their time, then send a request that removes expired ones.
    async fn expire(&self) {
        self.clock.0.fetch_add(4000, Ordering::SeqCst);
        let (status, _) = self.delete("/api/v1/queue/missing").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
}
fn text<'a>(entry: &'a Value, field: &str) -> &'a str {
    entry[field].as_str().unwrap()
}
fn labels(entries: &[Value]) -> Vec<&str> {
    entries.iter().map(|e| text(&e["copy"], "label")).collect()
}
fn folders(dir: &Path) -> BTreeSet<String> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap())
        .filter(|entry| entry.file_type().unwrap().is_dir())
        .map(|entry| entry.file_name().into_string().unwrap())
        .collect()
}
fn saved_jobs(dir: &Path, file: &str) -> usize {
    let bytes = std::fs::read(dir.join(file)).unwrap();
    let jobs: Value = serde_json::from_slice(&bytes).unwrap();
    jobs.as_object().unwrap().len()
}

#[tokio::test]
async fn one_two_and_one_hundred_copies_share_one_upload() {
    for count in [1, 2, 100] {
        let dir = tempfile::tempdir().unwrap();
        let farm = Farm::new(dir.path());
        let added = farm.add(count).await;
        assert_eq!(farm.queue().await, added);
        assert_eq!(added.len(), count);
        for field in ["id", "job"] {
            let ids: BTreeSet<_> = added.iter().map(|e| text(e, field)).collect();
            assert_eq!(ids.len(), count, "every copy has its own {field}");
        }
        if count == 1 {
            assert!(added[0].get("copy").is_none());
        } else {
            let expected: Vec<_> = (1..=count)
                .map(|n| format!("bracket.3mf, {n} of {count}"))
                .collect();
            assert_eq!(labels(&added), expected);
        }
        for entry in &added {
            let job = farm
                .get(&format!("/api/v1/jobs/{}", text(entry, "job")))
                .await;
            assert_eq!(job["state"], "ready");
            assert_eq!(job["name"], "bracket.3mf");
        }
        // One upload was kept, and the copies did not add another.
        let only = BTreeSet::from([text(&added[0], "job").to_owned()]);
        assert_eq!(folders(dir.path()), only);
    }
}

#[tokio::test]
async fn omitted_copies_keep_the_single_entry_reply() {
    let dir = tempfile::tempdir().unwrap();
    let farm = Farm::new(dir.path());
    let job = farm.upload().await;
    let (status, entry) = farm
        .post("/api/v1/queue", json!({"job":job,"target":"any"}))
        .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(entry["job"], job.as_str());
    assert!(entry.get("copy").is_none());
}

#[tokio::test]
async fn copies_outside_one_to_one_hundred_add_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let farm = Farm::new(dir.path());
    let job = farm.upload().await;
    for copies in [0, 101] {
        let (status, error) = farm.copies(&job, json!(copies)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(error["error"], "Choose 1 to 100 copies.");
    }
    for copies in [json!(-1), json!(1.5), json!("2")] {
        let (status, _) = farm.copies(&job, copies).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    }
    assert!(farm.queue().await.is_empty());
    assert_eq!(saved_jobs(dir.path(), "saved.json"), 1);
}

#[tokio::test]
async fn a_nearly_full_queue_takes_all_copies_or_none() {
    let dir = tempfile::tempdir().unwrap();
    let waiting: Vec<_> = (0..4997)
        .map(|n| {
            json!({"id":format!("{n:032x}"),"job":format!("{:032x}", n + 10_000),"target":"any",
                   "profile":null,"kind":null,"reason":null,"prepared":null,"attempted":false})
        })
        .collect();
    std::fs::write(
        dir.path().join("queue.json"),
        serde_json::to_vec(&waiting).unwrap(),
    )
    .unwrap();
    let farm = Farm::new(dir.path());
    let job = farm.upload().await;
    let (status, error) = farm.copies(&job, json!(4)).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        error["error"],
        "The queue has no room for all of these copies. Remove entries or ask for fewer copies."
    );
    assert_eq!(farm.queue().await.len(), 4997);
    assert_eq!(saved_jobs(dir.path(), "saved.json"), 1);
    // Exactly the room that is left still works, with the same uploaded job.
    let (status, _) = farm.copies(&job, json!(3)).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(farm.queue().await.len(), 5000);
}

#[tokio::test]
async fn a_failed_save_adds_no_copy() {
    // A folder in place of a scratch file makes every save of that state fail.
    for scratch in ["saved.new", "safety.new", "queue.new"] {
        let dir = tempfile::tempdir().unwrap();
        let farm = Farm::new(dir.path());
        let job = farm.upload().await;
        let blocked = dir.path().join(scratch);
        std::fs::create_dir(&blocked).unwrap();
        let (status, error) = farm.copies(&job, json!(3)).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{scratch}");
        assert_eq!(
            error["error"],
            "Cannot keep the job files. Check the private data folder."
        );
        assert!(farm.queue().await.is_empty(), "{scratch}");
        assert!(!dir.path().join("queue.json").exists(), "{scratch}");
        if scratch == "queue.new" {
            // Print can't tell what queue.json lists now, so it keeps the jobs of the copies.
            assert_eq!(saved_jobs(dir.path(), "saved.json"), 3);
        }
        std::fs::remove_dir(&blocked).unwrap();

        // A restart at this point finds no copy either, and the uploaded job is still ready.
        let farm = farm.restart(dir.path());
        assert!(farm.queue().await.is_empty(), "{scratch}");
        let (status, added) = farm.copies(&job, json!(3)).await;
        assert_eq!(status, StatusCode::CREATED, "{scratch}: {added}");
        // Whatever the failed attempt left behind expires; the queued copies stay.
        farm.expire().await;
        assert_eq!(farm.queue().await.len(), 3);
        farm.clear("demo").await;
        assert_eq!(farm.dispatch(&added[0], "demo").await.0, StatusCode::OK);
        assert_eq!(saved_jobs(dir.path(), "saved.json"), 3, "{scratch}");
    }
}

// Free space is checked only on Unix.
#[cfg(unix)]
#[tokio::test]
async fn too_little_disk_space_adds_no_copy() {
    let dir = tempfile::tempdir().unwrap();
    let farm = Farm::new(dir.path());
    let job = farm.upload().await;
    let clock = farm.clock.clone();
    drop(farm);
    let farm = Farm::start(dir.path(), FARM, clock, u64::MAX);
    let (status, error) = farm.copies(&job, json!(2)).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        error["error"],
        "The server has too little storage for these copies. Free space, then add them again."
    );
    assert!(farm.queue().await.is_empty());
    assert_eq!(saved_jobs(dir.path(), "saved.json"), 1);
}

#[tokio::test]
async fn copies_survive_a_restart_and_keep_their_numbers() {
    let dir = tempfile::tempdir().unwrap();
    let farm = Farm::new(dir.path());
    let added = farm.add(3).await;
    let (status, _) = farm
        .delete(&format!("/api/v1/queue/{}", text(&added[1], "id")))
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let farm = farm.restart(dir.path());
    let left = farm.queue().await;
    assert_eq!(left, [added[0].clone(), added[2].clone()]);
    assert_eq!(
        labels(&left),
        ["bracket.3mf, 1 of 3", "bracket.3mf, 3 of 3"]
    );
    farm.clear("demo").await;
    let (status, job) = farm.dispatch(&left[0], "demo").await;
    assert_eq!(status, StatusCode::OK, "{job}");
}

#[tokio::test]
async fn two_copies_print_on_two_printers_with_their_own_review() {
    let dir = tempfile::tempdir().unwrap();
    let farm = Farm::new(dir.path());
    let added = farm.add(3).await;
    farm.clear("demo").await;
    farm.clear("second").await;
    let proposals = farm.get("/api/v1/queue/proposals").await;
    assert_eq!(proposals[0]["printer"], "demo");
    assert_eq!(proposals[1]["printer"], "second");
    assert!(proposals[2]["printer"].is_null());

    let (status, first) = farm.dispatch(&added[0], "demo").await;
    assert_eq!(status, StatusCode::OK, "{first}");
    let (status, second) = farm.dispatch(&added[1], "second").await;
    assert_eq!(status, StatusCode::OK, "{second}");
    assert_eq!(first["printer"], "demo");
    assert_eq!(second["printer"], "second");
    assert_ne!(first["id"], second["id"]);
    assert_eq!(farm.queue().await, [added[2].clone()]);
    // The last copy is not started by the others' approvals, on either printer.
    let last = farm
        .get(&format!("/api/v1/jobs/{}", text(&added[2], "job")))
        .await;
    assert_eq!(last["state"], "ready");
    let proposals = farm.get("/api/v1/queue/proposals").await;
    assert!(proposals[0]["printer"].is_null());

    // Each print gets its own history record once it is done.
    farm.clock.0.fetch_add(3000, Ordering::SeqCst);
    let history = farm.get("/api/v1/history").await;
    let done: BTreeSet<_> = history
        .as_array()
        .unwrap()
        .iter()
        .filter(|record| record["outcome"] == "done")
        .map(|record| text(record, "job_id").to_owned())
        .collect();
    let expected = [
        text(&first, "id").to_owned(),
        text(&second, "id").to_owned(),
    ];
    assert_eq!(done, BTreeSet::from(expected));
}

#[tokio::test]
async fn shared_files_stay_until_the_last_copy_is_gone() {
    let dir = tempfile::tempdir().unwrap();
    let farm = Farm::new(dir.path());
    let added = farm.add(3).await;
    let source = text(&added[0], "job").to_owned();
    farm.clear("demo").await;
    assert_eq!(farm.dispatch(&added[0], "demo").await.0, StatusCode::OK);
    // The uploaded job is printed and expires, but two copies still need its files.
    farm.expire().await;
    let (status, _) = farm
        .send(
            Request::get(format!("/api/v1/jobs/{source}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(dir.path().join(&source).join("input.3mf").exists());

    let farm = farm.restart(dir.path());
    farm.clear("demo").await;
    farm.clear("second").await;
    let (status, job) = farm.dispatch(&added[1], "demo").await;
    assert_eq!(status, StatusCode::OK, "{job}");
    let (status, job) = farm.dispatch(&added[2], "second").await;
    assert_eq!(status, StatusCode::OK, "{job}");
    assert!(dir.path().join(&source).join("input.3mf").exists());
    farm.expire().await;
    assert_eq!(folders(dir.path()), BTreeSet::new());
}

#[tokio::test]
async fn unstarted_copies_are_removed_together_and_attempted_ones_stay() {
    let dir = tempfile::tempdir().unwrap();
    let farm = Farm::start(dir.path(), UNCERTAIN, Arc::default(), 0);
    let added = farm.add(3).await;
    let other = farm.add(2).await;
    let single = farm.add(1).await;
    farm.clear("demo").await;
    let (status, _) = farm.dispatch(&added[0], "demo").await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);

    // Any copy names the group, including the one that was attempted.
    let path = format!("/api/v1/queue/{}?copies=unstarted", text(&added[0], "id"));
    let (status, removed) = farm.delete(&path).await;
    assert_eq!(status, StatusCode::OK, "{removed}");
    assert_eq!(removed, json!([added[1], added[2]]));
    let left = farm.queue().await;
    assert_eq!(left.len(), 4);
    assert_eq!(left[0]["id"], added[0]["id"]);
    assert_eq!(left[0]["attempted"], true);
    assert_eq!(left[1..3], other[..]);

    let (status, error) = farm.delete(&path).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(error["error"], "Every copy left in the queue may have been started. Read its tracked job, then remove it by its id alone.");
    let id = text(&single[0], "id");
    for (query, message) in [
        (
            "copies=unstarted",
            "This entry is not one of several copies. Remove it by its id alone.",
        ),
        (
            "copies=all",
            "Use copies=unstarted to remove the copies that were not started.",
        ),
    ] {
        let (status, error) = farm.delete(&format!("/api/v1/queue/{id}?{query}")).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(error["error"], message);
    }
    assert_eq!(farm.queue().await.len(), 4);
}

#[tokio::test]
async fn files_saved_without_the_copy_fields_still_work() {
    let dir = tempfile::tempdir().unwrap();
    let farm = Farm::new(dir.path());
    let job = farm.upload().await;
    let queue = dir.path().join("queue.json");
    let old = json!([{"id":"a".repeat(32),"job":job,"target":"any","profile":null,"kind":null,
                      "reason":null,"prepared":null,"attempted":false}]);
    std::fs::write(&queue, old.to_string()).unwrap();
    let saved = std::fs::read_to_string(dir.path().join("saved.json")).unwrap();
    assert!(!saved.contains("\"files\""));
    let farm = farm.restart(dir.path());
    assert_eq!(json!(farm.queue().await), old);
    farm.clear("demo").await;
    let entry = farm.queue().await.remove(0);
    assert_eq!(farm.dispatch(&entry, "demo").await.0, StatusCode::OK);
    assert!(farm.queue().await.is_empty());
}

#[tokio::test]
async fn details_name_every_part_and_leave_the_plain_reply_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let farm = Farm::new(dir.path());
    let added = farm.add(2).await;
    let single = farm.upload().await;
    let body = json!({"job":single,"target":"any"});
    assert_eq!(
        farm.post("/api/v1/queue", body).await.0,
        StatusCode::CREATED
    );
    let plain = farm.queue().await;
    assert_eq!(plain[..2], added[..]);
    let detailed = farm.get("/api/v1/queue?details=true").await;
    let names: Vec<_> = detailed
        .as_array()
        .unwrap()
        .iter()
        .map(|e| text(e, "name"))
        .collect();
    assert_eq!(
        names,
        ["bracket.3mf, 1 of 2", "bracket.3mf, 2 of 2", "bracket.3mf"]
    );
    for (entry, plain) in detailed.as_array().unwrap().iter().zip(&plain) {
        let job = farm
            .get(&format!("/api/v1/jobs/{}", text(entry, "job")))
            .await;
        assert_eq!(
            entry.get("estimate_seconds"),
            job["estimate"].get("seconds")
        );
        // Everything else is the plain entry.
        let mut entry = entry.as_object().unwrap().clone();
        for field in ["name", "estimate_seconds", "bed_check"] {
            entry.remove(field);
        }
        assert_eq!(Value::Object(entry), *plain);
        for field in ["name", "estimate_seconds", "bed_check", "maybe_started"] {
            assert!(plain.get(field).is_none());
        }
    }
    let (status, _) = farm
        .send(
            Request::get("/api/v1/queue?details=maybe")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn a_named_bed_check_makes_that_dispatch_possible() {
    let dir = tempfile::tempdir().unwrap();
    let farm = Farm::new(dir.path());
    farm.add(2).await;
    let proposals = farm.get("/api/v1/queue/proposals?details=true").await;
    assert_eq!(proposals[0]["name"], "bracket.3mf, 1 of 2");
    assert_eq!(proposals[0]["bed_check"], "demo");
    assert!(proposals[0]["printer"].is_null());
    // Whichever printer is cleared next takes the first copy, so the second names none yet.
    assert!(proposals[1].get("bed_check").is_none());
    let list = farm.get("/api/v1/queue?details=true").await;
    assert_eq!(list[0]["bed_check"], "demo");

    farm.clear("demo").await;
    let list = farm.get("/api/v1/queue?details=true").await;
    assert!(list[0].get("bed_check").is_none());
    assert_eq!(list[1]["bed_check"], "second");
    let proposals = farm.get("/api/v1/queue/proposals?details=true").await;
    assert_eq!(proposals[0]["printer"], "demo");
    assert!(proposals[0].get("bed_check").is_none());
    assert_eq!(proposals[1]["bed_check"], "second");
    assert_eq!(farm.dispatch(&list[0], "demo").await.0, StatusCode::OK);
    farm.clear("second").await;
    assert_eq!(farm.dispatch(&list[1], "second").await.0, StatusCode::OK);
}

#[tokio::test]
async fn an_uncertain_dispatch_is_marked_in_details() {
    let dir = tempfile::tempdir().unwrap();
    let farm = Farm::start(dir.path(), UNCERTAIN, Arc::default(), 0);
    let added = farm.add(1).await;
    farm.clear("demo").await;
    assert_ne!(farm.dispatch(&added[0], "demo").await.0, StatusCode::OK);
    for path in ["/api/v1/queue", "/api/v1/queue/proposals"] {
        let rows = farm.get(&format!("{path}?details=true")).await;
        assert_eq!(rows[0]["maybe_started"], true, "{path}");
        assert!(rows[0].get("bed_check").is_none(), "{path}");
    }
}

#[tokio::test]
async fn a_full_queue_with_missing_jobs_is_listed_quickly() {
    let dir = tempfile::tempdir().unwrap();
    let waiting: Vec<_> = (0..4998)
        .map(|n| {
            json!({"id":format!("{n:032x}"),"job":format!("{:032x}", n + 10_000),"target":"any",
                   "profile":null,"kind":null,"reason":null,"prepared":null,"attempted":false})
        })
        .collect();
    std::fs::write(
        dir.path().join("queue.json"),
        serde_json::to_vec(&waiting).unwrap(),
    )
    .unwrap();
    let farm = Farm::new(dir.path());
    farm.add(2).await;
    let started = std::time::Instant::now();
    let rows = farm.get("/api/v1/queue?details=true").await;
    assert!(started.elapsed() < Duration::from_secs(5));
    let rows = rows.as_array().unwrap();
    assert_eq!(rows.len(), 5000);
    assert_eq!(rows[..4998], waiting[..], "a missing job adds no field");
    assert_eq!(rows[4999]["name"], "bracket.3mf, 2 of 2");
}

/// Asks to start the entry on the other printer, which prepares the part again.
async fn ask_other(farm: &Farm, entry: &Value) -> (StatusCode, Value) {
    farm.clear("second").await;
    let path = format!(
        "/api/v1/queue/{}/confirmations",
        entry["id"].as_str().unwrap()
    );
    farm.post(&path, json!({"printer":"second"})).await
}

#[tokio::test]
async fn a_projects_link_follows_the_job_prepared_for_another_printer() {
    let dir = tempfile::tempdir().unwrap();
    let farm = Farm::new(dir.path());
    let ordinary = farm.add(1).await;
    let (status, asked) = ask_other(&farm, &ordinary[0]).await;
    assert_eq!(status, StatusCode::CREATED, "{asked}");
    assert!(!dir.path().join("projects").exists());

    // The first entry already has the only free printer, so the part gets its own farm.
    let dir = tempfile::tempdir().unwrap();
    let farm = Farm::new(dir.path());
    let part = farm.add(1).await;
    let original = part[0]["job"].as_str().unwrap();
    let links = dir.path().join("projects/links");
    std::fs::create_dir_all(&links).unwrap();
    let link = links.join(format!("{original}.json"));
    std::fs::write(&link, serde_json::to_vec(original).unwrap()).unwrap();
    let (status, asked) = ask_other(&farm, &part[0]).await;
    assert_eq!(status, StatusCode::CREATED, "{asked}");
    let bound: String = serde_json::from_slice(&std::fs::read(&link).unwrap()).unwrap();
    assert_ne!(bound, original);
    assert_eq!(asked["job"], bound.as_str());
}

#[tokio::test]
async fn no_start_is_offered_when_the_projects_link_cannot_be_saved() {
    let dir = tempfile::tempdir().unwrap();
    let farm = Farm::new(dir.path());
    let part = farm.add(1).await;
    let original = part[0]["job"].as_str().unwrap();
    // A folder in the link's place can't be replaced by a file.
    let link = dir
        .path()
        .join(format!("projects/links/{original}.json/taken"));
    std::fs::create_dir_all(link).unwrap();
    let (status, asked) = ask_other(&farm, &part[0]).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{asked}");
    assert_eq!(
        asked["error"],
        "Cannot keep the job files. Check the private data folder."
    );
    assert_eq!(farm.queue().await[0]["attempted"], false);
    let printers = farm.get("/api/v1/printers").await;
    assert!(printers
        .as_array()
        .unwrap()
        .iter()
        .all(|printer| printer["state"] == "idle"));
}
