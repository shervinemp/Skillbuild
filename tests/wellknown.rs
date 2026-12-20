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

fn write_bytes(path: &Path, bytes: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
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

/// Publish arbitrary artifact bytes as one skill.
fn publish_artifact(remotes: &Path, name: &str, rel: &str, bytes: &[u8], kind: &str) {
    let host_root = remotes.join("example.com");
    write_bytes(&host_root.join(rel), bytes);
    let index = json!({
        "$schema": "https://schemas.agentskills.io/discovery/0.2.0/schema.json",
        "skills": [{
            "name": name,
            "type": kind,
            "description": "published",
            "url": format!("/{rel}"),
            "digest": digest(bytes),
        }]
    });
    write(
        &host_root.join(".well-known/agent-skills/index.json"),
        &index.to_string(),
    );
}

fn zip_bytes(files: &[(&str, &[u8])]) -> Vec<u8> {
    use std::io::Write;
    let mut buffer = std::io::Cursor::new(Vec::new());
    {
        let mut writer = zip::ZipWriter::new(&mut buffer);
        let options = zip::write::SimpleFileOptions::default();
        for (name, content) in files {
            writer.start_file(*name, options).unwrap();
            writer.write_all(content).unwrap();
        }
        writer.finish().unwrap();
    }
    buffer.into_inner()
}

fn tar_gz_bytes(files: &[(&str, &[u8])]) -> Vec<u8> {
    let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    let mut builder = tar::Builder::new(encoder);
    for (name, content) in files {
        let mut header = tar::Header::new_gnu();
        header.set_size(content.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        builder.append_data(&mut header, name, *content).unwrap();
    }
    builder.into_inner().unwrap().finish().unwrap()
}

fn assert_archive_resolves(tag: &str, archive: Vec<u8>) {
    let base = temp_dir(tag);
    let remotes = base.join("remotes");
    publish_artifact(
        &remotes,
        "greet",
        ".well-known/agent-skills/greet.zip",
        &archive,
        "archive",
    );
    let (skill, options) = importer(&base);
    let lock = lock_workspace(&options.workspace_root, &options).unwrap();
    assert_eq!(lock.sources.len(), 1, "{lock:?}");
    lockfile::save(&options.workspace_root.join("skillbuild.lock.json"), &lock).unwrap();
    let mut locked = options.clone();
    locked.lockfile = lockfile::load(&options.workspace_root.join("skillbuild.lock.json")).unwrap();
    let compiled = compile_skill(&skill, json!({}), &ctx(), &locked).unwrap();
    assert!(
        compiled.markdown.contains("Archive guidance"),
        "{compiled:?}"
    );
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn wellknown_zip_archives_extract() {
    let archive = zip_bytes(&[
        (
            "SKILL.md",
            b"---\nname: greet\ndescription: zip\n---\nArchive guidance\n",
        ),
        ("scripts/run.sh", b"echo hi\n"),
    ]);
    assert_archive_resolves("zip", archive);
}

#[test]
fn wellknown_tar_gz_archives_extract() {
    let archive = tar_gz_bytes(&[
        (
            "SKILL.md",
            b"---\nname: greet\ndescription: tar\n---\nArchive guidance\n",
        ),
        ("references/rules.md", b"rules\n"),
    ]);
    assert_archive_resolves("targz", archive);
}

#[test]
fn wellknown_archive_traversal_is_rejected() {
    let base = temp_dir("traversal");
    let remotes = base.join("remotes");
    let archive = zip_bytes(&[
        ("SKILL.md", b"---\nname: greet\ndescription: zip\n---\nok\n"),
        ("../evil.md", b"escape\n"),
    ]);
    publish_artifact(
        &remotes,
        "greet",
        ".well-known/agent-skills/greet.zip",
        &archive,
        "archive",
    );
    let (skill, options) = importer(&base);
    let err = compile_skill(&skill, json!({}), &ctx(), &options).unwrap_err();
    assert_eq!(err.code, "E_PATH_ESCAPE");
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
