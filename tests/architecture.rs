//! Tests that pin the invariants written in `ARCHITECTURE.md`: they read the source files, so no feature is needed.

use std::fs;
use std::path::PathBuf;

/// The code lines of `src/<name>` (doc and line comments dropped).
fn code_lines(name: &str) -> Vec<String> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("src")
        .join(name);
    fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()))
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .map(str::to_owned)
        .collect()
}

/// Every `.rs` file under `src/`, as a path relative to it with `/` between the parts.
fn source_files() -> Vec<String> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut names = Vec::new();
    let mut folders = vec![String::new()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(root.join(&folder)).expect("source folder") {
            let entry = entry.expect("entry");
            let name = format!("{folder}{}", entry.file_name().to_string_lossy());
            if entry.file_type().expect("file type").is_dir() {
                folders.push(format!("{name}/"));
            } else if std::path::Path::new(&name)
                .extension()
                .is_some_and(|e| e == "rs")
            {
                names.push(name);
            }
        }
    }
    names.sort();
    names
}

#[test]
fn the_source_scan_reaches_nested_modules() {
    let names = source_files();
    for nested in ["idempotency/postgres.rs", "proxy_identity/cloudflare.rs"] {
        assert!(names.iter().any(|name| name == nested), "{names:?}");
    }
}

#[test]
fn the_environment_is_read_only_in_telemetry_init() {
    for name in source_files() {
        let reads = code_lines(&name)
            .iter()
            .filter(|l| l.contains("env::var") || l.contains("env::args"))
            .count();
        // One private helper in `telemetry`, used by `init` and `init_with_otlp`.
        let expected = usize::from(name == "telemetry.rs");
        assert_eq!(
            reads, expected,
            "src/{name} reads the environment {reads} times"
        );
    }
}

#[test]
fn always_on_modules_use_no_optional_dependency() {
    for name in ["clock.rs", "config.rs", "fs.rs", "window.rs"] {
        for line in code_lines(name) {
            for dep in ["axum", "tokio", "tracing", "reqwest", "serde"] {
                assert!(!line.contains(dep), "src/{name} uses `{dep}`: {line}");
            }
        }
    }
}

#[test]
fn features_gate_the_optional_modules() {
    let lib = code_lines("lib.rs").join("\n");
    for (feature, module) in [
        ("axum", "error"),
        ("baseline-test", "baseline"),
        ("catch-panic", "catch_panic"),
        ("axum", "guard"),
        ("axum", "health"),
        ("client", "http"),
        ("data-version", "data_version"),
        ("delivery", "delivery"),
        ("demo-data", "demo_data"),
        ("entity", "entity"),
        ("idempotency", "idempotency"),
        ("ids", "ids"),
        ("overload", "overload"),
        ("proxy-identity", "proxy_identity"),
        ("shutdown", "shutdown"),
        ("telemetry", "telemetry"),
    ] {
        let declaration = format!("#[cfg(feature = \"{feature}\")]\npub mod {module};");
        assert!(
            lib.contains(&declaration),
            "`{module}` must be gated by `{feature}`"
        );
    }
    let manifest = fs::read_to_string(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml"))
        .expect("Cargo.toml");
    assert!(
        manifest.contains("default = []"),
        "no feature is on by default"
    );
}

#[test]
fn guard_defaults_are_strict() {
    let guard = code_lines("guard.rs").join("\n");
    for needle in [
        "csp: HeaderValue::from_static(DEFAULT_CSP)",
        "referrer_policy: HeaderValue::from_static(\"no-referrer\")",
        "hsts: None",
        "HeaderValue::from_static(\"nosniff\")",
        "HeaderValue::from_static(\"DENY\")",
        "frame-ancestors 'none'",
    ] {
        assert!(guard.contains(needle), "src/guard.rs lost `{needle}`");
    }
}
