use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};
use skillbuild::compiler::{artifact, compile_skill, relative_identity, CompileOptions};
use skillbuild::digest::dir_digest;
use skillbuild::lockfile::{self, LockedSource};
use skillbuild::manifest::{discover_skills, load_skill};

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("skillbuild-it-{}-{tag}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write(path: &Path, content: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn v1_skill(root: &Path, name: &str, front: &str, body: &str) -> PathBuf {
    let dir = root.join(name);
    write(
        &dir.join("SKILL.md"),
        &format!("---\nname: {name}\ndescription: test skill\n{front}---\n{body}"),
    );
    dir
}

fn v2_skill(root: &Path, name: &str, manifest_extra: &str, template: &str) -> PathBuf {
    let dir = root.join(name);
    write(
        &dir.join("SKILL.md"),
        &format!("---\nname: {name}\ndescription: test skill\n---\nv1 fallback\n"),
    );
    write(
        &dir.join("skillbuild.yaml"),
        &format!(
            "name: {name}\ndescription: test skill\nversion: \"1.0.0\"\nformat: \"1.0\"\n{manifest_extra}"
        ),
    );
    write(&dir.join("SKILL.tmpl.md"), template);
    dir
}

/// Lock every discovered skill so imports count as verified.
fn lock_all(root: &Path) {
    let mut sources = BTreeMap::new();
    for dir in discover_skills(root).unwrap() {
        let skill = load_skill(&dir).unwrap();
        sources.insert(
            format!("path:{}", relative_identity(&dir, root)),
            LockedSource {
                version: Some(skill.version),
                commit: None,
                integrity: dir_digest(&dir).unwrap(),
            },
        );
    }
    lockfile::save(
        &root.join("skillbuild.lock.json"),
        &lockfile::Lockfile {
            lockfile_version: 2,
            sources,
        },
    )
    .unwrap();
}

fn host_ctx() -> Value {
    json!({ "ctxVersion": "1.0" })
}

fn examples_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("examples")
        .canonicalize()
        .unwrap()
}

#[test]
fn examples_compile_deterministically() {
    let root = examples_root();
    let dir = root.join("api-security-audit");
    let params = json!({ "framework": "fastapi", "severity": "high" });
    let mut options = CompileOptions::new(root.clone());
    options.lockfile = lockfile::load(&root.join("skillbuild.lock.json")).unwrap();

    let first = compile_skill(&dir, params.clone(), &host_ctx(), &options).unwrap();
    let second = compile_skill(&dir, params, &host_ctx(), &options).unwrap();

    assert_eq!(first.markdown, second.markdown);
    assert_eq!(first.provenance, second.provenance);
    assert!(first
        .markdown
        .contains("<!-- skill-import: owasp (1.3.4) trust: verified"));
    assert!(first.markdown.contains("**high** strictness"));
    assert!(first.markdown.contains("available-lazy-imports"));
    // Lazy references name the real skill, not the parent-local alias.
    assert!(first.markdown.contains("load_skill(name=\"sarif-output\")"));
    assert!(!first.markdown.contains("load_skill(name=\"sarif\")"));
    assert!(first.markdown.ends_with('\n'));
}

#[test]
fn missing_required_param_fails_fast() {
    let root = examples_root();
    let err = compile_skill(
        &root.join("api-security-audit"),
        json!({}),
        &host_ctx(),
        &CompileOptions::new(root.clone()),
    )
    .unwrap_err();
    assert_eq!(err.code, "E_PARAM_INVALID");
    assert_eq!(err.path.as_deref(), Some("params.framework"));
}

#[test]
fn unverified_import_downgrades_to_lazy() {
    let root = examples_root();
    let compiled = compile_skill(
        &root.join("api-security-audit"),
        json!({ "framework": "fastapi" }),
        &host_ctx(),
        &CompileOptions::new(root.clone()), // no lockfile: nothing is verified
    )
    .unwrap();
    assert!(compiled.markdown.contains("downgraded (unverified)"));
    assert!(!compiled.markdown.contains("end-skill-import: owasp"));
    assert!(compiled.markdown.contains("- `owasp`"));
}

#[test]
fn import_cycle_is_detected() {
    let ws = temp_dir("cycle");
    v2_skill(
        &ws,
        "a",
        "imports:\n  b:\n    ref: \"path:../b\"\n    mode: inline\n",
        "{% include \"b\" %}",
    );
    v2_skill(
        &ws,
        "b",
        "imports:\n  a:\n    ref: \"path:../a\"\n    mode: inline\n",
        "{% include \"a\" %}",
    );
    lock_all(&ws);
    let mut options = CompileOptions::new(ws.clone());
    options.lockfile = lockfile::load(&ws.join("skillbuild.lock.json")).unwrap();
    let err = compile_skill(&ws.join("a"), json!({}), &host_ctx(), &options).unwrap_err();
    assert_eq!(err.code, "E_IMPORT_CYCLE");
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn import_depth_is_enforced() {
    let ws = temp_dir("depth");
    let names = ["a", "b", "c", "d", "e"];
    for (i, name) in names.iter().enumerate() {
        let (extra, template) = if i + 1 < names.len() {
            let next = names[i + 1];
            (
                format!("imports:\n  {next}:\n    ref: \"path:../{next}\"\n    mode: inline\n"),
                format!("{{% include \"{next}\" %}}"),
            )
        } else {
            (String::new(), "leaf".to_string())
        };
        v2_skill(&ws, name, &extra, &template);
    }
    lock_all(&ws);
    let mut options = CompileOptions::new(ws.clone());
    options.lockfile = lockfile::load(&ws.join("skillbuild.lock.json")).unwrap();
    let err = compile_skill(&ws.join("a"), json!({}), &host_ctx(), &options).unwrap_err();
    assert_eq!(err.code, "E_IMPORT_DEPTH");
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn path_escape_is_rejected() {
    let ws = temp_dir("escape");
    v2_skill(
        &ws,
        "a",
        "imports:\n  outside:\n    ref: \"path:../../\"\n    mode: lazy\n",
        "x",
    );
    let err = compile_skill(
        &ws.join("a"),
        json!({}),
        &host_ctx(),
        &CompileOptions::new(ws.clone()),
    )
    .unwrap_err();
    assert_eq!(err.code, "E_PATH_ESCAPE");
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn tool_escalation_is_rejected() {
    let ws = temp_dir("tools");
    let root = ws.join("root");
    write(
        &root.join("SKILL.md"),
        "---\nname: root\ndescription: t\nallowed-tools: file_read\n---\nfallback\n",
    );
    write(
        &root.join("skillbuild.yaml"),
        "name: root\ndescription: t\nversion: \"1.0.0\"\nformat: \"1.0\"\nimports:\n  child:\n    ref: \"path:../child\"\n    mode: lazy\n",
    );
    write(&root.join("SKILL.tmpl.md"), "root");
    v1_skill(&ws, "child", "allowed-tools: shell_exec\n", "child body");
    lock_all(&ws);
    let err = compile_skill(
        &root,
        json!({}),
        &host_ctx(),
        &CompileOptions::new(ws.clone()),
    )
    .unwrap_err();
    assert_eq!(err.code, "E_TOOL_ESCALATION");
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn template_multibyte_after_brace_does_not_panic() {
    use skillbuild::template::render_template;
    use std::collections::HashMap;
    let out = render_template(
        "{é {{ params.name }}",
        &json!({ "params": { "name": "x" } }),
        &HashMap::new(),
    )
    .unwrap();
    assert_eq!(out, "{é x");
}

#[test]
fn ctx_defaults_render_unknown() {
    let ws = temp_dir("ctx");
    let dir = v2_skill(
        &ws,
        "s",
        "",
        "{{ ctx.model.context_tier }} {% if ctx.model.reasoning_tier == \"unknown\" %}unknown-branch{% endif %}",
    );
    let compiled = compile_skill(
        &dir,
        json!({}),
        &host_ctx(),
        &CompileOptions::new(ws.clone()),
    )
    .unwrap();
    assert_eq!(compiled.markdown, "unknown unknown-branch\n");
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn lazy_reference_names_child_and_carries_bound_params() {
    let ws = temp_dir("lazy-params");
    v2_skill(
        &ws,
        "child",
        "params:\n  type: object\n  additionalProperties: false\n  properties:\n    tone:\n      type: string\n      enum: [formal, casual]\n      default: casual\n",
        "Child body in {{ params.tone }} tone.\n",
    );
    v2_skill(
        &ws,
        "parent",
        "imports:\n  kid:\n    ref: \"path:../child\"\n    mode: lazy\n    params:\n      tone: formal\n",
        "parent body\n",
    );
    lock_all(&ws);
    let mut options = CompileOptions::new(ws.clone());
    options.lockfile = lockfile::load(&ws.join("skillbuild.lock.json")).unwrap();
    let compiled = compile_skill(&ws.join("parent"), json!({}), &host_ctx(), &options).unwrap();
    assert!(compiled
        .markdown
        .contains("load_skill(name=\"child\", params={\"tone\":\"formal\"})"));
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn bundle_inlines_lazy_imports_but_never_unverified_ones() {
    let ws = temp_dir("bundle");
    v2_skill(&ws, "child", "", "Child content.\n");
    v2_skill(
        &ws,
        "parent",
        "imports:\n  kid:\n    ref: \"path:../child\"\n    mode: lazy\n",
        "parent body\n",
    );
    lock_all(&ws);
    let mut options = CompileOptions::new(ws.clone());
    options.lockfile = lockfile::load(&ws.join("skillbuild.lock.json")).unwrap();

    let plain = compile_skill(&ws.join("parent"), json!({}), &host_ctx(), &options).unwrap();
    assert!(plain.markdown.contains("available-lazy-imports"));
    assert!(!plain.markdown.contains("Child content."));

    let mut bundled = options.clone();
    bundled.bundle = true;
    let out = compile_skill(&ws.join("parent"), json!({}), &host_ctx(), &bundled).unwrap();
    assert!(
        !out.markdown.contains("available-lazy-imports"),
        "{}",
        out.markdown
    );
    assert!(out.markdown.contains("Child content."));

    // Unverified imports are never inlined, bundled or not.
    let mut unverified = bundled.clone();
    unverified.lockfile = None;
    let out = compile_skill(&ws.join("parent"), json!({}), &host_ctx(), &unverified).unwrap();
    assert!(out.markdown.contains("available-lazy-imports"));
    assert!(!out.markdown.contains("Child content."));

    let _ = fs::remove_dir_all(&ws);
}

/// A compiled artifact must still be a valid v1 skill: frontmatter with the
/// required keys, a non-empty body, and no unresolved template syntax.
#[test]
fn compiled_output_round_trips_as_a_v1_skill() {
    let ws = temp_dir("roundtrip");
    v2_skill(&ws, "child", "", "Child guidance.\n");
    v2_skill(
        &ws,
        "parent",
        "params:\n  type: object\n  properties:\n    level:\n      type: string\n      default: info\nimports:\n  kid:\n    ref: \"path:../child\"\n    mode: inline\n  later:\n    ref: \"path:../child\"\n    mode: lazy\n",
        "Parent at {{ params.level }}.\n\n{% include \"kid\" %}\n",
    );
    lock_all(&ws);
    let mut options = CompileOptions::new(ws.clone());
    options.lockfile = lockfile::load(&ws.join("skillbuild.lock.json")).unwrap();
    let out = compile_skill(&ws.join("parent"), json!({}), &host_ctx(), &options).unwrap();

    // The model-facing output is body-only; the build artifact re-attaches the
    // source frontmatter so it is itself a valid v1 skill.
    assert!(!out.markdown.starts_with("---"));
    let document = artifact(&ws.join("parent"), &out).unwrap();
    assert!(document.ends_with(&out.markdown));

    let rest = document.strip_prefix("---\n").expect("frontmatter");
    let end = rest.find("\n---").expect("terminated frontmatter");
    let front: serde_yaml_ng::Value = serde_yaml_ng::from_str(&rest[..end]).unwrap();
    let map = front.as_mapping().expect("frontmatter mapping");
    assert!(map.get("name").and_then(|v| v.as_str()).is_some());
    assert!(map.get("description").and_then(|v| v.as_str()).is_some());

    let body = &rest[end + 4..];
    assert!(body.contains("Parent at info."));
    assert!(body.contains("Child guidance."));
    assert!(!body.contains("{{"), "unresolved param: {body}");
    assert!(!body.contains("{%"), "unresolved directive: {body}");

    // Lazy children are exposed with where they resolved, so a host can make
    // the hint loadable.
    let later = out
        .lazy
        .iter()
        .find(|l| l.alias == "later")
        .expect("lazy reference");
    assert_eq!(later.name, "child");
    assert_eq!(later.version.as_deref(), Some("1.0.0"));
    assert_eq!(later.source, "path:child");
    assert!(later.dir.ends_with("child"));

    let _ = fs::remove_dir_all(&ws);
}
