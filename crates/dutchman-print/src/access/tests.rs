#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
use super::*;
use axum::{
    body::{to_bytes, Body},
    http::{header, Request, StatusCode},
};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use std::sync::Arc;
use tower::ServiceExt as _;
const BASE: &str = "[backend]\nkind='simulated'\n[[printers]]\nid='a'\nname='Visible printer'\nmodel='Synthetic'\n[[printers]]\nid='b'\nname='Hidden printer name'\nmodel='Hidden model'\n";
fn private(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
}
fn setup(
    root: &Path,
    role: Role,
    limited: bool,
    view_may_stop: bool,
) -> (axum::Router, crate::config::Config, Access) {
    private(&root.join("password"), "synthetic-password\n");
    let scope = if limited { "printers=['a']\n" } else { "" };
    let text = format!("{BASE}\n[server]\nview_may_stop={view_may_stop}\n[[access]]\nname='helper'\nrole='{}'\npassword_file='password'\n{scope}", role.label());
    let config = crate::config::Config::from_text(&text, None).unwrap();
    let access = Access::load(&config, &root.join("config.toml")).unwrap();
    let backend = Arc::new(
        crate::simulated::Simulated::new(config.clone(), Arc::new(crate::simulated::WallClock))
            .unwrap(),
    );
    let mut settings = crate::ServerConfig {
        access: access.clone(),
        ..Default::default()
    };
    settings.storage.data_dir = root.into();
    settings.storage.min_free = 0;
    (crate::router(backend, settings), config, access)
}
async fn request(
    router: axum::Router,
    method: &str,
    path: &str,
    body: &str,
) -> (StatusCode, String) {
    let response = router
        .oneshot(
            Request::builder()
                .method(method)
                .uri(path)
                .header(
                    header::AUTHORIZATION,
                    format!("Basic {}", STANDARD.encode("helper:synthetic-password")),
                )
                .header(header::CONTENT_TYPE, "application/json")
                .extension(axum::extract::ConnectInfo(std::net::SocketAddr::from((
                    [127, 0, 0, 1],
                    1234,
                ))))
                .body(Body::from(body.to_owned()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 2 << 20).await.unwrap();
    (status, String::from_utf8(bytes.to_vec()).unwrap())
}
#[test]
fn route_table_matches_every_server_method() {
    use std::collections::BTreeSet;
    let source = include_str!("../server.rs")
        .split("async fn guard(")
        .next()
        .unwrap();
    let mut actual = BTreeSet::new();
    for declaration in source.split(".route(").skip(1) {
        let mut quote = declaration.split('"');
        quote.next();
        let path = quote.next().unwrap();
        let handlers = quote.next().unwrap();
        for token in handlers.split(|c: char| !c.is_ascii_alphanumeric() && c != '_') {
            if matches!(
                token,
                "get" | "post" | "delete" | "put" | "patch" | "head" | "options" | "trace"
            ) {
                actual.insert((token.to_ascii_uppercase(), path.to_owned()));
            }
        }
    }
    let table: BTreeSet<_> = ROUTES
        .iter()
        .map(|(method, path, _)| (method.to_string(), path.to_string()))
        .collect();
    assert_eq!(actual, table);
    assert_eq!(table.len(), ROUTES.len());
}
#[tokio::test]
async fn every_route_with_every_role_is_checked_before_actions() {
    for role in [Role::View, Role::Queue, Role::Operate] {
        let root = tempfile::tempdir().unwrap();
        let (router, _, _) = setup(root.path(), role, false, false);
        for (method, pattern, rule) in ROUTES {
            let path = pattern
                .replace("{id}", "nonexistent")
                .replace("{job}", "nonexistent")
                .replace("{part}", "1");
            let (status, body) = request(router.clone(), method, &path, "{}").await;
            if *rule == Requirement::Slicer {
                assert_eq!(status, StatusCode::NOT_FOUND);
                continue;
            }
            if *rule == Requirement::Confirmation {
                continue;
            } // Action-specific matrix below.
            if !allows(role, *rule, false) {
                assert_eq!(
                    status,
                    StatusCode::FORBIDDEN,
                    "{role:?} {method} {path}: {body}"
                );
                assert!(body.contains(REFUSAL));
                if path.starts_with("/api/v1/jobs/") || path.starts_with("/api/v1/queue/") {
                    assert!(!body.contains("\"sent\":false"));
                } else {
                    assert!(body.contains("\"sent\":false"));
                }
            } else {
                assert_ne!(status, StatusCode::UNAUTHORIZED, "{path}");
                assert!(!body.contains(REFUSAL), "{role:?} {path}: {body}");
            }
        }
    }
}
#[tokio::test]
async fn confirmations_check_action_and_stop_override_without_issuing_start() {
    for role in [Role::View, Role::Queue, Role::Operate] {
        for view_may_stop in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let (router, _, _) = setup(root.path(), role, false, view_may_stop);
            for action in ["start", "stop", "cancel", "clear", "pause", "resume"] {
                let json = format!("{{\"action\":\"{action}\",\"printer\":\"a\"}}");
                let (_, body) =
                    request(router.clone(), "POST", "/api/v1/confirmations", &json).await;
                let allowed = allows(
                    role,
                    if matches!(action, "stop" | "cancel") {
                        Requirement::Stop
                    } else {
                        Requirement::Operate
                    },
                    view_may_stop,
                );
                assert_eq!(
                    body.contains(REFUSAL),
                    !allowed,
                    "{role:?} {action}: {body}"
                );
            }
        }
    }
}
#[tokio::test]
async fn printer_limits_hide_lists_reads_and_encoded_ids() {
    let root = tempfile::tempdir().unwrap();
    let (router, _, _) = setup(root.path(), Role::Operate, true, false);
    let (status, body) = request(router.clone(), "GET", "/api/v1/printers", "").await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("Visible printer"));
    assert!(!body.contains("Hidden"));
    assert!(!body.contains("\"b\""));
    for path in [
        "/api/v1/printers/b/check",
        "/api/v1/printers/%62/check",
        "/api/v1/jobs?printer=b",
        "/api/v1/history?printer=b",
        "/api/v1/history/summary?printer=b",
    ] {
        let (status, body) = request(router.clone(), "GET", path, "").await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}: {body}");
        assert!(!body.contains("Hidden"));
    }
    let (status, _) = request(
        router,
        "POST",
        "/api/v1/queue",
        "{\"job\":\"hidden\",\"target\":\"any\"}",
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}
#[tokio::test]
async fn a_route_without_a_rule_is_refused_to_a_login_limited_to_some_printers() {
    let root = tempfile::tempdir().unwrap();
    for limited in [true, false] {
        let (router, _, _) = setup(root.path(), Role::Operate, limited, false);
        let (_, body) = request(router, "GET", "/api/v1/not-in-the-table", "").await;
        assert!(body.contains(REFUSAL), "{body}");
    }
}
#[test]
fn password_hashes_are_salted_checked_and_bounded() {
    let first = password::hash("synthetic-password").unwrap();
    let second = password::hash("synthetic-password").unwrap();
    assert_ne!(first, second);
    assert!(password::verify(&first, "synthetic-password"));
    assert!(!password::verify(&first, "wrong"));
    for hash in [
        "broken".to_owned(),
        first.replace("600000", "999999999"),
        "x".repeat(161),
    ] {
        assert!(!password::verify(&hash, "synthetic-password"));
    }
    assert!(!password::verify(&first, &"x".repeat(1025)));
}
#[test]
fn old_config_and_damaged_access_have_safe_diagnostics() {
    assert!(crate::config::Config::from_text(BASE, None)
        .unwrap()
        .access
        .is_empty());
    for (fields, field) in [
        ("role='secret-value'\npassword_hash='private-value'", "role"),
        (
            "role='view'\npassword_hash='private-value'",
            "password_hash",
        ),
        ("role='view'", "password_file/password_hash"),
        (
            "role='view'\npassword_file='file'\nprinters=['missing']",
            "printers",
        ),
    ] {
        let text = format!("{BASE}[[access]]\nname='helper'\n{fields}\n");
        let error = crate::config::Config::from_text(&text, None).err().unwrap();
        assert!(error.contains("line"));
        assert!(error.contains(field), "{error}");
        assert!(!error.contains("secret-value"));
        assert!(!error.contains("private-value"));
    }
}
#[test]
fn failures_expire_and_success_clears_only_its_address() {
    let access = Access::default();
    let ip = "127.0.0.1".parse().unwrap();
    let other = "127.0.0.2".parse().unwrap();
    let now = Instant::now();
    for _ in 0..9 {
        assert!(!access.failed(Some(ip), now));
    }
    assert!(access.failed(Some(ip), now));
    assert!(!access.failed(Some(other), now));
    access.signed_in(Some(other));
    assert!(access.failed(Some(ip), now));
    access.signed_in(Some(ip));
    assert!(!access.failed(Some(ip), now));
    for _ in 0..10 {
        access.failed(Some(ip), now);
    }
    assert!(!access.failed(Some(ip), now + Duration::from_secs(60)));
}
#[test]
fn damaged_optional_attribution_is_ignored() {
    for who in [
        serde_json::json!(false),
        serde_json::json!([{"name":"bad\nname","action":"start"}]),
        serde_json::json!([{"name":"person","action":"unknown"}]),
    ] {
        let record: crate::history::Record = serde_json::from_value(serde_json::json!({"printer":"a","printer_kind":"simulated","outcome":"done","ended_at":"2026-12-25T00:00:00Z","who":who})).unwrap();
        assert!(record.who.is_none());
    }
}
#[tokio::test]
async fn attribution_follows_start_cancel_clear_and_stop_into_history() {
    use crate::backend::{Backend as _, Options};
    for ending in ["cancel", "stop"] {
        let root = tempfile::tempdir().unwrap();
        let config = crate::config::Config::from_text(BASE, None).unwrap();
        let backend = Arc::new(
            crate::simulated::Simulated::new(config, Arc::new(crate::simulated::WallClock))
                .unwrap(),
        );
        let safety = crate::safety::Safety::new(backend).with_history(root.path().into());
        let path = root.path().join("synthetic.3mf");
        std::fs::write(&path, b"synthetic model").unwrap();
        safety
            .prepare("job", &path, "a", Options::default())
            .await
            .unwrap();
        audit::scope(
            Some(audit::Actor {
                name: "operator".into(),
                action: "clear".into(),
            }),
            safety.clear("a"),
        )
        .await
        .unwrap();
        audit::scope(
            Some(audit::Actor {
                name: "operator".into(),
                action: "start".into(),
            }),
            safety.start("job"),
        )
        .await
        .unwrap();
        safety.flush_history().await;
        let actor = Some(audit::Actor {
            name: "helper".into(),
            action: ending.into(),
        });
        if ending == "cancel" {
            audit::scope(actor, safety.cancel("job")).await.unwrap();
        } else {
            let printer = safety.printer("a").await.unwrap();
            audit::scope(
                actor,
                safety.stop(
                    "a",
                    printer.job_id.as_deref().unwrap(),
                    printer.job_name.as_deref().unwrap_or_default(),
                    printer.job_path.as_deref(),
                ),
            )
            .await
            .unwrap();
        }
        safety.flush_history().await;
        let records = crate::history::query(
            root.path(),
            &crate::history::Filter {
                who: Some("helper".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(records.len(), 1);
        let actors = records[0].who.as_ref().unwrap();
        assert!(actors
            .iter()
            .any(|actor| actor.name == "operator" && actor.action == "start"));
        assert!(actors
            .iter()
            .any(|actor| actor.name == "helper" && actor.action == ending));
        let clears = crate::history::query(
            root.path(),
            &crate::history::Filter {
                outcome: Some("bed_clear".into()),
                who: Some("operator".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(clears.len(), 1);
    }
}
#[tokio::test]
async fn legacy_password_still_operates_without_access_entries() {
    let root = tempfile::tempdir().unwrap();
    let backend = Arc::new(
        crate::simulated::Simulated::new(
            crate::config::Config::from_text(BASE, None).unwrap(),
            Arc::new(crate::simulated::WallClock),
        )
        .unwrap(),
    );
    let mut settings = crate::ServerConfig {
        login: Some(("helper".into(), "synthetic-password".into())),
        ..Default::default()
    };
    settings.storage.data_dir = root.path().into();
    let router = crate::router(backend, settings);
    let (status, body) = request(router, "POST", "/api/v1/jobs/nonexistent/start", "{}").await;
    assert_ne!(status, StatusCode::UNAUTHORIZED);
    assert!(!body.contains(REFUSAL));
}

#[test]
fn rolling_minute_does_not_reset_at_the_first_attempt() {
    let access = Access::default();
    let ip = "127.0.0.1".parse().unwrap();
    let now = Instant::now();
    for _ in 0..9 {
        access.failed(Some(ip), now);
    }
    for _ in 0..9 {
        access.failed(Some(ip), now + Duration::from_secs(59));
    }
    assert!(access.failed(Some(ip), now + Duration::from_secs(60)));
}
#[test]
fn cli_add_test_list_remove_use_only_a_file_and_keep_config_private() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("config.toml");
    private(&path, BASE);
    let password_file = root.path().join("secret");
    private(&password_file, "synthetic-password\n");
    cli::run(
        cli::Flags {
            command: cli::Command::Add {
                name: "helper".into(),
                role: Role::Queue,
                password_file: Some(password_file.clone()),
                printers: vec!["a".into()],
            },
        },
        path.clone(),
    )
    .unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(!text.contains("synthetic-password"));
    assert!(text.contains("pbkdf2-sha256$600000$"));
    cli::run(
        cli::Flags {
            command: cli::Command::List,
        },
        path.clone(),
    )
    .unwrap();
    cli::run(
        cli::Flags {
            command: cli::Command::Test {
                name: "helper".into(),
                password_file: Some(password_file),
            },
        },
        path.clone(),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    cli::run(
        cli::Flags {
            command: cli::Command::Remove {
                name: "helper".into(),
            },
        },
        path.clone(),
    )
    .unwrap();
    assert!(crate::config::Config::load(&path)
        .unwrap()
        .access
        .is_empty());
}
#[test]
fn cli_has_no_password_argument() {
    use clap::Parser as _;
    #[derive(clap::Parser)]
    struct Args {
        #[command(flatten)]
        flags: cli::Flags,
    }
    assert!(Args::try_parse_from([
        "access",
        "add",
        "helper",
        "--role",
        "view",
        "--password",
        "secret"
    ])
    .is_err());
}
#[tokio::test]
async fn scoped_history_filters_totals_before_counting_and_names_do_not_leak() {
    let root = tempfile::tempdir().unwrap();
    let (router, _, _) = setup(root.path(), Role::View, true, false);
    let records = [
        serde_json::json!({"printer":"a","printer_kind":"simulated","job_name":"visible part","outcome":"done","ended_at":"2026-12-25T00:00:00Z"}),
        serde_json::json!({"printer":"b","printer_kind":"simulated","job_name":"hidden part","outcome":"done","ended_at":"2026-12-25T00:00:00Z"}),
    ];
    std::fs::write(
        root.path().join("history.jsonl"),
        records.iter().map(|r| format!("{r}\n")).collect::<String>(),
    )
    .unwrap();
    for uri in [
        "/api/v1/history?limit=1",
        "/api/v1/history?format=csv",
        "/api/v1/history/summary",
    ] {
        let (status, body) = request(router.clone(), "GET", uri, "").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(!body.contains("hidden part"));
        assert!(!body.contains("\"b\""));
        if uri.ends_with("summary") {
            let value: serde_json::Value = serde_json::from_str(&body).unwrap();
            assert_eq!(value["total"]["jobs"], 1);
        } else {
            assert!(body.contains("visible part"));
        }
    }
}
#[tokio::test]
async fn scoped_uploads_and_job_reads_hide_another_printer() {
    use crate::backend::{Backend as _, Options};
    let root = tempfile::tempdir().unwrap();
    let (_, config, access) = setup(root.path(), Role::Queue, true, false);
    let backend = Arc::new(
        crate::simulated::Simulated::new(config, Arc::new(crate::simulated::WallClock)).unwrap(),
    );
    let input = root.path().join("model.3mf");
    std::fs::write(&input, b"synthetic").unwrap();
    backend
        .prepare(
            "hidden-job",
            &input,
            "b",
            Options {
                name: Some("hidden part".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let mut settings = crate::ServerConfig {
        access,
        ..Default::default()
    };
    settings.storage.data_dir = root.path().into();
    settings.storage.min_free = 0;
    let router = crate::router(backend, settings);
    for uri in [
        "/api/v1/jobs/hidden-job",
        "/api/v1/jobs/hidden-job/preview.png",
    ] {
        let (status, body) = request(router.clone(), "GET", uri, "").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(!body.contains("hidden part"));
    }
    let body="--synthetic\r\nContent-Disposition: form-data; name=\"printer\"\r\n\r\nb\r\n--synthetic\r\nContent-Disposition: form-data; name=\"file\"; filename=\"part.3mf\"\r\n\r\nsynthetic\r\n--synthetic--\r\n";
    let response = router
        .oneshot(
            Request::post("/api/v1/jobs")
                .header(
                    header::AUTHORIZATION,
                    format!("Basic {}", STANDARD.encode("helper:synthetic-password")),
                )
                .header(
                    header::CONTENT_TYPE,
                    "multipart/form-data; boundary=synthetic",
                )
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn correct_stop_password_bypasses_an_addresses_failure_delay() {
    let root = tempfile::tempdir().unwrap();
    let (router, _, access) = setup(root.path(), Role::Queue, false, false);
    request(router.clone(), "GET", "/api/v1/printers", "").await;
    let address = Some("127.0.0.1".parse().unwrap());
    for _ in 0..10 {
        access.failed(address, Instant::now());
    }
    assert!(access.cached("helper", "synthetic-password").is_some());
    let (status, body) = tokio::time::timeout(
        Duration::from_millis(500),
        request(router, "POST", "/api/v1/printers/a/stop", "{}"),
    )
    .await
    .unwrap();
    assert_ne!(status, StatusCode::UNAUTHORIZED);
    assert!(!body.contains(REFUSAL));
    assert!(!access.failed(address, Instant::now()));
}
