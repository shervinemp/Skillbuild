//! End-to-end git import resolution against a local file:// remote.

use std::fs;
use std::path::Path;
use std::process::Command;

use serde_json::json;
use skillbuild::compiler::{compile_skill, lock_workspace, CompileOptions};
use skillbuild::lockfile;

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("skillbuild-git-{}-{tag}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write(path: &Path, content: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?} failed");
}

fn have_git() -> bool {
    Command::new("git")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

#[test]
fn git_import_resolves_pins_and_inlines() {
    if !have_git() {
        eprintln!("git not available; skipping");
        return;
    }
    let base = temp_dir("import");
    let ws = base.join("workspace");
    let remotes = base.join("remotes");
    let repo = remotes.join("github.com").join("acme").join("skills");
    fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.email", "t@example.com"]);
    git(&repo, &["config", "user.name", "t"]);

    let greet = repo.join("tools").join("greet").join("SKILL.md");
    write(
        &greet,
        "---\nname: greet\ndescription: greeting v1\n---\nHello v1\n",
    );
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "v1"]);
    git(&repo, &["tag", "v1.0.0"]);
    write(
        &greet,
        "---\nname: greet\ndescription: greeting Skillbuild\n---\nHello Skillbuild\n",
    );
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "Skillbuild"]);
    git(&repo, &["tag", "v1.1.0"]);

    let skill = ws.join("root");
    write(
        &skill.join("SKILL.md"),
        "---\nname: root\ndescription: t\n---\nfallback\n",
    );
    write(
        &skill.join("skillbuild.yaml"),
        "name: root\ndescription: t\nversion: \"1.0.0\"\nformat: \"1.0\"\nimports:\n  greet:\n    ref: \"git:github.com/acme/skills//tools/greet@^1.0.0\"\n    mode: inline\n",
    );
    write(&skill.join("SKILL.tmpl.md"), "{% include \"greet\" %}\n");

    let git_base = format!(
        "file:///{}",
        remotes.display().to_string().replace('\\', "/")
    );
    let mut options = CompileOptions::new(ws.clone());
    options.git_base = Some(git_base);

    // No lockfile yet: the import is unverified, so it must be downgraded.
    let downgraded =
        compile_skill(&skill, json!({}), &json!({ "ctxVersion": "1.0" }), &options).unwrap();
    assert!(downgraded.markdown.contains("downgraded (unverified)"));

    // Lock, then compile again: verified and inlined at the max satisfying tag.
    let lock = lock_workspace(&ws, &options).unwrap();
    let key = "git:github.com/acme/skills//tools/greet";
    let entry = lock
        .sources
        .get(key)
        .unwrap_or_else(|| panic!("missing lock entry {key}: {lock:?}"));
    assert_eq!(entry.version.as_deref(), Some("1.1.0"));
    assert!(entry.commit.is_some());
    lockfile::save(&ws.join("skillbuild.lock.json"), &lock).unwrap();

    let mut locked_options = options.clone();
    locked_options.lockfile = lockfile::load(&ws.join("skillbuild.lock.json")).unwrap();
    let compiled = compile_skill(
        &skill,
        json!({}),
        &json!({ "ctxVersion": "1.0" }),
        &locked_options,
    )
    .unwrap();
    assert!(compiled.markdown.contains("Hello Skillbuild"));
    assert!(compiled.markdown.contains("trust: verified"));
    let imports = compiled.provenance["imports"].as_array().unwrap();
    assert_eq!(imports[0]["source"], key);
    assert!(imports[0]["commit"].is_string());

    // A tampered immutable source must fail hard, not silently downgrade.
    let checkout = ws
        .join(".skillbuild-cache")
        .join("checkout")
        .join(entry.commit.as_deref().unwrap())
        .join("tools")
        .join("greet")
        .join("SKILL.md");
    fs::write(&checkout, "tampered\n").unwrap();
    let tampered = compile_skill(
        &skill,
        json!({}),
        &json!({ "ctxVersion": "1.0" }),
        &locked_options,
    )
    .unwrap_err();
    assert_eq!(tampered.code, "E_INTEGRITY_MISMATCH");

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn frozen_lockfile_pins_through_new_tags() {
    if !have_git() {
        eprintln!("git not available; skipping");
        return;
    }
    let base = temp_dir("frozen");
    let ws = base.join("workspace");
    let remotes = base.join("remotes");
    let repo = remotes.join("github.com").join("acme").join("skills");
    fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.email", "t@example.com"]);
    git(&repo, &["config", "user.name", "t"]);

    let greet = repo.join("tools").join("greet").join("SKILL.md");
    write(&greet, "---\nname: greet\ndescription: v1\n---\nHello v1\n");
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "v1"]);
    git(&repo, &["tag", "v1.0.0"]);

    let skill = ws.join("root");
    write(
        &skill.join("SKILL.md"),
        "---\nname: root\ndescription: t\n---\nfallback\n",
    );
    let manifest = "name: root\ndescription: t\nversion: \"1.0.0\"\nformat: \"1.0\"\nimports:\n  greet:\n    ref: \"git:github.com/acme/skills//tools/greet@^1.0.0\"\n    mode: inline\n";
    write(&skill.join("skillbuild.yaml"), manifest);
    write(&skill.join("SKILL.tmpl.md"), "{% include \"greet\" %}\n");

    let git_base = format!(
        "file:///{}",
        remotes.display().to_string().replace('\\', "/")
    );
    let mut options = CompileOptions::new(ws.clone());
    options.git_base = Some(git_base);

    // Lock while only v1.0.0 exists.
    let lock = lock_workspace(&ws, &options).unwrap();
    let key = "git:github.com/acme/skills//tools/greet";
    assert_eq!(lock.sources[key].version.as_deref(), Some("1.0.0"));
    lockfile::save(&ws.join("skillbuild.lock.json"), &lock).unwrap();

    // Upstream releases v1.1.0.
    write(&greet, "---\nname: greet\ndescription: v2\n---\nHello v2\n");
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "v2"]);
    git(&repo, &["tag", "v1.1.0"]);

    // A fresh resolve moves; the locked compile must not.
    let fresh = lock_workspace(&ws, &options).unwrap();
    assert_eq!(fresh.sources[key].version.as_deref(), Some("1.1.0"));

    let mut locked = options.clone();
    locked.lockfile = lockfile::load(&ws.join("skillbuild.lock.json")).unwrap();
    let compiled =
        compile_skill(&skill, json!({}), &json!({ "ctxVersion": "1.0" }), &locked).unwrap();
    assert!(compiled.markdown.contains("Hello v1"));

    // --frozen requires the lockfile to cover the import...
    let mut frozen = options.clone();
    frozen.frozen = true;
    let err =
        compile_skill(&skill, json!({}), &json!({ "ctxVersion": "1.0" }), &frozen).unwrap_err();
    assert_eq!(err.code, "E_LOCKFILE_OUTDATED");

    // ...and the declaration to still accept the locked version.
    write(
        &skill.join("skillbuild.yaml"),
        "name: root\ndescription: t\nversion: \"1.0.0\"\nformat: \"1.0\"\nimports:\n  greet:\n    ref: \"git:github.com/acme/skills//tools/greet@^2.0.0\"\n    mode: inline\n",
    );
    let err =
        compile_skill(&skill, json!({}), &json!({ "ctxVersion": "1.0" }), &locked).unwrap_err();
    assert_eq!(err.code, "E_LOCKFILE_OUTDATED");

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn offline_build_uses_only_the_cache() {
    if !have_git() {
        eprintln!("git not available; skipping");
        return;
    }
    let base = temp_dir("offline");
    let ws = base.join("workspace");
    let remotes = base.join("remotes");
    let repo = remotes.join("github.com").join("acme").join("skills");
    fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.email", "t@example.com"]);
    git(&repo, &["config", "user.name", "t"]);
    write(
        &repo.join("tools").join("greet").join("SKILL.md"),
        "---\nname: greet\ndescription: v1\n---\nHello v1\n",
    );
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "v1"]);
    git(&repo, &["tag", "v1.0.0"]);

    let skill = ws.join("root");
    write(
        &skill.join("SKILL.md"),
        "---\nname: root\ndescription: t\n---\nfallback\n",
    );
    write(
        &skill.join("skillbuild.yaml"),
        "name: root\ndescription: t\nversion: \"1.0.0\"\nformat: \"1.0\"\nimports:\n  greet:\n    ref: \"git:github.com/acme/skills//tools/greet@^1.0.0\"\n    mode: inline\n",
    );
    write(&skill.join("SKILL.tmpl.md"), "{% include \"greet\" %}\n");

    let git_base = format!(
        "file:///{}",
        remotes.display().to_string().replace('\\', "/")
    );
    let mut options = CompileOptions::new(ws.clone());
    options.git_base = Some(git_base);
    let lock = lock_workspace(&ws, &options).unwrap();
    lockfile::save(&ws.join("skillbuild.lock.json"), &lock).unwrap();

    let mut offline = options.clone();
    offline.lockfile = lockfile::load(&ws.join("skillbuild.lock.json")).unwrap();
    offline.offline = true;
    let compiled =
        compile_skill(&skill, json!({}), &json!({ "ctxVersion": "1.0" }), &offline).unwrap();
    assert!(compiled.markdown.contains("Hello v1"));

    // The remote is gone: success proves no fetch happened.
    fs::remove_dir_all(&remotes).unwrap();
    let compiled =
        compile_skill(&skill, json!({}), &json!({ "ctxVersion": "1.0" }), &offline).unwrap();
    assert!(compiled.markdown.contains("Hello v1"));

    // Without the cache, offline resolution must fail instead of fetching.
    fs::remove_dir_all(ws.join(".skillbuild-cache")).unwrap();
    let err =
        compile_skill(&skill, json!({}), &json!({ "ctxVersion": "1.0" }), &offline).unwrap_err();
    assert_eq!(err.code, "E_OFFLINE");

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn multiple_importers_intersect_ranges() {
    if !have_git() {
        eprintln!("git not available; skipping");
        return;
    }
    let base = temp_dir("intersect");
    let ws = base.join("workspace");
    let remotes = base.join("remotes");
    let repo = remotes.join("github.com").join("acme").join("skills");
    fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.email", "t@example.com"]);
    git(&repo, &["config", "user.name", "t"]);

    let greet = repo.join("tools").join("greet").join("SKILL.md");
    write(
        &greet,
        "---\nname: greet\ndescription: v1\n---\nHello 1.0.1\n",
    );
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "v1.0.1"]);
    git(&repo, &["tag", "v1.0.1"]);
    write(
        &greet,
        "---\nname: greet\ndescription: v2\n---\nHello 1.1.0\n",
    );
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "v1.1.0"]);
    git(&repo, &["tag", "v1.1.0"]);

    let make_skill = |name: &str, range: &str| {
        let skill = ws.join(name);
        write(
            &skill.join("SKILL.md"),
            &format!("---\nname: {name}\ndescription: t\n---\nfallback\n"),
        );
        write(
            &skill.join("skillbuild.yaml"),
            &format!(
                "name: {name}\ndescription: t\nversion: \"1.0.0\"\nformat: \"1.0\"\nimports:\n  greet:\n    ref: \"git:github.com/acme/skills//tools/greet@{range}\"\n    mode: inline\n"
            ),
        );
        write(&skill.join("SKILL.tmpl.md"), "{% include \"greet\" %}\n");
    };
    make_skill("skill-a", "^1.0.0");
    make_skill("skill-b", "~1.0.0");

    let git_base = format!(
        "file:///{}",
        remotes.display().to_string().replace('\\', "/")
    );
    let mut options = CompileOptions::new(ws.clone());
    options.git_base = Some(git_base);

    // ^1.0.0 alone would pick 1.1.0, ~1.0.0 alone 1.0.1: the intersection is 1.0.1.
    let lock = lock_workspace(&ws, &options).unwrap();
    let key = "git:github.com/acme/skills//tools/greet";
    assert_eq!(lock.sources[key].version.as_deref(), Some("1.0.1"));

    // One build must not mix two revisions of one source.
    let root = ws.join("root");
    write(
        &root.join("SKILL.md"),
        "---\nname: root\ndescription: t\n---\nfallback\n",
    );
    write(
        &root.join("skillbuild.yaml"),
        "name: root\ndescription: t\nversion: \"1.0.0\"\nformat: \"1.0\"\nimports:\n  a:\n    ref: \"git:github.com/acme/skills//tools/greet@^1.0.0\"\n    mode: lazy\n  b:\n    ref: \"git:github.com/acme/skills//tools/greet@~1.0.0\"\n    mode: lazy\n",
    );
    let err =
        compile_skill(&root, json!({}), &json!({ "ctxVersion": "1.0" }), &options).unwrap_err();
    assert_eq!(err.code, "E_IMPORT_VERSION_CONFLICT");

    // With the joint lock, the same build is consistent.
    lockfile::save(&ws.join("skillbuild.lock.json"), &lock).unwrap();
    let mut locked = options.clone();
    locked.lockfile = lockfile::load(&ws.join("skillbuild.lock.json")).unwrap();
    compile_skill(&root, json!({}), &json!({ "ctxVersion": "1.0" }), &locked).unwrap();

    // Disjoint ranges are a conflict, not a silent last-writer-wins.
    make_skill("skill-b", "^2.0.0");
    let err = lock_workspace(&ws, &options).unwrap_err();
    assert_eq!(err.code, "E_IMPORT_VERSION_CONFLICT");

    let _ = fs::remove_dir_all(&base);
}
