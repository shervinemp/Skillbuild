//! End-to-end test of the MCP stdio server (`skillbuild serve`).

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::Value;
use sha2::{Digest, Sha256};

fn examples_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("examples")
        .canonicalize()
        .unwrap()
}

fn serve_requests(root: &Path, requests: &[&str]) -> Vec<Value> {
    let exe = env!("CARGO_BIN_EXE_skillbuild");
    let mut child = Command::new(exe)
        .arg("serve")
        .arg(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    {
        let mut stdin = child.stdin.take().unwrap();
        for request in requests {
            writeln!(stdin, "{request}").unwrap();
        }
    } // EOF: the server finishes and exits
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[test]
fn mcp_stdio_roundtrip() {
    let requests = [
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","_meta":{"skillbuild/session-ctx":{"ctxVersion":"1.0","model":{"reasoning_tier":"standard"}}}}}"#,
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"search_skills","arguments":{"query":"owasp"}}}"#,
        r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"load_skill","arguments":{"name":"owasp-api","params":{"strictness":"high"}}}}"#,
        r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"load_skill","arguments":{"name":"api-security-audit"}}}"#,
        r#"{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"load_skill","arguments":{"name":"api-security-audit","params":{"framework":"fastapi"}}}}"#,
        // Resending ctx replaces the session value: the unknown tier selects the fallback branch.
        r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"_meta":{"skillbuild/session-ctx":{"ctxVersion":"1.0","model":{"reasoning_tier":"unknown"}}},"name":"load_skill","arguments":{"name":"api-security-audit","params":{"framework":"fastapi"}}}}"#,
    ];
    let responses = serve_requests(&examples_root(), &requests);
    assert_eq!(
        responses.len(),
        6,
        "notifications get no response: {responses:?}"
    );

    assert_eq!(responses[0]["result"]["serverInfo"]["name"], "skillbuild");
    assert!(responses[0]["result"]["capabilities"]["tools"].is_object());

    let payload = responses[1]["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(payload.contains("owasp-api"));
    // Param summaries are machine-readable so the model can pass valid args.
    let results: Value = serde_json::from_str(payload).unwrap();
    for param in results[0]["params"].as_array().unwrap() {
        assert!(param["name"].is_string());
        assert!(param["type"].is_string());
        assert!(param["required"].is_boolean());
    }

    let markdown = responses[2]["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(markdown.contains("**high** strictness"));

    let bad = &responses[3];
    assert_eq!(bad["result"]["isError"], true);
    let error = bad["result"]["content"][0]["text"].as_str().unwrap();
    assert!(error.contains("E_PARAM_INVALID"));
    assert!(error.contains("params.framework"));

    let markdown = responses[4]["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(markdown.contains("Follow this exact sequence per file"));

    // After the resend, the session ctx must be the new one (unknown -> fallback branch).
    let markdown = responses[5]["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(markdown.contains("Work methodically"));
}

#[test]
fn skills_extension_over_resources() {
    let requests = [
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}"#,
        r#"{"jsonrpc":"2.0","id":2,"method":"skills/list"}"#,
        r#"{"jsonrpc":"2.0","id":3,"method":"skills/get","params":{"uri":"skill://owasp-api/SKILL.md"}}"#,
        r#"{"jsonrpc":"2.0","id":4,"method":"skills/get","params":{"uri":"skill://nope/SKILL.md"}}"#,
        r#"{"jsonrpc":"2.0","id":5,"method":"resources/read","params":{"uri":"skill://owasp-api/SKILL.md"}}"#,
        r#"{"jsonrpc":"2.0","id":6,"method":"resources/read","params":{"uri":"skill://owasp-api/../api-security-audit/SKILL.md"}}"#,
        r#"{"jsonrpc":"2.0","id":7,"method":"resources/directory/read","params":{"uri":"skill://owasp-api"}}"#,
        r#"{"jsonrpc":"2.0","id":8,"method":"resources/list"}"#,
    ];
    let responses = serve_requests(&examples_root(), &requests);
    assert_eq!(responses.len(), requests.len());

    let capabilities = &responses[0]["result"]["capabilities"];
    assert!(capabilities["resources"].is_object());
    assert_eq!(
        capabilities["extensions"]["io.modelcontextprotocol/skills"]["directoryRead"],
        true
    );

    // skills/list: entries carry frontmatter and complete digest sets.
    let skills = responses[1]["result"]["skills"].as_array().unwrap();
    assert!(skills.len() >= 3);
    let owasp = skills
        .iter()
        .find(|s| s["uri"] == "skill://owasp-api/SKILL.md")
        .expect("owasp-api listed");
    assert_eq!(owasp["frontmatter"]["name"], "owasp-api");
    let listed = owasp["resources"].as_array().unwrap();

    // The published digest must match the bytes on disk.
    let bytes = std::fs::read(examples_root().join("shared/owasp-api/SKILL.md")).unwrap();
    let expected = format!(
        "sha256:{}",
        Sha256::digest(&bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    );
    let entry = listed
        .iter()
        .find(|r| r["uri"] == "skill://owasp-api/SKILL.md")
        .expect("SKILL.md listed in its own resources");
    assert_eq!(entry["digest"], expected);
    assert_eq!(entry["size"], bytes.len() as u64);

    // skills/get agrees with the listing entry.
    assert_eq!(responses[2]["result"]["skill"]["uri"], owasp["uri"]);

    // Unknown skills and traversal attempts are invalid params, not crashes.
    assert_eq!(responses[3]["error"]["code"], -32602);
    assert_eq!(responses[5]["error"]["code"], -32602);

    // resources/read serves the raw source file.
    let content = &responses[4]["result"]["contents"][0];
    assert_eq!(content["mimeType"], "text/markdown");
    assert!(content["text"].as_str().unwrap().starts_with("---"));

    // Directory read lists direct children only.
    let children = responses[6]["result"]["resources"].as_array().unwrap();
    assert!(children
        .iter()
        .any(|r| r["uri"] == "skill://owasp-api/SKILL.md"));

    // resources/list covers the skill files.
    let resources = responses[7]["result"]["resources"].as_array().unwrap();
    assert!(resources
        .iter()
        .any(|r| r["uri"] == "skill://owasp-api/SKILL.md"));
}

#[test]
fn mcp_core_is_embeddable() {
    // The public surface a host drives directly when it is not using stdio.
    use skillbuild::mcp::{handle, Session};

    let root = examples_root();
    let mut session = Session::default();
    let request = |text: &str| -> Value { serde_json::from_str(text).unwrap() };

    let init = request(
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","_meta":{"skillbuild/session-ctx":{"ctxVersion":"1.0","model":{"reasoning_tier":"unknown"}}}}}"#,
    );
    let response = handle(&root, &init, &mut session).unwrap().unwrap();
    assert_eq!(response["id"], 1);
    assert_eq!(response["result"]["serverInfo"]["name"], "skillbuild");

    // Notifications produce no response.
    let notification = request(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#);
    assert!(handle(&root, &notification, &mut session)
        .unwrap()
        .is_none());

    // The ctx cached from initialize reaches compilation through the same path.
    let call = request(
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"load_skill","arguments":{"name":"api-security-audit","params":{"framework":"fastapi"}}}}"#,
    );
    let response = handle(&root, &call, &mut session).unwrap().unwrap();
    let markdown = response["result"]["content"][0]["text"].as_str().unwrap();
    assert!(markdown.contains("Work methodically"));
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("skillbuild-mcp-{}-{tag}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write(path: &Path, content: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

#[test]
fn load_skill_reports_metadata_and_param_summaries() {
    let requests = [
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}"#,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"search_skills","arguments":{"query":"owasp-api"}}}"#,
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"load_skill","arguments":{"name":"api-security-audit","params":{"framework":"fastapi"}}}}"#,
        r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"load_skill","arguments":{"name":"api-security-audit","version":"9.9.9"}}}"#,
        r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"load_skill","arguments":{"name":5}}}"#,
        r#"{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"search_skills","arguments":{"limit":0}}}"#,
    ];
    let responses = serve_requests(&examples_root(), &requests);
    assert_eq!(responses.len(), 6);

    // Param summaries carry the constraints a model needs to pass valid args.
    let payload = responses[1]["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    let results: Value = serde_json::from_str(payload).unwrap();
    let owasp = results
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == "owasp-api")
        .expect("owasp-api in results");
    let strictness = owasp["params"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "strictness")
        .expect("strictness summary");
    assert!(strictness["enum"].is_array());
    assert!(strictness["default"].is_string());
    assert_eq!(strictness["required"], false);

    // load_skill reports version, source and the imports it resolved.
    let meta = &responses[2]["result"]["structuredContent"]["meta"];
    assert_eq!(meta["version"], "1.2.0");
    assert_eq!(meta["source"], "path:api-security-audit");
    assert!(meta["tokenEstimate"].is_u64());
    let imports = meta["imports"].as_array().unwrap();
    assert!(imports
        .iter()
        .any(|i| i["alias"] == "owasp" && i["mode"] == "inline"));
    assert!(imports
        .iter()
        .any(|i| i["alias"] == "sarif" && i["mode"] == "lazy"));

    // A pin that does not match the resolved version is an error.
    assert_eq!(responses[3]["result"]["isError"], true);
    let error = responses[3]["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(error.contains("E_VERSION_PIN_MISMATCH"), "{error}");

    // The declared input schema is enforced server-side, not just advertised.
    for index in [4, 5] {
        assert_eq!(responses[index]["result"]["isError"], true);
        let error = responses[index]["result"]["content"][0]["text"]
            .as_str()
            .unwrap();
        assert!(error.contains("E_PARAM_INVALID"), "{error}");
    }
}

#[test]
fn lazy_children_resolve_by_name_and_ambiguity_errors() {
    // .vendor is hidden, so these children are not in the served catalog:
    // the only way to load them is the lazy hint registered by a parent.
    let ws = temp_dir("lazy");
    for (parent, child) in [("parent-a", "kid-a"), ("parent-b", "kid-b")] {
        write(
            &ws.join(parent).join("SKILL.md"),
            &format!("---\nname: {parent}\ndescription: t\n---\nfallback\n"),
        );
        write(
            &ws.join(parent).join("skillbuild.yaml"),
            &format!(
                "name: {parent}\ndescription: t\nversion: \"1.0.0\"\nformat: \"1.0\"\nimports:\n  kid:\n    ref: \"path:../.vendor/{child}\"\n    mode: lazy\n"
            ),
        );
        write(
            &ws.join(".vendor").join(child).join("SKILL.md"),
            "---\nname: shared-kid\ndescription: t\n---\nvendored body\n",
        );
    }
    let requests = [
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}"#,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"load_skill","arguments":{"name":"parent-a"}}}"#,
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"load_skill","arguments":{"name":"shared-kid"}}}"#,
        r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"load_skill","arguments":{"name":"parent-b"}}}"#,
        r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"load_skill","arguments":{"name":"shared-kid"}}}"#,
    ];
    let responses = serve_requests(&ws, &requests);
    assert_eq!(responses.len(), 5);

    // The child named by the hint loads from where the parent resolved it.
    let markdown = responses[2]["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(markdown.contains("vendored body"));
    assert_eq!(
        responses[2]["result"]["structuredContent"]["meta"]["source"],
        "path:.vendor/kid-a"
    );

    // A second parent resolving the same name elsewhere makes it ambiguous.
    assert_eq!(responses[4]["result"]["isError"], true);
    let error = responses[4]["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(error.contains("E_SKILL_AMBIGUOUS"), "{error}");

    let _ = fs::remove_dir_all(&ws);
}
