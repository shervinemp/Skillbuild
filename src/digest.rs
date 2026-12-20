//! Canonical directory digest (spec Section 9.6).

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use base64::Engine;
use sha2::{Digest, Sha256};
use unicode_normalization::UnicodeNormalization;

use crate::error::{Result, SkillError};

fn err(code: &'static str, message: impl Into<String>) -> SkillError {
    SkillError::new(code, message)
}

fn nfc(s: &str) -> String {
    s.nfc().collect()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[derive(Debug)]
enum Entry {
    File { rel: String, content: Vec<u8> },
    Link { rel: String, target: String },
}

impl Entry {
    fn rel(&self) -> &str {
        match self {
            Entry::File { rel, .. } | Entry::Link { rel, .. } => rel,
        }
    }
}

fn relative_posix(path: &Path, root: &Path) -> Result<String> {
    let rel = path.strip_prefix(root).map_err(|_| {
        err(
            "E_PATH_ESCAPE",
            format!("{} escapes the workspace root", path.display()),
        )
    })?;
    let mut parts = Vec::new();
    for comp in rel.components() {
        match comp {
            std::path::Component::Normal(c) => parts.push(nfc(&c.to_string_lossy())),
            _ => {
                return Err(err(
                    "E_PATH_ESCAPE",
                    format!("unsupported path component in {}", path.display()),
                ))
            }
        }
    }
    Ok(parts.join("/"))
}

fn collect(dir: &Path, root: &Path, ignores: &[String], out: &mut Vec<Entry>) -> Result<()> {
    let mut children: Vec<PathBuf> = fs::read_dir(dir)
        .map_err(|e| err("E_FS_ERROR", format!("{}: {e}", dir.display())))?
        .map(|entry| entry.map(|e| e.path()))
        .collect::<std::io::Result<Vec<_>>>()
        .map_err(|e| err("E_FS_ERROR", e.to_string()))?;
    children.sort();
    for path in children {
        let meta = fs::symlink_metadata(&path).map_err(|e| err("E_FS_ERROR", e.to_string()))?;
        let ft = meta.file_type();
        let rel = relative_posix(&path, root)?;
        if rel.split('/').any(|segment| segment == ".git") {
            continue;
        }
        if is_ignored(&rel, ignores) {
            continue;
        }
        if ft.is_symlink() {
            let target = fs::read_link(&path).map_err(|e| err("E_FS_ERROR", e.to_string()))?;
            // Links are recorded, never followed - but a target escaping the
            // root is rejected rather than blessed by the digest (Section 9.6).
            let parent = path
                .parent()
                .unwrap_or(root)
                .canonicalize()
                .map_err(|e| err("E_FS_ERROR", e.to_string()))?;
            if !normalize(&parent.join(&target)).starts_with(root) {
                return Err(err(
                    "E_PATH_ESCAPE",
                    format!("symlink {rel} escapes the root: {}", target.display()),
                ));
            }
            out.push(Entry::Link {
                rel,
                target: nfc(&target.to_string_lossy()),
            });
        } else if ft.is_dir() {
            collect(&path, root, ignores, out)?;
        } else if ft.is_file() {
            let content = fs::read(&path).map_err(|e| err("E_FS_ERROR", e.to_string()))?;
            out.push(Entry::File { rel, content });
        } else {
            return Err(err(
                "E_UNSUPPORTED_FILE",
                format!("unsupported file type: {rel}"),
            ));
        }
    }
    Ok(())
}

/// Lexical `..` folding, for checking a link target without following it.
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn load_ignores(root: &Path) -> Vec<String> {
    match fs::read_to_string(root.join(".skillbuildignore")) {
        Ok(text) => text
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .map(str::to_string)
            .collect(),
        Err(_) => Vec::new(),
    }
}

fn is_ignored(rel: &str, patterns: &[String]) -> bool {
    patterns.iter().any(|pattern| {
        if pattern.contains('/') {
            glob_match(pattern, rel)
        } else {
            rel.split('/').any(|segment| glob_match(pattern, segment))
        }
    })
}

/// Minimal glob: `*` and `?` only (no `**`, no character classes).
fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0, 0);
    let (mut star, mut mark) = (None, 0);
    while ti < t.len() {
        match p.get(pi) {
            Some('*') => {
                star = Some(pi);
                mark = ti;
                pi += 1;
            }
            Some('?') => {
                pi += 1;
                ti += 1;
            }
            Some(c) if *c == t[ti] => {
                pi += 1;
                ti += 1;
            }
            _ => match star {
                Some(s) => {
                    pi = s + 1;
                    mark += 1;
                    ti = mark;
                }
                None => return false,
            },
        }
    }
    while p.get(pi) == Some(&'*') {
        pi += 1;
    }
    pi == p.len()
}

/// SHA-256 directory digest in SRI form (`sha256-<base64>`).
pub fn dir_digest(root: &Path) -> Result<String> {
    let root = root
        .canonicalize()
        .map_err(|e| err("E_FS_ERROR", format!("{}: {e}", root.display())))?;
    let ignores = load_ignores(&root);
    let mut entries = Vec::new();
    collect(&root, &root, &ignores, &mut entries)?;
    entries.sort_by(|a, b| a.rel().as_bytes().cmp(b.rel().as_bytes()));

    let mut seen: HashMap<String, String> = HashMap::new();
    for entry in &entries {
        let rel = entry.rel();
        let folded = rel.to_lowercase();
        match seen.get(&folded) {
            Some(previous) if previous != rel => {
                return Err(err(
                    "E_FILENAME_COLLISION",
                    format!("{previous:?} collides with {rel:?} case-insensitively"),
                ))
            }
            Some(_) => {}
            None => {
                seen.insert(folded, rel.to_string());
            }
        }
    }

    let mut hasher = Sha256::new();
    hasher.update(b"skillbuild-dir-v1\n");
    for entry in &entries {
        let mut record = Sha256::new();
        match entry {
            Entry::File { rel, content } => {
                record.update(rel.as_bytes());
                record.update([0u8]);
                record.update(content.len().to_string().as_bytes());
                record.update([0u8]);
                let mut content_hash = Sha256::new();
                content_hash.update(content);
                record.update(hex(&content_hash.finalize()).as_bytes());
            }
            Entry::Link { rel, target } => {
                record.update(rel.as_bytes());
                record.update([0u8]);
                record.update(b"L");
                record.update(target.as_bytes());
            }
        }
        let mut encoded = hex(&record.finalize());
        encoded.push('\n');
        hasher.update(encoded.as_bytes());
    }
    Ok(format!(
        "sha256-{}",
        base64::engine::general_purpose::STANDARD.encode(hasher.finalize())
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn write(path: &Path, content: &[u8]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut file = fs::File::create(path).unwrap();
        file.write_all(content).unwrap();
    }

    #[test]
    fn crlf_and_lf_differ_at_digest_level_but_are_stable() {
        // The digest is over bytes; canonicalization happens before hashing in the
        // compiler. Here we only assert stability and sensitivity.
        let base = std::env::temp_dir().join(format!("skills-digest-{}", std::process::id()));
        let dir = base.join("a");
        write(&dir.join("SKILL.md"), b"hello\n");
        let first = dir_digest(&dir).unwrap();
        let second = dir_digest(&dir).unwrap();
        assert_eq!(first, second);
        write(&dir.join("SKILL.md"), b"hello\r\n");
        let changed = dir_digest(&dir).unwrap();
        assert_ne!(first, changed);
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn git_dir_is_excluded() {
        let base = std::env::temp_dir().join(format!("skills-digest-git-{}", std::process::id()));
        let dir = base.join("skill");
        write(&dir.join("SKILL.md"), b"x");
        let before = dir_digest(&dir).unwrap();
        write(&dir.join(".git/config"), b"ignored");
        assert_eq!(before, dir_digest(&dir).unwrap());
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn glob() {
        assert!(glob_match("*.md", "SKILL.md"));
        assert!(glob_match("references/*.md", "references/a.md"));
        assert!(!glob_match("*.md", "scripts/a.py"));
    }
}

#[cfg(unix)]
#[test]
fn escaping_symlink_is_rejected() {
    use std::os::unix::fs::symlink;
    let base = std::env::temp_dir().join(format!("skills-digest-link-{}", std::process::id()));
    let dir = base.join("skill");
    write(&dir.join("SKILL.md"), b"x");
    symlink(base.join("outside"), dir.join("escape")).unwrap();
    let err = dir_digest(&dir).unwrap_err();
    assert_eq!(err.code, "E_PATH_ESCAPE");
    fs::remove_dir_all(&base).unwrap();
}
