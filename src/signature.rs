//! Ed25519 signatures for registry manifests (SPEC.md Section 10.5).
//!
//! A signature is detached: `skillbuild.sig` holds
//! `{"keyId": "...", "signature": "<base64>"}`. The signed message is the
//! canonical manifest text (UTF-8, NFC, LF, one trailing newline) followed by
//! the compact canonical JSON of the lockfile entry.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use base64::Engine;
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use unicode_normalization::UnicodeNormalization;

use crate::error::{Result, SkillError};

pub const SIGNATURE_FILE: &str = "skillbuild.sig";
pub const KEYS_FILE: &str = "skillbuild.keys.json";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SignatureFile {
    #[serde(rename = "keyId")]
    pub key_id: String,
    pub signature: String,
}

fn invalid(message: impl Into<String>) -> SkillError {
    SkillError::new("E_SIGNATURE_INVALID", message)
}

fn canonical_text(text: &str) -> String {
    let normalized: String = text.nfc().collect();
    let lf = normalized.replace("\r\n", "\n").replace('\r', "\n");
    format!("{}\n", lf.trim_end())
}

pub fn canonical_message(manifest_text: &str, lock_entry: &Value) -> Vec<u8> {
    let mut message = canonical_text(manifest_text);
    message.push_str(&serde_json::to_string(lock_entry).unwrap_or_default());
    message.into_bytes()
}

pub fn sign(manifest_text: &str, lock_entry: &Value, key: &SigningKey) -> String {
    base64::engine::general_purpose::STANDARD.encode(
        key.sign(&canonical_message(manifest_text, lock_entry))
            .to_bytes(),
    )
}

pub fn verify(
    manifest_text: &str,
    lock_entry: &Value,
    signature_b64: &str,
    public_key_b64: &str,
) -> Result<()> {
    let engine = base64::engine::general_purpose::STANDARD;
    let key_bytes = engine
        .decode(public_key_b64)
        .map_err(|e| invalid(format!("bad public key encoding: {e}")))?;
    let key_array: [u8; 32] = key_bytes
        .try_into()
        .map_err(|_| invalid("public key must be 32 bytes"))?;
    let verifying = VerifyingKey::from_bytes(&key_array)
        .map_err(|e| invalid(format!("bad public key: {e}")))?;
    let sig_bytes = engine
        .decode(signature_b64)
        .map_err(|e| invalid(format!("bad signature encoding: {e}")))?;
    let signature =
        Signature::from_slice(&sig_bytes).map_err(|e| invalid(format!("bad signature: {e}")))?;
    verifying
        .verify(&canonical_message(manifest_text, lock_entry), &signature)
        .map_err(|_| invalid("signature does not verify"))
}

pub fn load_signature(dir: &Path) -> Result<Option<SignatureFile>> {
    let path = dir.join(SIGNATURE_FILE);
    if !path.is_file() {
        return Ok(None);
    }
    let text = fs::read_to_string(&path)?;
    let parsed: SignatureFile =
        serde_json::from_str(&text).map_err(|e| invalid(format!("{}: {e}", path.display())))?;
    Ok(Some(parsed))
}

/// Strict-mode policy: every non-workspace source must carry a signature.
/// Workspace (`path:`) skills are exempt - local content is verified by
/// digest, not signature (SPEC Section 10.5).
pub fn require_signature(identity: &str, signature: Option<&SignatureFile>) -> Result<()> {
    if signature.is_none() && !identity.starts_with("path:") {
        return Err(SkillError::new(
            "E_SIGNATURE_REQUIRED",
            format!("{identity}: unsigned source (signatures are required)"),
        ));
    }
    Ok(())
}

/// Key set from `skillbuild.keys.json`: `{"keys": {"<keyId>": "<base64 public key>"}}`.
pub fn load_keys(root: &Path) -> Result<BTreeMap<String, String>> {
    let path = root.join(KEYS_FILE);
    if !path.is_file() {
        return Ok(BTreeMap::new());
    }
    let text = fs::read_to_string(&path)?;
    let value: Value = serde_json::from_str(&text)?;
    let mut keys = BTreeMap::new();
    if let Some(map) = value.get("keys").and_then(Value::as_object) {
        for (id, key) in map {
            if let Some(key) = key.as_str() {
                keys.insert(id.clone(), key.to_string());
            }
        }
    }
    Ok(keys)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn required_signatures_exempt_workspace_sources() {
        let sig = SignatureFile {
            key_id: "k".to_string(),
            signature: "s".to_string(),
        };
        assert!(require_signature("git:github.com/acme/skills//x", Some(&sig)).is_ok());
        assert!(require_signature("path:shared/x", None).is_ok());
        let err = require_signature("git:github.com/acme/skills//x", None).unwrap_err();
        assert_eq!(err.code, "E_SIGNATURE_REQUIRED");
    }
}
