//! End-to-end tests for the `skills` binary's usability surface.

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

fn temp_dir(tag: &str) -> PathBuf {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "skillbuild-cli-{}-{tag}-{unique}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn run_cli(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_skillbuild"))
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn help_and_version_exit_zero() {
    let out = run_cli(&["help"]);
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("COMMANDS"));
    assert!(text.contains("init"));

    let out = run_cli(&["build", "--help"]);
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("skillbuild build"));

    let out = run_cli(&["--version"]);
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains(env!("CARGO_PKG_VERSION")));
}

#[test]
fn init_scaffolds_a_buildable_skill() {
    let dir = temp_dir("init");
    let target = dir.join("demo-skill");
    let path = target.to_str().unwrap();

    let out = run_cli(&["init", path]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(target.join("SKILL.md").is_file());
    assert!(target.join("skillbuild.yaml").is_file());

    let out = run_cli(&["build", path]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(target
        .join("dist")
        .join("demo-skill")
        .join("SKILL.md")
        .is_file());

    // Never overwrite an existing skill.
    let out = run_cli(&["init", path]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("refusing to overwrite"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn unknown_option_is_a_usage_error() {
    let out = run_cli(&["build", "--bogus"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("E_CLI_USAGE"));
}

#[test]
fn build_out_dir_is_configurable_and_excluded_from_discovery() {
    let dir = temp_dir("out");
    let target = dir.join("demo");
    let path = target.to_str().unwrap();
    assert!(run_cli(&["init", path]).status.success());

    let out = run_cli(&["build", path, "--out", "built"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(target.join("built").join("demo").join("SKILL.md").is_file());

    // --check compares against the same layout.
    let out = run_cli(&["build", path, "--out", "built", "--check"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    // A second build must not discover its own artifacts as source skills.
    let out = run_cli(&["build", path, "--out", "built"]);
    assert!(out.status.success());
    assert!(!target.join("built").join("demo").join("demo").exists());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn lint_strict_fails_on_warnings() {
    let dir = temp_dir("strict");
    let skill = dir.join("demo");
    fs::create_dir_all(&skill).unwrap();
    fs::write(
        skill.join("SKILL.md"),
        "---\nname: demo\ndescription: t\n---\nfallback\n",
    )
    .unwrap();
    fs::write(
        skill.join("skillbuild.yaml"),
        "name: demo\ndescription: t\nversion: \"1.0.0\"\nformat: \"1.0\"\n",
    )
    .unwrap();
    fs::write(
        skill.join("SKILL.tmpl.md"),
        "{% if ctx.model == \"fast\" %}fast{% endif %}\n",
    )
    .unwrap();

    let out = run_cli(&["lint", dir.to_str().unwrap()]);
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("W_CTX_UNKNOWN_FALLTHROUGH"));

    let out = run_cli(&["lint", dir.to_str().unwrap(), "--strict"]);
    assert!(!out.status.success());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn ci_fails_when_an_artifact_is_missing() {
    let dir = temp_dir("ci");
    let target = dir.join("demo");
    let path = target.to_str().unwrap();
    assert!(run_cli(&["init", path]).status.success());
    assert!(run_cli(&["lock", path]).status.success());

    // No artifact yet: ci must fail instead of silently checking nothing.
    let out = run_cli(&["ci", path]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("E_BUILD_DRIFT"));

    assert!(run_cli(&["build", path]).status.success());
    let out = run_cli(&["ci", path]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn locked_is_an_alias_for_frozen() {
    let dir = temp_dir("locked");
    let target = dir.join("demo");
    let path = target.to_str().unwrap();
    assert!(run_cli(&["init", path]).status.success());

    // Without a lockfile, --locked is a hard error like --frozen.
    let out = run_cli(&["build", path, "--locked"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("E_LOCKFILE_INVALID"));

    assert!(run_cli(&["lock", path]).status.success());
    let out = run_cli(&["build", path, "--locked"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let _ = fs::remove_dir_all(&dir);
}
