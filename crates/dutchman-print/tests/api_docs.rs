//! Compare the actual route declarations, including chained methods, with the spec.
#![allow(clippy::unwrap_used)]
use std::collections::BTreeSet;

fn declared_routes(source: &str) -> BTreeSet<String> {
    // Fail closed when the router gains composition this scanner cannot understand.
    assert!(
        !source.contains(".nest("),
        "Teach the docs check about nested routers"
    );
    assert!(
        !source.contains(".merge("),
        "Teach the docs check about merged routers"
    );
    let mut routes = BTreeSet::new();
    for declaration in source.split(".route(").skip(1) {
        let mut quoted = declaration.split('"');
        let prefix = quoted.next().unwrap();
        assert!(
            prefix.trim().is_empty(),
            "Route paths must be literal strings"
        );
        let path = quoted.next().unwrap();
        let handlers = quoted.next().unwrap();
        let mut count = 0;
        for token in handlers.split(|c: char| !c.is_ascii_alphanumeric() && c != '_') {
            if matches!(
                token,
                "get" | "post" | "put" | "patch" | "delete" | "head" | "options" | "trace"
            ) {
                routes.insert(format!("{} {path}", token.to_ascii_uppercase()));
                count += 1;
            }
        }
        assert!(count > 0, "No methods found for {path}");
    }
    assert!(!routes.is_empty(), "No router declarations found");
    routes
}

#[test]
fn specification_covers_router_methods_and_paths() {
    let source = include_str!("../src/server.rs");
    let router = source.split("async fn guard(").next().unwrap();
    let actual = declared_routes(router);
    let documented: BTreeSet<_> = include_str!("../../../docs/print-api.md")
        .lines()
        .filter_map(|line| line.strip_prefix("| `"))
        .filter_map(|line| line.split('`').next())
        .filter(|entry| entry.contains(" /"))
        .map(str::to_owned)
        .collect();
    assert_eq!(actual, documented, "Update docs/print-api.md route tables");
}

#[test]
fn scanner_includes_chained_methods_and_detects_removed_routes() {
    let routes = declared_routes(
        r#"Router::new().route("/a", get(a).post(b)).route("/b", axum::routing::delete(c))"#,
    );
    assert_eq!(
        routes,
        BTreeSet::from(["GET /a".into(), "POST /a".into(), "DELETE /b".into()])
    );
}

// Keep the guide's operational advice aligned with the more detailed API contract.
#[test]
fn guide_distinguishes_broken_uploads_from_storage_failures() {
    let guide = include_str!("../../../docs/print.md");
    let api = include_str!("../../../docs/print-api.md");
    assert!(guide.contains("unreadable multipart body returns HTTP 400"));
    assert!(guide.contains("failure returns HTTP 500"));
    assert!(api.contains("interrupted upload or unreadable multipart body"));
    assert!(api.contains("Local file-open, check-folder creation, and staging-copy failures"));
}

#[test]
fn guide_makes_post_stop_save_error_conditional() {
    let guide = include_str!("../../../docs/print.md");
    assert!(guide.contains("seconds for the save after the printer answered"));
    assert!(guide.contains("If that save fails or times out, the reply"));
    assert!(!guide.contains("then the reply says the action was sent"));
}

#[test]
fn history_documents_stopped_expiry_exception_and_refusal() {
    let api = include_str!("../../../docs/print-api.md");
    assert!(api.contains("marked `stopped` keeps that outcome"));
    assert!(api.contains("even if its snapshot expired"));
    assert!(api.contains("A refused Stop does not mark a job `stopped`"));
    assert!(!api.contains("startup read (including a missing expired snapshot)."));
}

#[test]
fn guide_documents_bodyless_queue_cli_requests() {
    let guide = include_str!("../../../docs/print.md");
    assert!(guide.contains("`list` and `proposals` send GET requests; `remove` sends DELETE"));
    assert!(guide.contains("These CLI requests\nsend no body."));
}
