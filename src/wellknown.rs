//! `.well-known/agent-skills` discovery (the agentskills.io distribution draft).
//!
//! A publisher serves an index at `<origin>/.well-known/agent-skills/index.json`
//! listing artifacts as `{name, type, description, url, digest}`. Resolution
//! mirrors git imports: the artifact digest is the immutable pin (stored in the
//! lockfile's `commit` field), and the canonical directory digest goes in
//! `integrity`. The cache is keyed by artifact digest, so a locked resolution
//! never needs the network once fetched.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::compiler::{CompileOptions, ResolvedSource};
use crate::error::{Result, SkillError};

const SCHEME: &str = "wellknown:";
const INDEX_PATH: &str = "/.well-known/agent-skills/index.json";

/// A parsed `wellknown:<host>//<name>[@sha:<digest>]` reference.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WellKnownRef {
    pub host: String,
    pub name: String,
    /// Optional artifact digest pin, same `@sha:` syntax as git refs.
    pub digest: Option<String>,
}

impl WellKnownRef {
    pub fn identity(&self) -> String {
        format!("wellknown:{}//{}", self.host, self.name)
    }
}

fn syntax(message: impl Into<String>) -> SkillError {
    SkillError::new("E_REF_SYNTAX", message)
}

fn is_hex(text: &str) -> bool {
    !text.is_empty() && text.chars().all(|c| c.is_ascii_hexdigit())
}

fn valid_host(host: &str) -> bool {
    !host.is_empty()
        && host.split('.').all(|segment| {
            !segment.is_empty()
                && segment
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '~'))
        })
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('-')
        && !name.ends_with('-')
        && !name.contains("--")
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

pub fn parse(reference: &str) -> Result<WellKnownRef> {
    let rest = reference
        .strip_prefix(SCHEME)
        .ok_or_else(|| syntax(format!("not a wellknown reference: {reference}")))?;
    let (host, tail) = rest
        .split_once("//")
        .ok_or_else(|| syntax("wellknown refs are wellknown:<host>//<name>"))?;
    let (name, digest) = match tail.split_once('@') {
        Some((name, pin)) => {
            let pin = pin.strip_prefix("sha:").unwrap_or(pin);
            if pin.len() != 64 || !is_hex(pin) {
                return Err(syntax("a wellknown pin is @sha:<64 hex>"));
            }
            (name, Some(pin.to_ascii_lowercase()))
        }
        None => (tail, None),
    };
    let host = host.to_ascii_lowercase();
    if !valid_host(&host) {
        return Err(syntax(format!("invalid host {host:?}")));
    }
    if !valid_name(name) {
        return Err(syntax(format!("invalid skill name {name:?}")));
    }
    Ok(WellKnownRef {
        host,
        name: name.to_string(),
        digest,
    })
}

fn origin(host: &str, base: Option<&str>) -> String {
    match base {
        Some(base) => format!("{}/{host}", base.trim_end_matches('/')),
        None => format!("https://{host}"),
    }
}

/// RFC 3986-ish resolution for the index's `url` field: absolute URLs pass
/// through, path-absolute URLs resolve against the origin (the host root),
/// relative ones against the index directory.
fn join_url(origin: &str, index_url: &str, reference: &str) -> String {
    if reference.contains("://") {
        return reference.to_string();
    }
    if let Some(rest) = reference.strip_prefix('/') {
        return format!("{origin}/{rest}");
    }
    match index_url.rfind('/') {
        Some(i) => format!("{}/{}", &index_url[..i], reference),
        None => reference.to_string(),
    }
}

fn fetch_url(url: &str) -> Result<Vec<u8>> {
    if let Some(path) = url.strip_prefix("file://") {
        // file URLs are for tests and air-gapped mirrors; on Windows the path
        // keeps its drive prefix after the leading slash.
        let path = if path.len() > 2 && path.as_bytes()[0] == b'/' && path.as_bytes()[2] == b':' {
            &path[1..]
        } else {
            path
        };
        return fs::read(path)
            .map_err(|e| SkillError::new("E_IMPORT_NOT_FOUND", format!("{url}: {e}")));
    }
    let response = ureq::get(url)
        .call()
        .map_err(|e| SkillError::new("E_IMPORT_NOT_FOUND", format!("{url}: {e}")))?;
    let mut bytes = Vec::new();
    response
        .into_reader()
        .read_to_end(&mut bytes)
        .map_err(|e| SkillError::new("E_FS_ERROR", format!("{url}: {e}")))?;
    Ok(bytes)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn digest_hex(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

struct IndexEntry {
    name: String,
    kind: String,
    url: String,
    digest: String,
}

fn fetch_index(origin: &str) -> Result<(String, Vec<IndexEntry>)> {
    let index_url = format!("{origin}{INDEX_PATH}");
    let bytes = fetch_url(&index_url)?;
    let doc: Value = serde_json::from_slice(&bytes)
        .map_err(|e| SkillError::new("E_IMPORT_NOT_FOUND", format!("{index_url}: {e}")))?;
    let mut entries = Vec::new();
    if let Some(skills) = doc.get("skills").and_then(Value::as_array) {
        for entry in skills {
            let field = |key: &str| entry.get(key).and_then(Value::as_str);
            if let (Some(name), Some(kind), Some(url), Some(digest)) =
                (field("name"), field("type"), field("url"), field("digest"))
            {
                entries.push(IndexEntry {
                    name: name.to_string(),
                    kind: kind.to_string(),
                    url: url.to_string(),
                    digest: digest.to_string(),
                });
            }
        }
    }
    Ok((index_url, entries))
}

fn cache_dir(root: &Path, host: &str, name: &str, digest: &str) -> PathBuf {
    root.join(".skillbuild-cache")
        .join("wellknown")
        .join(host)
        .join(name)
        .join(digest)
}

/// Resolve a `wellknown:` reference to a cached skill directory.
pub fn resolve(reference: &str, options: &CompileOptions) -> Result<ResolvedSource> {
    let wk = parse(reference)?;
    let identity = wk.identity();
    let locked = options
        .lockfile
        .as_ref()
        .and_then(|lock| lock.sources.get(&identity));
    if options.frozen && locked.is_none() {
        return Err(SkillError::new(
            "E_LOCKFILE_OUTDATED",
            format!("{identity}: not in the lockfile"),
        ));
    }
    let locked_digest = locked.and_then(|entry| entry.commit.clone());
    if let (Some(pin), Some(locked)) = (&wk.digest, &locked_digest) {
        if pin != locked {
            return Err(SkillError::new(
                "E_LOCKFILE_OUTDATED",
                format!("{identity}: pinned {pin}, locked {locked}"),
            ));
        }
    }
    let wanted = wk.digest.clone().or(locked_digest);

    // A digest-addressed artifact in the cache is exact: no network at all.
    if let Some(digest) = &wanted {
        let dir = cache_dir(&options.workspace_root, &wk.host, &wk.name, digest);
        if dir.join("SKILL.md").is_file() {
            return Ok(ResolvedSource {
                dir,
                identity,
                commit: Some(digest.clone()),
                version: None,
            });
        }
        if options.offline {
            return Err(SkillError::new(
                "E_OFFLINE",
                format!("{identity}: {digest} is not in the cache"),
            ));
        }
    } else if options.offline {
        return Err(SkillError::new(
            "E_OFFLINE",
            format!("{identity}: not in the cache and no lockfile pin"),
        ));
    }

    let origin = origin(&wk.host, options.wellknown_base.as_deref());
    let (index_url, entries) = fetch_index(&origin)?;
    let entry = entries
        .iter()
        .find(|entry| entry.name == wk.name)
        .ok_or_else(|| {
            SkillError::new(
                "E_IMPORT_NOT_FOUND",
                format!("{}: no skill named {:?}", wk.host, wk.name),
            )
        })?;
    let expected = entry
        .digest
        .strip_prefix("sha256:")
        .unwrap_or(&entry.digest)
        .to_ascii_lowercase();
    if expected.len() != 64 || !is_hex(&expected) {
        return Err(SkillError::new(
            "E_IMPORT_NOT_FOUND",
            format!("{}: invalid digest {:?}", wk.name, entry.digest),
        ));
    }
    if let Some(wanted) = &wanted {
        if wanted != &expected {
            return Err(SkillError::new(
                "E_LOCKFILE_OUTDATED",
                format!("{identity}: locked {wanted}, index now serves {expected}"),
            ));
        }
    }
    let dir = cache_dir(&options.workspace_root, &wk.host, &wk.name, &expected);
    if dir.join("SKILL.md").is_file() {
        return Ok(ResolvedSource {
            dir,
            identity,
            commit: Some(expected),
            version: None,
        });
    }

    let artifact_url = join_url(&origin, &index_url, &entry.url);
    let bytes = fetch_url(&artifact_url)?;
    let actual = digest_hex(&bytes);
    if actual != expected {
        return Err(SkillError::new(
            "E_INTEGRITY_MISMATCH",
            format!("{artifact_url}: digest {actual}, index says {expected}"),
        ));
    }
    match entry.kind.as_str() {
        "skill-md" => write_artifact(&dir, &bytes)?,
        "archive" => extract_archive(&dir, &bytes)?,
        other => {
            return Err(SkillError::new(
                "E_REF_UNSUPPORTED",
                format!("{}: artifact type {other:?}", wk.name),
            ))
        }
    }
    Ok(ResolvedSource {
        dir,
        identity,
        commit: Some(actual),
        version: None,
    })
}

/// Staging directory next to the final cache entry, so installs are atomic.
fn staging(dir: &Path) -> Result<PathBuf> {
    let parent = dir.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let tmp = crate::compiler::staging_path(parent);
    if tmp.exists() {
        fs::remove_dir_all(&tmp)?;
    }
    fs::create_dir_all(&tmp)?;
    Ok(tmp)
}

fn install(tmp: &Path, dir: &Path) -> Result<()> {
    if dir.exists() {
        fs::remove_dir_all(dir)?;
    }
    fs::rename(tmp, dir)?;
    Ok(())
}

fn write_artifact(dir: &Path, bytes: &[u8]) -> Result<()> {
    let tmp = staging(dir)?;
    fs::write(tmp.join("SKILL.md"), bytes)?;
    install(&tmp, dir)
}

/// Extraction limits, aligned with SEP-2640's per-skill thresholds.
const MAX_ARCHIVE_FILES: usize = 512;
const MAX_ARCHIVE_BYTES: u64 = 16 * 1024 * 1024;

/// A relative, non-escaping archive path.
fn safe_relative(path: &Path) -> Result<PathBuf> {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::Normal(part) => out.push(part),
            _ => {
                return Err(SkillError::new(
                    "E_PATH_ESCAPE",
                    format!("archive entry escapes its root: {}", path.display()),
                ))
            }
        }
    }
    if out.as_os_str().is_empty() {
        return Err(SkillError::new(
            "E_PATH_ESCAPE",
            "archive entry has an empty path",
        ));
    }
    Ok(out)
}

fn limit(file_count: usize, total: u64) -> Result<()> {
    if file_count > MAX_ARCHIVE_FILES || total > MAX_ARCHIVE_BYTES {
        return Err(SkillError::new(
            "E_LIMIT_EXCEEDED",
            format!("archive exceeds {MAX_ARCHIVE_FILES} files or {MAX_ARCHIVE_BYTES} bytes"),
        ));
    }
    Ok(())
}

fn extract_zip(dest: &Path, bytes: &[u8]) -> Result<()> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes))
        .map_err(|e| SkillError::new("E_REF_UNSUPPORTED", format!("zip: {e}")))?;
    let mut count = 0usize;
    let mut total = 0u64;
    for i in 0..archive.len() {
        let entry = archive
            .by_index(i)
            .map_err(|e| SkillError::new("E_REF_UNSUPPORTED", format!("zip: {e}")))?;
        let name = entry.name().to_string();
        // Backslashes are separators on Windows only; reject for determinism.
        if name.contains('\\') {
            return Err(SkillError::new(
                "E_PATH_ESCAPE",
                format!("zip entry uses a backslash: {name}"),
            ));
        }
        let path = safe_relative(Path::new(&name))?;
        if entry.is_dir() {
            fs::create_dir_all(dest.join(&path))?;
            continue;
        }
        if entry.unix_mode().map(|m| m & 0o170000 == 0o120000) == Some(true) {
            return Err(SkillError::new(
                "E_UNSUPPORTED_FILE",
                format!("symlink in archive: {name}"),
            ));
        }
        count += 1;
        limit(count, total)?;
        let out = dest.join(&path);
        if let Some(parent) = out.parent() {
            fs::create_dir_all(parent)?;
        }
        // The header can lie about the uncompressed size, so cap the copy.
        let allowed = MAX_ARCHIVE_BYTES.saturating_sub(total) + 1;
        let mut file = fs::File::create(&out)?;
        let written = std::io::copy(&mut entry.take(allowed), &mut file)?;
        total += written;
        limit(count, total)?;
    }
    Ok(())
}

fn extract_tar_gz(dest: &Path, bytes: &[u8]) -> Result<()> {
    let decoder = flate2::read::GzDecoder::new(bytes);
    let mut archive = tar::Archive::new(decoder);
    let mut count = 0usize;
    let mut total = 0u64;
    for entry in archive
        .entries()
        .map_err(|e| SkillError::new("E_REF_UNSUPPORTED", format!("tar: {e}")))?
    {
        let mut entry =
            entry.map_err(|e| SkillError::new("E_REF_UNSUPPORTED", format!("tar: {e}")))?;
        let kind = entry.header().entry_type();
        if kind.is_dir() {
            continue;
        }
        if !kind.is_file() {
            return Err(SkillError::new(
                "E_UNSUPPORTED_FILE",
                format!(
                    "archive entry {:?} is not a regular file",
                    entry
                        .path()
                        .map(|p| p.display().to_string())
                        .unwrap_or_default()
                ),
            ));
        }
        let path = entry
            .path()
            .map_err(|e| SkillError::new("E_REF_UNSUPPORTED", format!("tar: {e}")))?;
        let path = safe_relative(&path)?;
        count += 1;
        total += entry.size();
        limit(count, total)?;
        let out = dest.join(&path);
        if let Some(parent) = out.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut file = fs::File::create(&out)?;
        std::io::copy(&mut entry, &mut file)?;
    }
    Ok(())
}

fn extract_archive(dir: &Path, bytes: &[u8]) -> Result<()> {
    let tmp = staging(dir)?;
    let result = if bytes.starts_with(&[0x50, 0x4b, 0x03, 0x04]) {
        extract_zip(&tmp, bytes)
    } else if bytes.starts_with(&[0x1f, 0x8b]) {
        extract_tar_gz(&tmp, bytes)
    } else {
        Err(SkillError::new(
            "E_REF_UNSUPPORTED",
            "archive is neither zip nor tar.gz",
        ))
    };
    let result = result.and_then(|()| {
        if tmp.join("SKILL.md").is_file() {
            Ok(())
        } else {
            Err(SkillError::new(
                "E_IMPORT_NOT_FOUND",
                "archive has no SKILL.md at its root",
            ))
        }
    });
    if let Err(e) = result {
        let _ = fs::remove_dir_all(&tmp);
        return Err(e);
    }
    install(&tmp, dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_references() {
        let r = parse("wellknown:Example.COM//code-review").unwrap();
        assert_eq!(r.host, "example.com");
        assert_eq!(r.name, "code-review");
        assert!(r.digest.is_none());
        assert_eq!(r.identity(), "wellknown:example.com//code-review");

        let pin = "a".repeat(64);
        let pinned = parse(&format!("wellknown:example.com//x@sha:{pin}")).unwrap();
        assert_eq!(pinned.digest.unwrap(), pin);

        assert!(parse("wellknown:example.com/x").is_err());
        assert!(parse("wellknown:example.com//Bad_Name").is_err());
        assert!(parse("wellknown:example.com//x@sha:abc").is_err());
        assert!(parse("git:example.com/x//y@1.0").is_err());
    }

    #[test]
    fn joins_index_urls() {
        let index = "https://example.com/.well-known/agent-skills/index.json";
        assert_eq!(
            join_url("https://example.com", index, "/a/SKILL.md"),
            "https://example.com/a/SKILL.md"
        );
        assert_eq!(
            join_url("https://example.com", index, "a/SKILL.md"),
            "https://example.com/.well-known/agent-skills/a/SKILL.md"
        );
        assert_eq!(
            join_url(
                "https://example.com",
                index,
                "https://cdn.example.com/a/SKILL.md"
            ),
            "https://cdn.example.com/a/SKILL.md"
        );
        assert_eq!(
            join_url(
                "file:///C:/r/example.com",
                "file:///C:/r/example.com/.well-known/agent-skills/index.json",
                "/.well-known/agent-skills/a/SKILL.md"
            ),
            "file:///C:/r/example.com/.well-known/agent-skills/a/SKILL.md"
        );
    }
}
