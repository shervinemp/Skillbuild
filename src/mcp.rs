//! Minimal MCP stdio server: the 2-tool Meta-MCP surface plus the SEP-2640
//! Skills Extension (`io.modelcontextprotocol/skills`) over resources
//! (spec Section 13).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};

use base64::Engine;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::compiler::{compile_skill, relative_identity, CompileOptions, Compiled};
use crate::digest::dir_digest;
use crate::error::{Result, SkillError};
use crate::lockfile;
use crate::manifest::{self, discover_skills, load_skill};

const SKILLS_EXTENSION: &str = "io.modelcontextprotocol/skills";
const SESSION_CTX_KEY: &str = "skillbuild/session-ctx";
const MAX_SKILL_RESOURCES: usize = 512;
const MAX_SKILL_BYTES: u64 = 16 * 1024 * 1024;

/// Per-connection state. One `Session` per MCP connection: a host that
/// multiplexes tenants must get one connection (and one session) per tenant.
/// Hosts embedding the core construct it with `Session::default()`.
#[derive(Default)]
pub struct Session {
    ctx: Option<Value>,
    /// Lazy children named by compiled output, keyed by skill name.
    /// `None` marks a name that different parents resolved to different
    /// sources, which is an error rather than a silent pick.
    lazy: BTreeMap<String, Option<LazyTarget>>,
    /// SEP-2640 catalog snapshot for this connection.
    catalog: Option<Catalog>,
}

/// A lazy child seen in compiled output: where it lives and what the hint said.
#[derive(Clone)]
struct LazyTarget {
    dir: PathBuf,
    version: Option<String>,
    source: String,
}

/// Record the lazy references of a compiled skill. A name resolved to the same
/// directory by several parents stays loadable; differing directories mark it
/// ambiguous.
fn register_lazy(session: &mut Session, compiled: &Compiled) {
    for reference in &compiled.lazy {
        let target = LazyTarget {
            dir: reference.dir.clone(),
            version: reference.version.clone(),
            source: reference.source.clone(),
        };
        let next = match session.lazy.get(&reference.name) {
            None => Some(target),
            Some(None) => None,
            Some(Some(existing)) => {
                if existing.dir != target.dir {
                    None
                } else {
                    Some(LazyTarget {
                        dir: existing.dir.clone(),
                        version: existing.version.clone().or(target.version),
                        source: existing.source.clone(),
                    })
                }
            }
        };
        session.lazy.insert(reference.name.clone(), next);
    }
}

pub fn serve(root: &Path) -> Result<()> {
    let stdin = io::stdin();
    let mut stdout = io::stdout();
    let mut session = Session::default();
    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let request: Value = match serde_json::from_str(&line) {
            Ok(value) => value,
            Err(e) => {
                let response = json!({
                    "jsonrpc": "2.0", "id": Value::Null,
                    "error": { "code": -32700, "message": e.to_string() }
                });
                writeln!(stdout, "{response}")?;
                stdout.flush()?;
                continue;
            }
        };
        if let Some(response) = handle(root, &request, &mut session)? {
            writeln!(stdout, "{response}")?;
            stdout.flush()?;
        }
    }
    Ok(())
}

fn ok_response(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

/// Resource-layer failures are protocol errors, not server crashes: SEP-2640
/// prescribes `-32602` for unknown skills/resources, while internal failures
/// stay `-32603`.
fn rpc_result(id: Value, result: Result<Value>) -> Value {
    match result {
        Ok(result) => ok_response(id, result),
        Err(e) => {
            let code = match e.code {
                "E_SKILL_NOT_FOUND" | "E_RESOURCE_NOT_FOUND" => -32602,
                _ => -32603,
            };
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": {
                    "code": code,
                    "message": format!("{}: {}", e.code, e.message),
                    "data": { "code": e.code }
                }
            })
        }
    }
}

/// Transport-agnostic MCP core: one JSON-RPC message in, one response out
/// (`None` for notifications). `serve` is the stdio wrapper around this; a host
/// embedding Skillbuild over HTTP, SSE or any other transport drives `handle`
/// directly, with one [`Session`] per connection. Session ctx is injected
/// through `params._meta` on any request, exactly as over stdio.
pub fn handle(root: &Path, request: &Value, session: &mut Session) -> Result<Option<Value>> {
    let Some(id) = request.get("id").cloned() else {
        return Ok(None); // notification
    };
    let method = request.get("method").and_then(Value::as_str).unwrap_or("");
    let params = request.get("params").cloned().unwrap_or_else(|| json!({}));
    if let Some(ctx) = params
        .get("_meta")
        .and_then(|meta| meta.get(SESSION_CTX_KEY))
    {
        session.ctx = Some(ctx.clone());
    }
    let response = match method {
        "initialize" => {
            let supported = ["2025-06-18", "2025-03-26", "2024-11-05"];
            let requested = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or("");
            let version = if supported.contains(&requested) {
                requested
            } else {
                "2025-06-18"
            };
            ok_response(
                id,
                json!({
                    "protocolVersion": version,
                    "capabilities": {
                        "tools": { "listChanged": false },
                        "resources": {},
                        "extensions": {
                            SKILLS_EXTENSION: { "directoryRead": true }
                        }
                    },
                    "serverInfo": { "name": "skillbuild", "version": env!("CARGO_PKG_VERSION") }
                }),
            )
        }
        "ping" => ok_response(id, json!({})),
        "tools/list" => ok_response(id, json!({ "tools": tool_definitions() })),
        "skills/list" => rpc_result(id, skills_list(catalog(root, session)?)),
        "skills/get" => rpc_result(id, skills_get(catalog(root, session)?, &params)),
        "resources/list" => rpc_result(id, resources_list(catalog(root, session)?)),
        "resources/read" => rpc_result(id, resources_read(catalog(root, session)?, &params)),
        "resources/directory/read" => {
            rpc_result(id, directory_read(catalog(root, session)?, &params))
        }
        "tools/call" => match call_tool(root, &params, session) {
            Ok(result) => ok_response(id, result),
            Err(e) => ok_response(
                id,
                json!({
                    "content": [{
                        "type": "text",
                        "text": serde_json::to_string(&json!({
                            "error": { "code": e.code, "message": e.message, "path": e.path }
                        })).unwrap_or_default()
                    }],
                    "isError": true
                }),
            ),
        },
        other => json!({
            "jsonrpc": "2.0", "id": id,
            "error": { "code": -32601, "message": format!("method not found: {other}") }
        }),
    };
    Ok(Some(response))
}

fn tool_definitions() -> Value {
    json!([
        {
            "name": "search_skills",
            "description": "Search available skills by name, description, metadata, or path. Returns names, versions, param summaries, token estimates, and trust levels.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Natural-language or keyword query." },
                    "tags": { "type": "array", "items": { "type": "string" }, "description": "Label filters matched against name, description, metadata and path." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 50, "default": 10 }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "load_skill",
            "description": "Compile and load a skill by name with typed params. Returns the compiled Markdown and metadata.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string" },
                    "params": { "type": "object" },
                    "version": { "type": "string", "description": "Optional pin; must match the resolved version." }
                },
                "required": ["name"],
                "additionalProperties": false
            }
        }
    ])
}

fn arg_error(key: &str, expected: &str) -> SkillError {
    SkillError::at("E_PARAM_INVALID", format!("arguments.{key}"), expected)
}

/// Tool input schemas are advisory on the wire; enforce them server-side.
fn check_arg_keys(args: &Value, allowed: &[&str]) -> Result<()> {
    let Some(map) = args.as_object() else {
        return Err(SkillError::new(
            "E_PARAM_INVALID",
            "arguments must be an object",
        ));
    };
    for key in map.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(arg_error(key, "unknown argument"));
        }
    }
    Ok(())
}

fn check_string(args: &Value, key: &str, required: bool) -> Result<()> {
    match args.get(key) {
        Some(Value::String(text)) if !required || !text.is_empty() => Ok(()),
        Some(Value::String(_)) => Err(arg_error(key, "must not be empty")),
        Some(_) => Err(arg_error(key, "must be a string")),
        None if required => Err(arg_error(key, "is required")),
        None => Ok(()),
    }
}

fn call_tool(root: &Path, params: &Value, session: &mut Session) -> Result<Value> {
    let name = params.get("name").and_then(Value::as_str).unwrap_or("");
    let args = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let host_ctx = session
        .ctx
        .clone()
        .unwrap_or_else(|| json!({ "ctxVersion": "1.0" }));
    match name {
        "search_skills" => {
            check_arg_keys(&args, &["query", "tags", "limit"])?;
            check_string(&args, "query", false)?;
            if let Some(tags) = args.get("tags") {
                match tags {
                    Value::Array(items) if items.iter().all(Value::is_string) => {}
                    _ => return Err(arg_error("tags", "must be an array of strings")),
                }
            }
            if let Some(limit) = args.get("limit") {
                match limit.as_u64() {
                    Some(n) if (1..=50).contains(&n) => {}
                    _ => return Err(arg_error("limit", "must be an integer from 1 to 50")),
                }
            }
            let results = search_skills(root, &args)?;
            Ok(json!({
                "content": [{ "type": "text", "text": serde_json::to_string_pretty(&results)? }]
            }))
        }
        "load_skill" => {
            check_arg_keys(&args, &["name", "params", "version"])?;
            check_string(&args, "name", true)?;
            check_string(&args, "version", false)?;
            if let Some(params) = args.get("params") {
                if !params.is_object() {
                    return Err(arg_error("params", "must be an object"));
                }
            }
            load_skill_tool(root, &args, &host_ctx, session)
        }
        other => Err(SkillError::new(
            "E_TOOL_UNKNOWN",
            format!("unknown tool {other:?}"),
        )),
    }
}

fn param_summary(params: &Option<Value>) -> Value {
    let mut out = Vec::new();
    if let Some(Value::Object(schema)) = params {
        if let Some(Value::Object(props)) = schema.get("properties") {
            let required: Vec<String> = schema
                .get("required")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            for (name, sub) in props {
                let mut entry = json!({
                    "name": name,
                    "type": sub.get("type").and_then(Value::as_str).unwrap_or("any"),
                    "required": required.contains(name),
                });
                for key in ["enum", "default", "minimum", "maximum", "description"] {
                    if let Some(value) = sub.get(key) {
                        entry[key] = value.clone();
                    }
                }
                out.push(entry);
            }
        }
    }
    Value::Array(out)
}

fn trust_for_dir(dir: &Path, root: &Path, lock: Option<&lockfile::Lockfile>) -> Result<String> {
    let key = format!("path:{}", relative_identity(dir, root));
    let digest = dir_digest(dir)?;
    if let Some(lock) = lock {
        if let Some(entry) = lock.sources.get(&key) {
            if entry.integrity == digest {
                return Ok("verified".to_string());
            }
        }
    }
    Ok("unverified".to_string())
}

fn search_skills(root: &Path, args: &Value) -> Result<Value> {
    let query = args
        .get("query")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_lowercase();
    let limit = args
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(10)
        .min(50) as usize;
    let tags: Vec<String> = args
        .get("tags")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_lowercase)
                .collect()
        })
        .unwrap_or_default();
    let lock = lockfile::load(&root.join("skillbuild.lock.json"))?;

    let mut results = Vec::new();
    for dir in discover_skills(root)? {
        let skill = load_skill(&dir)?;
        let haystack = format!(
            "{} {} {} {}",
            skill.name,
            skill.description,
            skill.frontmatter,
            dir.display()
        )
        .to_lowercase();
        if !query.is_empty() && !query.split_whitespace().all(|term| haystack.contains(term)) {
            continue;
        }
        if !tags.is_empty() && !tags.iter().all(|tag| haystack.contains(tag)) {
            continue;
        }
        let score = if query.is_empty() || skill.name.to_lowercase().contains(&query) {
            1.0
        } else {
            0.5
        };
        results.push(json!({
            "name": skill.name,
            "description": skill.description,
            "version": skill.version,
            "params": param_summary(&skill.params),
            "tokenEstimate": skill.template.chars().count() / 4,
            "score": score,
            "trust": trust_for_dir(&dir, root, lock.as_ref())?,
        }));
    }
    results.sort_by(|a, b| {
        let sa = a["score"].as_f64().unwrap_or(0.0);
        let sb = b["score"].as_f64().unwrap_or(0.0);
        sb.partial_cmp(&sa)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                a["name"]
                    .as_str()
                    .unwrap_or("")
                    .cmp(b["name"].as_str().unwrap_or(""))
            })
    });
    results.truncate(limit);
    Ok(Value::Array(results))
}

/// Resolve a skill name to a directory. Lazy children registered by an earlier
/// load in this session win (their hint names a specific compiled dependency);
/// otherwise the workspace catalog is searched by directory name, then by
/// frontmatter name. Anything ambiguous is an error, never a guess.
fn resolve_skill_dir(
    root: &Path,
    name: &str,
    session: &Session,
) -> Result<(PathBuf, Option<LazyTarget>)> {
    match session.lazy.get(name) {
        Some(Some(target)) => return Ok((target.dir.clone(), Some(target.clone()))),
        Some(None) => {
            return Err(SkillError::new(
                "E_SKILL_AMBIGUOUS",
                format!("{name:?} was resolved to different sources by different parents"),
            ))
        }
        None => {}
    }
    let discovered = discover_skills(root)?;
    let mut matches: Vec<PathBuf> = discovered
        .iter()
        .filter(|dir| {
            dir.file_name()
                .map(|n| n.to_string_lossy() == name)
                .unwrap_or(false)
        })
        .cloned()
        .collect();
    if matches.is_empty() {
        for dir in &discovered {
            if load_skill(dir)
                .map(|skill| skill.name == name)
                .unwrap_or(false)
            {
                matches.push(dir.clone());
            }
        }
    }
    match matches.len() {
        1 => Ok((matches.pop().unwrap(), None)),
        n if n > 1 => Err(SkillError::new(
            "E_SKILL_AMBIGUOUS",
            format!("{name:?} matches {n} workspace skills; rename one to disambiguate"),
        )),
        _ => Err(SkillError::new(
            "E_SKILL_NOT_FOUND",
            format!("no skill named {name:?}"),
        )),
    }
}

fn load_skill_tool(
    root: &Path,
    args: &Value,
    host_ctx: &Value,
    session: &mut Session,
) -> Result<Value> {
    let name = args
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| SkillError::new("E_PARAM_INVALID", "load_skill requires a name"))?;
    let (dir, lazy_target) = resolve_skill_dir(root, name, session)?;
    let skill = load_skill(&dir)?;
    let lock = lockfile::load(&root.join("skillbuild.lock.json"))?;
    if let Some(pin) = args.get("version").and_then(Value::as_str) {
        let resolved = match &lazy_target {
            Some(target) => target
                .version
                .clone()
                .unwrap_or_else(|| skill.version.clone()),
            None => {
                let key = format!("path:{}", relative_identity(&dir, root));
                lock.as_ref()
                    .and_then(|l| l.sources.get(&key))
                    .and_then(|e| e.version.clone())
                    .unwrap_or_else(|| skill.version.clone())
            }
        };
        if pin != resolved {
            return Err(SkillError::new(
                "E_VERSION_PIN_MISMATCH",
                format!("pinned {pin}, resolved {resolved}"),
            ));
        }
    }
    let params = args.get("params").cloned().unwrap_or_else(|| json!({}));
    let mut options = CompileOptions::new(root.to_path_buf());
    options.lockfile = lock;
    let compiled = compile_skill(&dir, params, host_ctx, &options)?;
    register_lazy(session, &compiled);
    let source = match &lazy_target {
        Some(target) => target.source.clone(),
        None => format!("path:{}", relative_identity(&dir, root)),
    };
    Ok(json!({
        "content": [{ "type": "text", "text": compiled.markdown }],
        "structuredContent": {
            "meta": {
                "version": skill.version,
                "source": source,
                "tokenEstimate": compiled.markdown.chars().count() / 4,
                "imports": compiled.provenance.get("imports").cloned().unwrap_or_else(|| json!([])),
            }
        }
    }))
}

// -------------------------------------------------- SEP-2640 Skills Extension
//
// Resources serve the skill *source* files verbatim (`skill://<path>/<file>`),
// because SEP-2640 hosts verify per-file SHA-256 digests and frontmatter
// identity. Parameterized, ctx-aware compiled output stays on the tools
// surface (`load_skill`).

#[derive(Clone)]
struct FileEntry {
    uri: String,
    name: String,
    mime: &'static str,
    description: Option<String>,
    path: PathBuf,
    size: u64,
    digest: String,
}

struct SkillEntry {
    uri: String,
    frontmatter: Value,
    resources: Vec<String>,
}

#[derive(Default)]
struct Catalog {
    skills: Vec<SkillEntry>,
    files: BTreeMap<String, FileEntry>,
    dirs: BTreeSet<String>,
}

fn sha256_digest(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!(
        "sha256:{}",
        hasher
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    )
}

fn mime_for(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "md" | "markdown" => "text/markdown",
        "json" => "application/json",
        "yaml" | "yml" => "application/yaml",
        "toml" => "application/toml",
        "py" => "text/x-python",
        "sh" => "application/x-sh",
        "js" | "mjs" => "text/javascript",
        "ts" => "text/typescript",
        "html" => "text/html",
        "css" => "text/css",
        "xml" => "application/xml",
        "csv" => "text/csv",
        "txt" => "text/plain",
        "pdf" => "application/pdf",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        _ => "application/octet-stream",
    }
}

/// Walk one skill directory. Hidden entries are not served (they are the
/// likeliest place for local secrets).
fn walk_skill(
    dir: &Path,
    rel: &str,
    files: &mut Vec<(String, PathBuf)>,
    dirs: &mut Vec<String>,
) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        let child = if rel.is_empty() {
            name
        } else {
            format!("{rel}/{name}")
        };
        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            dirs.push(child.clone());
            walk_skill(&entry.path(), &child, files, dirs)?;
        } else if file_type.is_file() {
            files.push((child, entry.path()));
        }
    }
    Ok(())
}

fn build_catalog(root: &Path) -> Result<Catalog> {
    // First pass: frontmatter name per skill, to resolve URI collisions.
    let mut loaded = Vec::new();
    let mut name_counts: BTreeMap<String, usize> = BTreeMap::new();
    for dir in discover_skills(root)? {
        let md_path = dir.join("SKILL.md");
        let text = fs::read_to_string(&md_path)?;
        let (front, _) = manifest::split_frontmatter(&text);
        let frontmatter = if front.trim().is_empty() {
            json!({})
        } else {
            manifest::yaml_json(&front)?
        };
        let Some(name) = frontmatter.get("name").and_then(Value::as_str) else {
            eprintln!(
                "warning: {}: SKILL.md has no name; not served over the skills extension",
                md_path.display()
            );
            continue;
        };
        *name_counts.entry(name.to_string()).or_default() += 1;
        loaded.push((dir, name.to_string(), frontmatter));
    }

    let mut catalog = Catalog::default();
    for (dir, name, frontmatter) in loaded {
        let rel = relative_identity(&dir, root).replace('\\', "/");
        let parent = rel.rsplit_once('/').map(|(p, _)| p).unwrap_or("");
        let unique = name_counts.get(&name).copied() == Some(1);
        let skill_path = if unique || parent.is_empty() {
            name.clone()
        } else {
            format!("{parent}/{name}")
        };
        let skill_uri = format!("skill://{skill_path}");
        let md_uri = format!("{skill_uri}/SKILL.md");

        let mut raw_files = Vec::new();
        let mut raw_dirs = Vec::new();
        walk_skill(&dir, "", &mut raw_files, &mut raw_dirs)?;
        raw_files.sort();
        raw_dirs.sort();
        raw_dirs.dedup();

        let mut total: u64 = 0;
        let mut entries = Vec::new();
        for (rel_path, path) in &raw_files {
            let bytes = fs::read(path)?;
            total += bytes.len() as u64;
            entries.push((rel_path.clone(), path.clone(), bytes));
        }
        if entries.len() > MAX_SKILL_RESOURCES || total > MAX_SKILL_BYTES {
            eprintln!(
                "warning: skill {name:?} exceeds the SEP-2640 limits; not served over the skills extension"
            );
            continue;
        }

        let mut resource_uris = Vec::new();
        for (rel_path, path, bytes) in entries {
            let uri = format!("{skill_uri}/{rel_path}");
            let description = if uri == md_uri {
                frontmatter
                    .get("description")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            } else {
                None
            };
            let name = rel_path.rsplit('/').next().unwrap_or(&rel_path).to_string();
            catalog.files.insert(
                uri.clone(),
                FileEntry {
                    uri: uri.clone(),
                    name,
                    mime: mime_for(&path),
                    description,
                    path,
                    size: bytes.len() as u64,
                    digest: sha256_digest(&bytes),
                },
            );
            resource_uris.push(uri);
        }

        catalog.dirs.insert(skill_uri.clone());
        for sub in raw_dirs {
            catalog.dirs.insert(format!("{skill_uri}/{sub}"));
        }
        catalog.skills.push(SkillEntry {
            uri: md_uri,
            frontmatter,
            resources: resource_uris,
        });
    }
    Ok(catalog)
}

fn skill_entry_json(skill: &SkillEntry, files: &BTreeMap<String, FileEntry>) -> Value {
    let resources: Vec<Value> = skill
        .resources
        .iter()
        .filter_map(|uri| files.get(uri))
        .map(|f| json!({ "uri": f.uri, "digest": f.digest, "size": f.size }))
        .collect();
    json!({
        "uri": skill.uri,
        "frontmatter": skill.frontmatter,
        "resources": resources,
    })
}

/// The catalog is a per-connection snapshot: walked and hashed once, then
/// reused for every resources request. Reconnect to observe changes on disk.
fn catalog<'a>(root: &Path, session: &'a mut Session) -> Result<&'a Catalog> {
    if session.catalog.is_none() {
        session.catalog = Some(build_catalog(root)?);
    }
    Ok(session.catalog.as_ref().unwrap())
}

fn skills_list(catalog: &Catalog) -> Result<Value> {
    let skills: Vec<Value> = catalog
        .skills
        .iter()
        .map(|s| skill_entry_json(s, &catalog.files))
        .collect();
    Ok(json!({ "resultType": "complete", "skills": skills }))
}

fn skills_get(catalog: &Catalog, params: &Value) -> Result<Value> {
    let uri = params.get("uri").and_then(Value::as_str).unwrap_or("");
    let skill = catalog
        .skills
        .iter()
        .find(|s| s.uri == uri)
        .ok_or_else(|| SkillError::new("E_SKILL_NOT_FOUND", format!("no skill at {uri:?}")))?;
    Ok(json!({
        "resultType": "complete",
        "skill": skill_entry_json(skill, &catalog.files),
    }))
}

fn resource_json(file: &FileEntry) -> Value {
    let mut resource = json!({
        "uri": file.uri,
        "name": file.name,
        "mimeType": file.mime,
    });
    if let Some(description) = &file.description {
        resource["description"] = json!(description);
    }
    resource
}

fn resources_list(catalog: &Catalog) -> Result<Value> {
    let resources: Vec<Value> = catalog.files.values().map(resource_json).collect();
    Ok(json!({ "resources": resources }))
}

fn resources_read(catalog: &Catalog, params: &Value) -> Result<Value> {
    let uri = params.get("uri").and_then(Value::as_str).unwrap_or("");
    let file = catalog.files.get(uri).ok_or_else(|| {
        SkillError::new("E_RESOURCE_NOT_FOUND", format!("unknown resource {uri:?}"))
    })?;
    let bytes = fs::read(&file.path)?;
    let content = match String::from_utf8(bytes) {
        Ok(text) => json!({ "uri": file.uri, "mimeType": file.mime, "text": text }),
        Err(e) => json!({
            "uri": file.uri,
            "mimeType": file.mime,
            "blob": base64::engine::general_purpose::STANDARD.encode(e.into_bytes()),
        }),
    };
    Ok(json!({ "contents": [content] }))
}

fn directory_read(catalog: &Catalog, params: &Value) -> Result<Value> {
    let uri = params
        .get("uri")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim_end_matches('/');
    if !catalog.dirs.contains(uri) {
        return Err(SkillError::new(
            "E_RESOURCE_NOT_FOUND",
            format!("not a directory resource {uri:?}"),
        ));
    }
    let prefix = format!("{uri}/");
    let mut resources = Vec::new();
    for (child_uri, file) in &catalog.files {
        if let Some(rest) = child_uri.strip_prefix(&prefix) {
            if !rest.contains('/') {
                resources.push(resource_json(file));
            }
        }
    }
    for child_uri in &catalog.dirs {
        if let Some(rest) = child_uri.strip_prefix(&prefix) {
            if !rest.is_empty() && !rest.contains('/') {
                resources.push(json!({
                    "uri": child_uri,
                    "name": rest,
                    "mimeType": "inode/directory",
                }));
            }
        }
    }
    Ok(json!({ "resources": resources }))
}
