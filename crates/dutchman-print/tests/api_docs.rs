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
