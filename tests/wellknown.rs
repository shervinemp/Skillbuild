//! End-to-end `.well-known/agent-skills` resolution against a local file tree.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::json;
use sha2::{Digest, Sha256};
use skillbuild::compiler::{compile_skill, lock_workspace, CompileOptions};
use skillbuild::lockfile;

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("skillbuild-wk-{}-{tag}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write(path: &Path, content: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn digest(bytes: &[u8]) -> String {
    format!(
        "sha256:{}",
        Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    )
}

/// Publish one skill at the well-known origin of example.com.
fn publish(remotes: &Path, name: &str, body: &str, kind: &str) -> String {
    let host_root = remotes.join("example.com");
    let rel = format!(".well-known/agent-skills/{name}/SKILL.md");
    let content = format!("---\nname: {name}\ndescription: published\n---\n{body}\n");
    write(&host_root.join(&rel), &content);
    let index = json!({
        "$schema": "https://schemas.agentskills.io/discovery/0.2.0/schema.json",
        "skills": [{
            "name": name,
            "type": kind,
            "description": "published",
            "url": format!("/{rel}"),
            "digest": digest(content.as_bytes()),
        }]
    });
    write(
        &host_root.join(".well-known/agent-skills/index.json"),
        &index.to_string(),
    );
    content
}

/// A root skill importing `wellknown:example.com//greet` inline.
fn importer(base: &Path) -> (PathBuf, CompileOptions) {
    let ws = base.join("workspace");
    let skill = ws.join("root");
    write(
        &skill.join("SKILL.md"),
        "---\nname: root\ndescription: t\n---\nfallback\n",
    );
    write(
        &skill.join("skillbuild.yaml"),
        "name: root\ndescription: t\nversion: \"1.0.0\"\nformat: \"1.0\"\nimports:\n  greet:\n    ref: \"wellknown:example.com//greet\"\n    mode: inline\n",
    );
    write(&skill.join("SKILL.tmpl.md"), "{% include \"greet\" %}\n");
    let mut options = CompileOptions::new(ws.clone());
    options.wellknown_base = Some(format!(
        "file:///{}",
        base.join("remotes")
            .display()
            .to_string()
            .replace('\\', "/")
    ));
    (skill, options)
}

fn ctx() -> serde_json::Value {
    json!({ "ctxVersion": "1.0" })
}

#[test]
fn wellknown_resolves_pins_and_caches() {
    let base = temp_dir("resolve");
    let remotes = base.join("remotes");
    publish(&remotes, "greet", "Hello wellknown", "skill-md");
    let (skill, options) = importer(&base);

    // Unlocked: unverified, so the inline import is downgraded.
    let downgraded = compile_skill(&skill, json!({}), &ctx(), &options).unwrap();
    assert!(downgraded.markdown.contains("downgraded (unverified)"));

    // Lock: the artifact digest is the immutable pin.
    let lock = lock_workspace(&options.workspace_root, &options).unwrap();
    let key = "wellknown:example.com//greet";
    let entry = lock
        .sources
        .get(key)
        .unwrap_or_else(|| panic!("missing {key}: {lock:?}"));
    let pinned = entry.commit.clone().expect("artifact digest");
    assert_eq!(pinned.len(), 64);
    lockfile::save(&options.workspace_root.join("skillbuild.lock.json"), &lock).unwrap();

    let mut locked = options.clone();
    locked.lockfile = lockfile::load(&options.workspace_root.join("skillbuild.lock.json")).unwrap();
    let compiled = compile_skill(&skill, json!({}), &ctx(), &locked).unwrap();
    assert!(compiled.markdown.contains("Hello wellknown"));
    assert!(compiled.markdown.contains("trust: verified"));

    // Upstream republishes: the locked digest still resolves from cache.
    publish(&remotes, "greet", "Hello republished", "skill-md");
    let compiled = compile_skill(&skill, json!({}), &ctx(), &locked).unwrap();
    assert!(compiled.markdown.contains("Hello wellknown"));

    // Without the cached artifact, the moved upstream is lockfile drift.
    fs::remove_dir_all(options.workspace_root.join(".skillbuild-cache")).unwrap();
    let err = compile_skill(&skill, json!({}), &ctx(), &locked).unwrap_err();
    assert_eq!(err.code, "E_LOCKFILE_OUTDATED");

    // Re-lock picks up the republished artifact.
    let lock = lock_workspace(&options.workspace_root, &options).unwrap();
    lockfile::save(&options.workspace_root.join("skillbuild.lock.json"), &lock).unwrap();
    locked.lockfile = lockfile::load(&options.workspace_root.join("skillbuild.lock.json")).unwrap();
    let compiled = compile_skill(&skill, json!({}), &ctx(), &locked).unwrap();
    assert!(compiled.markdown.contains("Hello republished"));

    // Offline uses the cache only, and fails cleanly without it.
    let mut offline = locked.clone();
    offline.offline = true;
    let compiled = compile_skill(&skill, json!({}), &ctx(), &offline).unwrap();
    assert!(compiled.markdown.contains("Hello republished"));
    fs::remove_dir_all(options.workspace_root.join(".skillbuild-cache")).unwrap();
    let err = compile_skill(&skill, json!({}), &ctx(), &offline).unwrap_err();
    assert_eq!(err.code, "E_OFFLINE");

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn wellknown_archive_artifacts_are_rejected_for_now() {
    let base = temp_dir("archive");
    publish(&base.join("remotes"), "greet", "zipped", "archive");
    let (skill, options) = importer(&base);
    let err = compile_skill(&skill, json!({}), &ctx(), &options).unwrap_err();
    assert_eq!(err.code, "E_REF_UNSUPPORTED");
    let _ = fs::remove_dir_all(&base);
}

/// A one-shot HTTP origin: serves `bodies` in order, one connection each.
fn serve_http(bodies: Vec<Vec<u8>>) -> (String, std::thread::JoinHandle<()>) {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let handle = std::thread::spawn(move || {
        for body in bodies {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf).unwrap();
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(head.as_bytes()).unwrap();
            stream.write_all(&body).unwrap();
        }
    });
    (format!("http://127.0.0.1:{port}"), handle)
}

#[test]
fn wellknown_fetches_over_http() {
    let base = temp_dir("http");
    let content = "---\nname: greet\ndescription: h\n---\nHello over http\n";
    let index = json!({
        "$schema": "https://schemas.agentskills.io/discovery/0.2.0/schema.json",
        "skills": [{
            "name": "greet",
            "type": "skill-md",
            "description": "published",
            "url": "/.well-known/agent-skills/greet/SKILL.md",
            "digest": digest(content.as_bytes()),
        }]
    })
    .to_string();
    // lock resolves the import once: index first, then the artifact.
    let (origin, server) = serve_http(vec![index.into_bytes(), content.as_bytes().to_vec()]);

    let (skill, mut options) = importer(&base);
    options.wellknown_base = Some(origin);
    let lock = lock_workspace(&options.workspace_root, &options).unwrap();
    lockfile::save(&options.workspace_root.join("skillbuild.lock.json"), &lock).unwrap();
    server.join().unwrap();

    let mut locked = options.clone();
    locked.lockfile = lockfile::load(&options.workspace_root.join("skillbuild.lock.json")).unwrap();
    let compiled = compile_skill(&skill, json!({}), &ctx(), &locked).unwrap();
    assert!(compiled.markdown.contains("Hello over http"));
    assert!(compiled.markdown.contains("trust: verified"));

    let _ = fs::remove_dir_all(&base);
}
