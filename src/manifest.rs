//! Loading SKILL.md (+ optional skillbuild.yaml) into a `Skill`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::error::{Result, SkillError};

#[derive(Clone, Debug)]
pub struct Import {
    pub reference: String,
    pub mode: String,
    pub params: Option<Value>,
    pub forward: Option<Value>,
    pub precedence: Option<String>,
}

#[derive(Clone, Debug)]
#[allow(dead_code)] // loaded for upcoming lint/trust checks
pub struct Skill {
    pub dir: PathBuf,
    pub name: String,
    pub description: String,
    pub version: String,
    pub format: Option<String>,
    pub ctx_req: Option<String>,
    pub ctx_fallback: String,
    pub params: Option<Value>,
    pub imports: BTreeMap<String, Import>,
    pub precedence: String,
    pub strict_trust: bool,
    pub template: String,
    /// `SKILL.md` frontmatter exactly as written (normalized line endings).
    pub frontmatter: String,
    pub is_v2: bool,
    pub allowed_tools: Vec<String>,
}

pub(crate) fn yaml_json(text: &str) -> Result<Value> {
    let yaml: serde_yaml_ng::Value = serde_yaml_ng::from_str(text)
        .map_err(|e| SkillError::new("E_YAML_UNSUPPORTED", e.to_string()))?;
    serde_json::to_value(yaml).map_err(|e| SkillError::new("E_MANIFEST_INVALID", e.to_string()))
}

pub(crate) fn split_frontmatter(text: &str) -> (String, String) {
    let t = text
        .trim_start_matches('\u{feff}')
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    if let Some(rest) = t.strip_prefix("---\n") {
        if let Some(end) = rest.find("\n---") {
            let front = rest[..end].to_string();
            let body = rest[end + 4..].trim_start_matches('\n').to_string();
            return (front, body);
        }
    }
    (String::new(), t)
}

fn required_str(manifest: &Value, key: &str) -> Result<String> {
    manifest
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| SkillError::at("E_MANIFEST_INVALID", key, "required manifest field missing"))
}

fn parse_imports(value: Option<&Value>) -> Result<BTreeMap<String, Import>> {
    let mut out = BTreeMap::new();
    let Some(Value::Object(map)) = value else {
        return Ok(out);
    };
    for (alias, import) in map {
        let Some(obj) = import.as_object() else {
            return Err(SkillError::at(
                "E_MANIFEST_INVALID",
                format!("imports.{alias}"),
                "import must be an object",
            ));
        };
        let reference = obj
            .get("ref")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                SkillError::at(
                    "E_MANIFEST_INVALID",
                    format!("imports.{alias}.ref"),
                    "import ref missing",
                )
            })?
            .to_string();
        let mode = obj
            .get("mode")
            .and_then(Value::as_str)
            .unwrap_or("inline")
            .to_string();
        if mode != "inline" && mode != "lazy" {
            return Err(SkillError::at(
                "E_MANIFEST_INVALID",
                format!("imports.{alias}.mode"),
                "mode must be inline or lazy",
            ));
        }
        let forward = obj.get("forward").cloned();
        if let Some(forward) = &forward {
            let ok = match forward {
                Value::Array(items) => items.iter().all(Value::is_string),
                Value::Object(map) => map.values().all(Value::is_string),
                _ => false,
            };
            if !ok {
                return Err(SkillError::at(
                    "E_MANIFEST_INVALID",
                    format!("imports.{alias}.forward"),
                    "forward must be an array of names or a mapping of child name to parent name",
                ));
            }
        }
        out.insert(
            alias.clone(),
            Import {
                reference,
                mode,
                params: obj.get("params").cloned(),
                forward,
                precedence: obj
                    .get("precedence")
                    .and_then(Value::as_str)
                    .map(str::to_string),
            },
        );
    }
    Ok(out)
}

pub fn load_skill(dir: &Path) -> Result<Skill> {
    let md_path = dir.join("SKILL.md");
    let md = fs::read_to_string(&md_path)
        .map_err(|e| SkillError::new("E_SKILL_NOT_FOUND", format!("{}: {e}", md_path.display())))?;
    let (front, body) = split_frontmatter(&md);
    let fm = if front.trim().is_empty() {
        Value::Object(Default::default())
    } else {
        yaml_json(&front)?
    };
    let name = fm
        .get("name")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| {
            dir.file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default()
        });
    let description = fm
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let allowed_tools = fm
        .get("allowed-tools")
        .and_then(Value::as_str)
        .map(|s| {
            s.split(|c: char| c == ',' || c.is_whitespace())
                .filter(|x| !x.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();

    let v2_path = dir.join("skillbuild.yaml");
    if v2_path.is_file() {
        let manifest = yaml_json(&fs::read_to_string(&v2_path)?)?;
        let name = required_str(&manifest, "name")?;
        let description = required_str(&manifest, "description")?;
        let version = required_str(&manifest, "version")?;
        let format = required_str(&manifest, "format")?;
        let template_path = dir.join("SKILL.tmpl.md");
        let template = if template_path.is_file() {
            fs::read_to_string(&template_path)?
        } else {
            body
        };
        return Ok(Skill {
            dir: dir.to_path_buf(),
            name,
            description,
            version,
            format: Some(format),
            ctx_req: manifest
                .get("ctx")
                .and_then(Value::as_str)
                .map(str::to_string),
            ctx_fallback: manifest
                .get("ctxFallback")
                .and_then(Value::as_str)
                .unwrap_or("error")
                .to_string(),
            params: manifest.get("params").cloned(),
            imports: parse_imports(manifest.get("imports"))?,
            precedence: manifest
                .get("precedence")
                .and_then(Value::as_str)
                .unwrap_or("root-first")
                .to_string(),
            strict_trust: manifest
                .get("strictTrust")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            template,
            frontmatter: front,
            is_v2: true,
            allowed_tools,
        });
    }

    Ok(Skill {
        dir: dir.to_path_buf(),
        name,
        description,
        version: "0.0.0".to_string(),
        format: None,
        ctx_req: None,
        ctx_fallback: "error".to_string(),
        params: None,
        imports: BTreeMap::new(),
        precedence: "root-first".to_string(),
        strict_trust: false,
        template: body,
        frontmatter: front,
        is_v2: false,
        allowed_tools,
    })
}

/// Directories containing `SKILL.md`, under `root`, sorted.
pub fn discover_skills(root: &Path) -> Result<Vec<PathBuf>> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
        if dir.join("SKILL.md").is_file() {
            out.push(dir.to_path_buf());
        }
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with('.') || name == "dist" || name == "target" {
                continue;
            }
            if entry.file_type()?.is_dir() {
                walk(&entry.path(), out)?;
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(root, &mut out)?;
    out.sort();
    Ok(out)
}
