//! AOT interface flattening for wrapper skills (SPEC.md Section 9.7).
//!
//! Resolves an import's params schema once, at authoring time, and emits the
//! merged parent schema plus the binding block the author pastes into the
//! manifest. The runtime never merges schemas.

use std::path::Path;

use serde_json::{json, Map, Value};

use crate::compiler::{resolve_import, CompileOptions};
use crate::error::{Result, SkillError};
use crate::manifest::load_skill;
use crate::params;

#[derive(Default)]
pub struct WrapOptions {
    /// Child params to expose; `None` exposes all.
    pub include: Option<Vec<String>>,
    /// Child params to hide.
    pub exclude: Vec<String>,
    /// child name -> parent name.
    pub rename: Map<String, Value>,
}

pub struct Wrapped {
    pub params: Value,
    pub import_params: Value,
    /// Non-fatal interface hazards found while flattening.
    pub warnings: Vec<String>,
}

pub fn wrap_import(
    skill_dir: &Path,
    alias: &str,
    options: &CompileOptions,
    wrap: &WrapOptions,
) -> Result<Wrapped> {
    let parent = load_skill(skill_dir)?;
    let import = parent.imports.get(alias).ok_or_else(|| {
        SkillError::new(
            "E_IMPORT_NOT_FOUND",
            format!("no import {alias:?} in {}", skill_dir.display()),
        )
    })?;
    let source = resolve_import(&import.reference, skill_dir, options)?;
    let child = load_skill(&source.dir)?;
    let child_schema = child.params.as_ref().ok_or_else(|| {
        SkillError::new(
            "E_PARAM_INVALID",
            format!("import {alias:?} declares no params"),
        )
    })?;

    let child_props = child_schema
        .get("properties")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let child_required: Vec<String> = child_schema
        .get("required")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();

    let parent_schema = parent
        .params
        .clone()
        .unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
    let parent_props = parent_schema
        .get("properties")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let bound = import.params.as_ref().and_then(Value::as_object);

    let mut merged_props = Map::new();
    let mut bindings = Map::new();
    let mut required: Vec<String> = parent_schema
        .get("required")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();

    for (name, schema) in &child_props {
        let hidden = wrap.exclude.contains(name);
        let not_included = wrap
            .include
            .as_ref()
            .map(|include| !include.contains(name))
            .unwrap_or(false);
        if hidden || not_included {
            if child_required.contains(name)
                && !bound.map(|m| m.contains_key(name)).unwrap_or(false)
            {
                return Err(SkillError::new(
                    "E_PARAM_INVALID",
                    format!("cannot hide required child param {name:?}; bind it explicitly"),
                ));
            }
            continue;
        }
        let target = wrap
            .rename
            .get(name)
            .and_then(Value::as_str)
            .unwrap_or(name)
            .to_string();
        if merged_props.contains_key(&target) {
            return Err(SkillError::new(
                "E_MANIFEST_INVALID",
                format!("two child params map to {target:?}"),
            ));
        }
        merged_props.insert(target.clone(), schema.clone());
        if !bound.map(|m| m.contains_key(name)).unwrap_or(false) {
            bindings.insert(
                name.clone(),
                Value::String(format!("{{{{ params.{target} }}}}")),
            );
        }
        if child_required.contains(name) {
            required.push(target);
        }
    }

    // The wrapper's own definitions win.
    let mut warnings = Vec::new();
    for (name, schema) in parent_props {
        if let Some(existing) = merged_props.get(&name) {
            if params::schemas_conflict(existing, &schema) {
                warnings.push(format!(
                    "W_PARAM_SHADOW: wrapper param {name:?} overrides the import's param of the same name with a different schema"
                ));
            }
        }
        merged_props.insert(name, schema);
    }

    required.sort();
    required.dedup();
    let mut kept = Vec::new();
    for name in required {
        match merged_props.get(&name) {
            // A wrapper-provided default satisfies a required param.
            Some(schema) if schema.get("default").is_some() => {}
            Some(_) => kept.push(name),
            None => {
                return Err(SkillError::new(
                    "E_MANIFEST_INVALID",
                    format!("required param {name:?} has no matching property"),
                ))
            }
        }
    }
    let required = kept;

    let mut merged = Map::new();
    merged.insert("type".to_string(), json!("object"));
    merged.insert("properties".to_string(), Value::Object(merged_props));
    if !required.is_empty() {
        merged.insert("required".to_string(), json!(required));
    }
    if let Some(additional) = parent_schema
        .get("additionalProperties")
        .cloned()
        .or_else(|| child_schema.get("additionalProperties").cloned())
    {
        merged.insert("additionalProperties".to_string(), additional);
    }

    Ok(Wrapped {
        params: Value::Object(merged),
        import_params: Value::Object(bindings),
        warnings,
    })
}
