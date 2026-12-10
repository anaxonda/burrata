//! The daemon must stay free of the desktop shell. Fails if any Tauri, wry,
//! webkit2gtk or gtk crate appears anywhere in its dependency tree (normal,
//! build and dev edges, all targets).
use std::process::Command;

const FORBIDDEN_PREFIXES: &[&str] = &["tauri", "wry", "webkit2gtk", "gtk", "gdk", "tao"];

fn forbidden(name: &str) -> bool {
    FORBIDDEN_PREFIXES.iter().any(|prefix| {
        name == *prefix
            || name.starts_with(&format!("{prefix}-"))
            || name.starts_with(&format!("{prefix}_"))
            || (*prefix == "webkit2gtk" && name.starts_with("webkit2gtk"))
            || (*prefix == "gtk" && name.starts_with("gtk3"))
    })
}

#[test]
fn dependency_tree_has_no_desktop_shell() {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let output = Command::new(cargo)
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args([
            "tree",
            "--locked",
            "--offline",
            "-p",
            "burrata-daemon",
            "-e",
            "all",
            "--prefix",
            "none",
            "--target",
            "all",
            "--format",
            "{p}",
        ])
        .output()
        .expect("run cargo tree");
    assert!(
        output.status.success(),
        "cargo tree failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let tree = String::from_utf8_lossy(&output.stdout);
    let packages: Vec<&str> = tree
        .lines()
        .filter_map(|line| line.split_whitespace().next())
        .collect();
    assert!(
        packages.contains(&"burrata-service"),
        "tree looks empty: {tree}"
    );
    let found: Vec<&&str> = packages.iter().filter(|name| forbidden(name)).collect();
    assert!(
        found.is_empty(),
        "desktop-shell crates in the daemon tree: {found:?}"
    );
}

#[test]
fn forbidden_matcher_catches_the_shell_but_not_lookalikes() {
    for name in [
        "tauri",
        "tauri-runtime",
        "wry",
        "webkit2gtk",
        "webkit2gtk-sys",
        "gtk",
        "gtk-sys",
        "gtk3-macros",
        "gdk",
    ] {
        assert!(forbidden(name), "{name}");
    }
    assert!(!forbidden("tokio") && !forbidden("axum") && !forbidden("burrata-core"));
}
