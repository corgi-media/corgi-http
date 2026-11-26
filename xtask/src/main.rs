//! Development task runner for this workspace. Run `cargo xtask <task>`.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

const USAGE: &str = "usage: cargo xtask <fmt|lint|test|doc|deny|agents-lint|ci>";

const FORBIDDEN_DEFAULT_DEPS: &[&str] = &[
    "tokio",
    "reqwest",
    "hyper",
    "hyper-util",
    "serde",
    "serde_json",
    "syn",
    "tower-service",
];

const FORBIDDEN_SDK_DEPS: &[&str] = &["tokio", "reqwest", "hyper", "hyper-util"];

fn main() -> ExitCode {
    let root = workspace_root();
    let result = match env::args().nth(1).as_deref() {
        Some("fmt") => fmt(&root, false),
        Some("lint") => lint(&root),
        Some("test") => test(&root),
        Some("doc") => doc(&root),
        Some("deny") => deny(&root, true),
        Some("agents-lint") => agents_lint(&root),
        Some("ci") => ci(&root),
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("xtask: {message}");
            ExitCode::FAILURE
        }
    }
}

fn ci(root: &Path) -> Result<(), String> {
    fmt(root, true)?;
    lint(root)?;
    no_default_features_facade(root)?;
    test(root)?;
    doc(root)?;
    feature_powerset(root)?;
    crate_boundaries(root)?;
    deny(root, is_ci())?;
    msrv(root)?;
    agents_lint(root)
}

fn fmt(root: &Path, check: bool) -> Result<(), String> {
    let mut args = vec!["fmt", "--all"];
    if check {
        args.extend(["--", "--check"]);
    }
    run(cargo(root).args(args))
}

fn lint(root: &Path) -> Result<(), String> {
    run(cargo(root).args([
        "clippy",
        "--workspace",
        "--all-targets",
        "--all-features",
        "--",
        "-D",
        "warnings",
    ]))
}

fn no_default_features_facade(root: &Path) -> Result<(), String> {
    run(cargo(root).args(["check", "-p", "corgi-http", "--no-default-features"]))
}

fn test(root: &Path) -> Result<(), String> {
    run(cargo(root).args(["test", "--workspace", "--all-features"]))
}

fn doc(root: &Path) -> Result<(), String> {
    run(cargo(root)
        .args([
            "doc",
            "-p",
            "corgi-http",
            "--no-deps",
            "--no-default-features",
        ])
        .env("RUSTDOCFLAGS", "-D warnings"))?;
    run(cargo(root)
        .args(["doc", "--workspace", "--no-deps", "--all-features"])
        .env("RUSTDOCFLAGS", "-D warnings"))
}

fn feature_powerset(root: &Path) -> Result<(), String> {
    if !succeeds(cargo(root).args(["hack", "--version"])) {
        return Err(
            "cargo-hack is missing; install it with `cargo install cargo-hack --locked`".into(),
        );
    }
    run(cargo(root).args([
        "hack",
        "check",
        "--workspace",
        "--feature-powerset",
        "--depth",
        "2",
    ]))
}

fn crate_boundaries(root: &Path) -> Result<(), String> {
    let base_tree = capture(cargo(root).args([
        "tree",
        "-p",
        "corgi-http",
        "--no-default-features",
        "--edges",
        "normal",
        "--prefix",
        "none",
    ]))?;
    for forbidden in FORBIDDEN_DEFAULT_DEPS {
        if tree_contains_crate(&base_tree, forbidden) {
            return Err(format!(
                "`corgi-http` default normal dependency graph must not contain `{forbidden}`"
            ));
        }
    }

    let sdk_tree = capture(cargo(root).args([
        "tree",
        "-p",
        "corgi-http",
        "--no-default-features",
        "--features",
        "macros,tower",
        "--edges",
        "normal",
        "--prefix",
        "none",
    ]))?;
    for forbidden in FORBIDDEN_SDK_DEPS {
        if tree_contains_crate(&sdk_tree, forbidden) {
            return Err(format!(
                "`corgi-http` SDK dependency graph (`macros,tower`) must not contain `{forbidden}`"
            ));
        }
    }
    Ok(())
}

fn tree_contains_crate(tree_output: &str, crate_name: &str) -> bool {
    tree_output
        .lines()
        .any(|line| line.split_whitespace().next() == Some(crate_name))
}

fn deny(root: &Path, strict: bool) -> Result<(), String> {
    if !succeeds(cargo(root).args(["deny", "--version"])) {
        if strict {
            return Err(
                "cargo-deny is missing; install it with `cargo install cargo-deny --locked`".into(),
            );
        }
        eprintln!("xtask: [skipped] cargo-deny is not installed");
        return Ok(());
    }
    run(cargo(root).args(["deny", "check", "licenses", "bans"]))
}

fn msrv(root: &Path) -> Result<(), String> {
    let version = rust_version(root)?;
    let mut probe = Command::new("rustup");
    probe.args(["run", &version, "cargo", "--version"]);
    if !succeeds(&mut probe) {
        return Err(format!(
            "Rust {version} is missing; install it with `rustup toolchain install {version} --profile minimal`"
        ));
    }
    let mut check = Command::new("rustup");
    check
        .args([
            "run",
            &version,
            "cargo",
            "check",
            "--workspace",
            "--all-features",
            "--locked",
        ])
        .current_dir(root);
    run(&mut check)
}

fn agents_lint(root: &Path) -> Result<(), String> {
    if let Some(explicit) = env::var_os("CORGI_ORG_DIR") {
        let script = PathBuf::from(&explicit).join("scripts/agents-lint.sh");
        if !script.is_file() {
            return Err(format!(
                "CORGI_ORG_DIR is set, but {} does not exist",
                script.display()
            ));
        }
        return run(Command::new("bash").arg(script).arg(root));
    }

    let sibling_script = root.join("../.github/scripts/agents-lint.sh");
    if sibling_script.is_file() {
        return run(Command::new("bash").arg(sibling_script).arg(root));
    }

    if is_ci() {
        return Err(format!(
            "{} not found in CI; set CORGI_ORG_DIR or check out corgi-media/.github",
            sibling_script.display()
        ));
    }

    eprintln!("xtask: [skipped] agents-lint (../.github not present in standalone checkout)");
    Ok(())
}

fn is_ci() -> bool {
    env::var_os("CI").is_some_and(|val| !val.is_empty() && val != "0" && val != "false")
}

fn rust_version(root: &Path) -> Result<String, String> {
    let manifest = root.join("Cargo.toml");
    let text = fs::read_to_string(&manifest)
        .map_err(|error| format!("cannot read {}: {error}", manifest.display()))?;
    text.lines()
        .filter_map(|line| line.strip_prefix("rust-version"))
        .filter_map(|rest| rest.trim_start().strip_prefix('='))
        .map(|value| value.trim().trim_matches('"').to_owned())
        .next()
        .ok_or_else(|| format!("rust-version is missing from {}", manifest.display()))
}

fn workspace_root() -> PathBuf {
    let xtask_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    xtask_dir.parent().unwrap_or(xtask_dir).to_path_buf()
}

fn cargo(root: &Path) -> Command {
    let mut command = Command::new(env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    command.current_dir(root);
    command
}

fn run(command: &mut Command) -> Result<(), String> {
    let status = command
        .status()
        .map_err(|error| format!("cannot start {command:?}: {error}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{command:?} failed with {status}"))
    }
}

fn capture(command: &mut Command) -> Result<String, String> {
    let output = command
        .stderr(Stdio::inherit())
        .output()
        .map_err(|error| format!("cannot start {command:?}: {error}"))?;
    if !output.status.success() {
        return Err(format!("{command:?} failed with {}", output.status));
    }
    String::from_utf8(output.stdout)
        .map_err(|error| format!("invalid UTF-8 output from {command:?}: {error}"))
}

fn succeeds(command: &mut Command) -> bool {
    command
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}
