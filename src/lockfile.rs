//! `skillbuild.lock.json` (lockfileVersion 2) load/save.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::{Result, SkillError};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Lockfile {
    #[serde(rename = "lockfileVersion")]
    pub lockfile_version: u32,
    pub sources: BTreeMap<String, LockedSource>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LockedSource {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    pub integrity: String,
}

pub fn load(path: &Path) -> Result<Option<Lockfile>> {
    if !path.is_file() {
        return Ok(None);
    }
    let text = fs::read_to_string(path)?;
    let lockfile: Lockfile = serde_json::from_str(&text)
        .map_err(|e| SkillError::new("E_LOCKFILE_INVALID", e.to_string()))?;
    // A v1 lockfile is keyed by range string, not source identity: treating it
    // as v2 would silently resolve the wrong things.
    if lockfile.lockfile_version != 2 {
        return Err(SkillError::new(
            "E_LOCKFILE_INVALID",
            format!(
                "{}: unsupported lockfileVersion {} (expected 2); regenerate with skillbuild lock",
                path.display(),
                lockfile.lockfile_version
            ),
        ));
    }
    Ok(Some(lockfile))
}

pub fn save(path: &Path, lockfile: &Lockfile) -> Result<()> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let text = serde_json::to_string_pretty(lockfile)
        .map_err(|e| SkillError::new("E_LOCKFILE_INVALID", e.to_string()))?;
    let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_extension(format!("json.tmp-{}-{unique}", std::process::id()));
    fs::write(&tmp, format!("{text}\n"))?;
    fs::rename(&tmp, path)?;
    Ok(())
}
