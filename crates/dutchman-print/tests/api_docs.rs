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

// Unsupported Stop is rejected before telemetry, so this uses no network listener.
#[test]
fn documented_not_sent_examples_match_cli_reply() {
    let root = tempfile::tempdir().unwrap();
    let config = root.path().join("print.toml");
    std::fs::write(
        &config,
        "[backend]\nkind='printers'\n[[printers]]\nid='demo'\nname='Demo'\nmodel='Synthetic'\nkind='snapmaker-j1'\nhost='127.0.0.1'\n",
    ).unwrap();
    // The CLI refuses a config that others can read.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_dutchman-print"))
        .arg("--config")
        .arg(&config)
        .arg("--data-dir")
        .arg(root.path().join("data"))
        .env_remove("DUTCHMAN_PRINT_PASSWORD")
        .stdin(std::process::Stdio::null())
        .args(["stop", "demo", "--yes"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let actual: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    for (source, markdown) in [
        ("docs/print.md", include_str!("../../../docs/print.md")),
        (
            "docs/print-api.md",
            include_str!("../../../docs/print-api.md"),
        ),
    ] {
        let examples: Vec<serde_json::Value> = markdown
            .split("```json\n")
            .skip(1)
            .filter_map(|block| serde_json::from_str(block.split("```").next().unwrap()).ok())
            .filter(|value: &serde_json::Value| value.get("error") == actual.get("error"))
            .collect();
        assert_eq!(
            examples,
            vec![actual.clone()],
            "{source}: update the unsupported Stop example"
        );
    }
}

#[test]
fn control_route_error_schemas_document_not_sent() {
    let docs = include_str!("../../../docs/print-api.md");
    let link = "[How the service knows nothing was sent](#how-the-service-knows-nothing-was-sent)";
    let errors = docs.split("## Errors\n").nth(1).unwrap();
    let schema = errors
        .split("### How the service knows nothing was sent")
        .next()
        .unwrap();
    assert!(schema.contains("required `error` string"));
    assert!(schema.contains(link));

    let definition = errors
        .split("### How the service knows nothing was sent\n")
        .nth(1)
        .unwrap();
    assert!(definition.contains("JSON type boolean"));
    assert!(definition.contains("present only with the value\n`false`"));
    assert!(definition.contains("absence as “may have been sent”"));
    assert_eq!(docs.matches("JSON type boolean").count(), 1);
    let mut checked = BTreeSet::new();
    for route in docs
        .lines()
        .filter_map(|line| line.strip_prefix("| `POST /api/v1/"))
        .filter_map(|line| line.split('`').next())
        .filter(|route| {
            matches!(
                route.rsplit('/').next().unwrap(),
                "confirmations"
                    | "start"
                    | "cancel"
                    | "pause"
                    | "resume"
                    | "stop"
                    | "clear"
                    | "dispatch"
            )
        })
    {
        let prefix = format!("`POST /api/v1/{route}` delivery errors follow ");
        let line = docs
            .lines()
            .find(|line| line.starts_with(&prefix))
            .unwrap_or_else(|| panic!("Document the optional sent field for POST /api/v1/{route}"));
        assert!(line.contains(link), "Missing explanation link for {route}");
        let section = if route.starts_with("printers/") {
            "### Controls"
        } else if route.starts_with("queue/") {
            "## Print farm queue"
        } else {
            "## Confirmation for machine actions"
        };
        let before_line = docs.split(&prefix).next().unwrap();
        let heading = before_line
            .lines()
            .rev()
            .find(|line| line.starts_with('#'))
            .unwrap();
        assert_eq!(
            heading, section,
            "Keep {route} errors in their existing section"
        );
        assert!(definition.contains(&format!("- `POST /api/v1/{route}`")));
        checked.insert(route);
    }
    assert_eq!(
        checked.len(),
        9,
        "Review control route error schema coverage"
    );
}

#[test]
fn install_guide_filenames_match_source_constants() {
    let guide = include_str!("../../../docs/print.md");
    let section = guide
        .split("## Move, back up or remove an install\n")
        .nth(1)
        .unwrap()
        .split("\n## ")
        .next()
        .unwrap();
    for (source, constant) in [
        (include_str!("../src/config.rs"), "CONFIG_FILE"),
        (include_str!("../src/main.rs"), "SERVICE_LOCK_FILE"),
    ] {
        let declaration = format!("const {constant}: &str = \"");
        let filename = source
            .split(&declaration)
            .nth(1)
            .unwrap()
            .split('"')
            .next()
            .unwrap();
        assert!(
            section.contains(&format!("`{filename}`")),
            "Document {constant}: {filename}"
        );
        assert!(
            source.contains(&format!(".join({constant})")),
            "Use the documented constant"
        );
    }
    assert!(section.contains("(#saved-service-state)"));
}
