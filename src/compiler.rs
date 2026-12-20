//! Deterministic compiler pipeline (spec Sections 1-9).

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use unicode_normalization::UnicodeNormalization;

use crate::ctx::{resolve_ctx, ResolvedCtx};
use crate::digest::dir_digest;
use crate::error::{Result, SkillError};
use crate::lockfile::{LockedSource, Lockfile};
use crate::manifest::{discover_skills, load_skill, Skill};
use crate::params::{apply_defaults, check_schema, validate, validate_defaults};
use crate::template::render_template;

const MAX_IMPORTS: usize = 32;
const WARN_TOKENS: usize = 5_000;
const MAX_TOKENS: usize = 32_000;

#[derive(Clone)]
pub struct CompileOptions {
    pub workspace_root: PathBuf,
    pub lockfile: Option<Lockfile>,
    /// Require every import to resolve from the lockfile; a missing entry is
    /// `E_LOCKFILE_OUTDATED` instead of a fresh resolution.
    pub frozen: bool,
    /// Never touch the network: resolve from the lockfile and the cache only.
    /// A git source missing from the cache is `E_OFFLINE`.
    pub offline: bool,
    /// Inline every import so the output is self-contained. Unverified imports
    /// are still downgraded to lazy by the trust rules.
    pub bundle: bool,
    pub strict_trust: bool,
    pub max_depth: usize,
    /// Override for the git remote base URL (tests use a local file:// remote).
    pub git_base: Option<String>,
    /// Override for the `.well-known` origin base (tests use a local file:// tree).
    pub wellknown_base: Option<String>,
}

impl CompileOptions {
    pub fn new(workspace_root: PathBuf) -> Self {
        Self {
            workspace_root,
            lockfile: None,
            frozen: false,
            offline: false,
            bundle: false,
            strict_trust: false,
            max_depth: 3,
            git_base: None,
            wellknown_base: None,
        }
    }
}

#[derive(Debug)]
pub struct Compiled {
    pub markdown: String,
    pub provenance: Value,
    /// Lazy children emitted in the output, with where they resolved. A host
    /// serving this skill can use these to make `load_skill(name=...)` work
    /// for children that live outside the served workspace (git cache).
    pub lazy: Vec<LazyReference>,
}

/// A lazy import as the model should load it later: the child skill's name,
/// its resolved directory, and the version/params the hint carries.
#[derive(Clone, Debug)]
pub struct LazyReference {
    pub alias: String,
    pub name: String,
    pub dir: PathBuf,
    pub version: Option<String>,
    pub params: Value,
    /// Canonical source identity, matching a lockfile key.
    pub source: String,
}

/// A resolved import: where its files are, its canonical identity, and the
/// git commit when applicable.
#[derive(Clone, Debug)]
pub struct ResolvedSource {
    pub dir: PathBuf,
    pub identity: String,
    pub commit: Option<String>,
    /// Resolved tag version for git sources, None for path imports or non-tag refs.
    pub version: Option<String>,
}

pub fn relative_identity(path: &Path, root: &Path) -> String {
    let path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    match path.strip_prefix(&root) {
        Ok(rel) => rel
            .components()
            .filter_map(|c| match c {
                std::path::Component::Normal(n) => Some(n.to_string_lossy().to_string()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("/"),
        Err(_) => path.to_string_lossy().to_string(),
    }
}

fn canonicalize(text: &str) -> String {
    let normalized: String = text.nfc().collect();
    let lf = normalized.replace("\r\n", "\n").replace('\r', "\n");
    format!("{}\n", lf.trim_end())
}

fn sha256_hex(text: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(text.as_bytes());
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

// ------------------------------------------------------------------ references

struct GitRef {
    host: String,
    repo: String,
    skill_path: String,
    ref_spec: String,
}

fn valid_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '~'))
}

fn parse_git_ref(reference: &str) -> Result<GitRef> {
    let rest = reference.strip_prefix("git:").unwrap_or(reference);
    let (source, ref_spec) = rest.rsplit_once('@').ok_or_else(|| {
        SkillError::new(
            "E_REF_SYNTAX",
            format!("git reference needs @ref: {reference}"),
        )
    })?;
    let (repo_full, skill_path) = source.split_once("//").ok_or_else(|| {
        SkillError::new(
            "E_REF_SYNTAX",
            format!("git reference needs // before the skill path: {reference}"),
        )
    })?;
    let (host, repo) = repo_full.split_once('/').ok_or_else(|| {
        SkillError::new(
            "E_REF_SYNTAX",
            format!("git reference needs a host and repo: {reference}"),
        )
    })?;
    if !host.split('.').all(valid_segment) || !repo.split('/').all(valid_segment) {
        return Err(SkillError::new(
            "E_REF_SYNTAX",
            format!("invalid git reference: {reference}"),
        ));
    }
    let skill_path = skill_path.trim_matches('/');
    if !skill_path
        .split('/')
        .filter(|s| !s.is_empty())
        .all(valid_segment)
    {
        return Err(SkillError::new(
            "E_REF_SYNTAX",
            format!("invalid skill path: {reference}"),
        ));
    }
    if ref_spec.is_empty() {
        return Err(SkillError::new(
            "E_REF_SYNTAX",
            format!("empty ref: {reference}"),
        ));
    }
    Ok(GitRef {
        host: host.to_lowercase(),
        repo: repo.to_string(),
        skill_path: skill_path.to_string(),
        ref_spec: ref_spec.to_string(),
    })
}

// --------------------------------------------------------------------- git cli

fn run_git(dir: Option<&Path>, args: &[&str]) -> Result<Vec<u8>> {
    let mut command = Command::new("git");
    if let Some(dir) = dir {
        command.arg("-C").arg(dir);
    }
    let output = command
        .args(args)
        .output()
        .map_err(|e| SkillError::new("E_GIT_ERROR", format!("failed to run git: {e}")))?;
    if !output.status.success() {
        return Err(SkillError::new(
            "E_GIT_ERROR",
            format!(
                "git {} failed: {}",
                args.join(" "),
                String::from_utf8_lossy(&output.stderr).trim()
            ),
        ));
    }
    Ok(output.stdout)
}

fn run_git_text(dir: Option<&Path>, args: &[&str]) -> Result<String> {
    Ok(String::from_utf8_lossy(&run_git(dir, args)?).into_owned())
}

/// Process-unique staging path, so concurrent compiles never share a tmp dir.
pub(crate) fn staging_path(parent: &Path) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    parent.join(format!(
        ".tmp-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ))
}

/// A file path from a git tree, safe to join under the checkout directory.
/// Crafted trees can contain `..` or absolute entries; git itself refuses to
/// check them out, and we must too.
fn safe_checkout_path(path: &Path) -> Result<PathBuf> {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::Normal(part) => out.push(part),
            _ => {
                return Err(SkillError::new(
                    "E_PATH_ESCAPE",
                    format!("imported file escapes the checkout: {}", path.display()),
                ))
            }
        }
    }
    if out.as_os_str().is_empty() {
        return Err(SkillError::new(
            "E_PATH_ESCAPE",
            "imported file has an empty path",
        ));
    }
    Ok(out)
}

fn repo_cache_dir(root: &Path, git: &GitRef) -> PathBuf {
    let mut path = root.join(".skillbuild-cache").join("git").join(&git.host);
    for segment in git.repo.split('/') {
        path = path.join(segment);
    }
    path
}

fn remote_url(git: &GitRef, base: Option<&str>) -> String {
    match base {
        Some(base) => format!("{}/{}/{}", base.trim_end_matches('/'), git.host, git.repo),
        None => format!("https://{}/{}", git.host, git.repo),
    }
}

fn ensure_repo_cache(git: &GitRef, options: &CompileOptions) -> Result<PathBuf> {
    let cache = repo_cache_dir(&options.workspace_root, git);
    let url = remote_url(git, options.git_base.as_deref());
    if cache.join("HEAD").exists() {
        // Offline builds must not fetch: the pinned commit is already local.
        if !options.offline {
            run_git(
                Some(&cache),
                &["fetch", "--quiet", "--tags", "--prune", "origin"],
            )?;
        }
    } else {
        if options.offline {
            return Err(SkillError::new(
                "E_OFFLINE",
                format!(
                    "{}/{}: not in the cache and --offline forbids fetching",
                    git.host, git.repo
                ),
            ));
        }
        if let Some(parent) = cache.parent() {
            fs::create_dir_all(parent)?;
        }
        let cache_text = cache.to_string_lossy().to_string();
        run_git(None, &["clone", "--bare", "--quiet", &url, &cache_text])?;
    }
    Ok(cache)
}

fn parse_semver_tag(tag: &str) -> Option<(u64, u64, u64)> {
    let text = tag.strip_prefix('v').unwrap_or(tag);
    let core = text.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

fn satisfies(version: (u64, u64, u64), range: &str) -> bool {
    let range = range.trim();
    if range == "*" {
        return true;
    }
    if let Some(rest) = range.strip_prefix('^') {
        let Some(base) = parse_semver_tag(rest) else {
            return false;
        };
        return if base.0 > 0 {
            version >= base && version.0 == base.0
        } else if base.1 > 0 {
            version >= base && version.0 == 0 && version.1 == base.1
        } else {
            version >= base && version.0 == 0 && version.1 == 0 && version.2 == base.2
        };
    }
    if let Some(rest) = range.strip_prefix('~') {
        let Some(base) = parse_semver_tag(rest) else {
            return false;
        };
        return version >= base && version.0 == base.0 && version.1 == base.1;
    }
    match parse_semver_tag(range) {
        Some(base) => version == base,
        None => false,
    }
}

/// A locked entry is usable only if the declaration still accepts it: ranges
/// must contain the locked version, sha refs must prefix the locked commit,
/// and branch refs freeze to whatever was locked.
fn check_locked_ref(
    ref_spec: &str,
    version: Option<&str>,
    commit: &str,
    identity: &str,
) -> Result<()> {
    if ref_spec.strip_prefix("branch:").is_some() {
        return Ok(());
    }
    let sha = ref_spec.strip_prefix("sha:").unwrap_or(ref_spec);
    if (7..=40).contains(&sha.len()) && sha.chars().all(|c| c.is_ascii_hexdigit()) {
        if commit
            .to_ascii_lowercase()
            .starts_with(&sha.to_ascii_lowercase())
        {
            return Ok(());
        }
        return Err(SkillError::new(
            "E_LOCKFILE_OUTDATED",
            format!("{identity}: locked commit {commit} does not match {ref_spec}"),
        ));
    }
    let Some(version) = version else {
        return Err(SkillError::new(
            "E_LOCKFILE_OUTDATED",
            format!("{identity}: locked entry has no version for range {ref_spec}"),
        ));
    };
    let satisfied = parse_semver_tag(version)
        .map(|parsed| satisfies(parsed, ref_spec))
        .unwrap_or(false);
    if satisfied {
        Ok(())
    } else {
        Err(SkillError::new(
            "E_LOCKFILE_OUTDATED",
            format!("{identity}: locked version {version} does not satisfy {ref_spec}"),
        ))
    }
}

fn resolve_git_ref(cache: &Path, ref_spec: &str) -> Result<(Option<String>, String)> {
    if let Some(branch) = ref_spec.strip_prefix("branch:") {
        for candidate in [
            format!("refs/heads/{branch}"),
            format!("refs/remotes/origin/{branch}"),
        ] {
            let verify = format!("{candidate}^{{commit}}");
            if let Ok(out) = run_git_text(Some(cache), &["rev-parse", "--verify", &verify]) {
                return Ok((None, out.trim().to_string()));
            }
        }
        return Err(SkillError::new(
            "E_IMPORT_NOT_FOUND",
            format!("branch {branch:?} not found"),
        ));
    }
    let sha = ref_spec.strip_prefix("sha:").unwrap_or(ref_spec);
    if (7..=40).contains(&sha.len()) && sha.chars().all(|c| c.is_ascii_hexdigit()) {
        let verify = format!("{sha}^{{commit}}");
        let out = run_git_text(Some(cache), &["rev-parse", "--verify", &verify])?;
        return Ok((None, out.trim().to_string()));
    }
    let tags = run_git_text(Some(cache), &["tag", "-l"])?;
    let mut best: Option<((u64, u64, u64), String)> = None;
    for tag in tags.lines().map(str::trim).filter(|t| !t.is_empty()) {
        if let Some(version) = parse_semver_tag(tag) {
            if satisfies(version, ref_spec)
                && best.as_ref().map(|(b, _)| version > *b).unwrap_or(true)
            {
                best = Some((version, tag.to_string()));
            }
        }
    }
    let Some((version, tag)) = best else {
        return Err(SkillError::new(
            "E_IMPORT_VERSION_CONFLICT",
            format!("no tag satisfies {ref_spec:?}"),
        ));
    };
    let verify = format!("{tag}^{{commit}}");
    let out = run_git_text(Some(cache), &["rev-parse", "--verify", &verify])?;
    Ok((
        Some(format!("{}.{}.{}", version.0, version.1, version.2)),
        out.trim().to_string(),
    ))
}

fn checkout_skill(cache: &Path, commit: &str, skill_path: &str, root: &Path) -> Result<PathBuf> {
    let target = root
        .join(".skillbuild-cache")
        .join("checkout")
        .join(commit)
        .join(skill_path);
    if target.join("SKILL.md").is_file() {
        return Ok(target);
    }
    let listing = if skill_path.is_empty() {
        run_git_text(Some(cache), &["ls-tree", "-r", commit])?
    } else {
        run_git_text(Some(cache), &["ls-tree", "-r", commit, "--", skill_path])?
    };
    if listing.trim().is_empty() {
        return Err(SkillError::new(
            "E_IMPORT_NOT_FOUND",
            format!("{skill_path:?} not found at {commit}"),
        ));
    }
    let prefix = if skill_path.is_empty() {
        String::new()
    } else {
        format!("{skill_path}/")
    };
    let parent = target.parent().unwrap_or(root);
    fs::create_dir_all(parent)?;
    let tmp = staging_path(parent);
    if tmp.exists() {
        fs::remove_dir_all(&tmp)?;
    }
    for line in listing.lines().filter(|l| !l.trim().is_empty()) {
        let Some((meta, file)) = line.split_once('\t') else {
            continue;
        };
        let mode = meta.split_whitespace().next().unwrap_or("");
        if mode == "120000" {
            return Err(SkillError::new(
                "E_UNSUPPORTED_FILE",
                format!("symlink in imported skill: {file}"),
            ));
        }
        let relative = file.strip_prefix(&prefix).unwrap_or(file);
        let relative = safe_checkout_path(Path::new(relative))?;
        let dest = tmp.join(relative);
        if let Some(dir) = dest.parent() {
            fs::create_dir_all(dir)?;
        }
        let blob = run_git(Some(cache), &["show", &format!("{commit}:{file}")])?;
        fs::write(&dest, blob)?;
    }
    if target.exists() {
        fs::remove_dir_all(&target)?;
    }
    fs::rename(&tmp, &target)?;
    Ok(target)
}

/// Resolve an import reference (`path:`, `git:` or `wellknown:`) to a source directory.
pub fn resolve_import(
    reference: &str,
    declaring: &Path,
    options: &CompileOptions,
) -> Result<ResolvedSource> {
    let root = options.workspace_root.canonicalize().map_err(|e| {
        SkillError::new(
            "E_FS_ERROR",
            format!("{}: {e}", options.workspace_root.display()),
        )
    })?;
    if let Some(rel) = reference.strip_prefix("path:") {
        let joined = declaring.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
        let canonical = joined.canonicalize().map_err(|e| {
            SkillError::new("E_IMPORT_NOT_FOUND", format!("{}: {e}", joined.display()))
        })?;
        if !canonical.starts_with(&root) {
            return Err(SkillError::new(
                "E_PATH_ESCAPE",
                format!(
                    "{} escapes the workspace root {}",
                    canonical.display(),
                    root.display()
                ),
            ));
        }
        let identity = format!("path:{}", relative_identity(&canonical, &root));
        return Ok(ResolvedSource {
            dir: canonical,
            identity,
            commit: None,
            version: None,
        });
    }
    if reference.starts_with("git:") {
        let git = parse_git_ref(reference)?;
        let identity = format!("git:{}/{}//{}", git.host, git.repo, git.skill_path);
        let cache = ensure_repo_cache(&git, options)?;
        let locked = options
            .lockfile
            .as_ref()
            .and_then(|lock| lock.sources.get(&identity));
        let (version, commit) = match locked {
            Some(entry) => {
                // The lockfile is the resolution source: a pinned commit is
                // used as-is, and the declaration must still accept it.
                let commit = entry.commit.clone().ok_or_else(|| {
                    SkillError::new(
                        "E_LOCKFILE_OUTDATED",
                        format!("{identity}: locked entry has no commit"),
                    )
                })?;
                check_locked_ref(&git.ref_spec, entry.version.as_deref(), &commit, &identity)?;
                let verify = format!("{commit}^{{commit}}");
                if run_git_text(Some(&cache), &["rev-parse", "--verify", &verify]).is_err() {
                    return Err(SkillError::new(
                        "E_LOCKFILE_OUTDATED",
                        format!("{identity}: locked commit {commit} is not available"),
                    ));
                }
                (entry.version.clone(), commit)
            }
            None if options.frozen => {
                return Err(SkillError::new(
                    "E_LOCKFILE_OUTDATED",
                    format!("{identity}: not in the lockfile"),
                ));
            }
            None => resolve_git_ref(&cache, &git.ref_spec)?,
        };
        let dir = checkout_skill(&cache, &commit, &git.skill_path, &root)?;
        return Ok(ResolvedSource {
            dir,
            identity,
            commit: Some(commit),
            version,
        });
    }
    if reference.starts_with("wellknown:") {
        return crate::wellknown::resolve(reference, options);
    }
    Err(SkillError::new(
        "E_REF_UNSUPPORTED",
        format!("unsupported reference: {reference}"),
    ))
}

fn trust_for_source(source: &ResolvedSource, options: &CompileOptions) -> Result<String> {
    let digest = dir_digest(&source.dir)?;
    if let Some(lockfile) = &options.lockfile {
        if let Some(entry) = lockfile.sources.get(&source.identity) {
            if entry.integrity == digest {
                return Ok("verified".to_string());
            }
            // Immutable sources (a pinned commit) can only mismatch through
            // tampering or cache corruption: fail hard. Mutable workspace paths
            // are a working tree, so a mismatch just means the lockfile is stale.
            if source.commit.is_some() {
                return Err(SkillError::new(
                    "E_INTEGRITY_MISMATCH",
                    format!(
                        "{}: content does not match the lockfile digest",
                        source.identity
                    ),
                ));
            }
        }
    }
    Ok("unverified".to_string())
}

/// Canonical source identity without resolving (no fetch, no checkout).
fn source_identity(reference: &str, declaring: &Path, options: &CompileOptions) -> Result<String> {
    if let Some(rel) = reference.strip_prefix("path:") {
        let root = options.workspace_root.canonicalize().map_err(|e| {
            SkillError::new(
                "E_FS_ERROR",
                format!("{}: {e}", options.workspace_root.display()),
            )
        })?;
        let joined = declaring.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
        let canonical = joined.canonicalize().map_err(|e| {
            SkillError::new("E_IMPORT_NOT_FOUND", format!("{}: {e}", joined.display()))
        })?;
        if !canonical.starts_with(&root) {
            return Err(SkillError::new(
                "E_PATH_ESCAPE",
                format!(
                    "{} escapes the workspace root {}",
                    canonical.display(),
                    root.display()
                ),
            ));
        }
        return Ok(format!("path:{}", relative_identity(&canonical, &root)));
    }
    if reference.starts_with("git:") {
        let git = parse_git_ref(reference)?;
        return Ok(format!("git:{}/{}//{}", git.host, git.repo, git.skill_path));
    }
    if reference.starts_with("wellknown:") {
        return Ok(crate::wellknown::parse(reference)?.identity());
    }
    Err(SkillError::new(
        "E_REF_UNSUPPORTED",
        format!("unsupported reference: {reference}"),
    ))
}

fn conflict(identity: &str, detail: String) -> SkillError {
    SkillError::new("E_IMPORT_VERSION_CONFLICT", format!("{identity}: {detail}"))
}

fn tag_commit(cache: &Path, tag: &str) -> Result<String> {
    let out = run_git_text(
        Some(cache),
        &["rev-parse", "--verify", &format!("{tag}^{{commit}}")],
    )?;
    Ok(out.trim().to_string())
}

/// Resolve every declaration of one source jointly: one version per source,
/// satisfying the intersection of all ranges (npm-style), or a conflict.
fn resolve_git_specs(cache: &Path, specs: &[String]) -> Result<(Option<String>, String)> {
    let mut pinned: Option<String> = None;
    let mut ranges: Vec<&str> = Vec::new();
    for spec in specs {
        let commit = if let Some(branch) = spec.strip_prefix("branch:") {
            let mut found = None;
            for candidate in [
                format!("refs/heads/{branch}"),
                format!("refs/remotes/origin/{branch}"),
            ] {
                let verify = format!("{candidate}^{{commit}}");
                if let Ok(out) = run_git_text(Some(cache), &["rev-parse", "--verify", &verify]) {
                    found = Some(out.trim().to_string());
                    break;
                }
            }
            Some(found.ok_or_else(|| {
                SkillError::new("E_IMPORT_NOT_FOUND", format!("branch {branch:?} not found"))
            })?)
        } else {
            let sha = spec.strip_prefix("sha:").unwrap_or(spec);
            if (7..=40).contains(&sha.len()) && sha.chars().all(|c| c.is_ascii_hexdigit()) {
                let out = run_git_text(
                    Some(cache),
                    &["rev-parse", "--verify", &format!("{sha}^{{commit}}")],
                )?;
                Some(out.trim().to_string())
            } else {
                ranges.push(spec);
                None
            }
        };
        if let Some(commit) = commit {
            match &pinned {
                Some(previous) if previous != &commit => {
                    return Err(conflict(
                        "imports",
                        format!("pinned to two different commits: {previous} and {commit}"),
                    ))
                }
                Some(_) => {}
                None => pinned = Some(commit),
            }
        }
    }

    let tags = run_git_text(Some(cache), &["tag", "-l"])?;
    let tags: Vec<&str> = tags
        .lines()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .collect();

    if let Some(commit) = pinned {
        // The pinned commit must carry a version tag every range accepts.
        let mut best: Option<(u64, u64, u64)> = None;
        for tag in &tags {
            if let Some(version) = parse_semver_tag(tag) {
                if tag_commit(cache, tag)? == commit && best.map(|b| version > b).unwrap_or(true) {
                    best = Some(version);
                }
            }
        }
        if ranges.is_empty() {
            return Ok((
                best.map(|(major, minor, patch)| format!("{major}.{minor}.{patch}")),
                commit,
            ));
        }
        let Some(version) = best else {
            return Err(conflict(
                "imports",
                format!("pinned commit {commit} has no version tag for {ranges:?}"),
            ));
        };
        if let Some(range) = ranges.iter().find(|range| !satisfies(version, range)) {
            return Err(conflict(
                "imports",
                format!(
                    "pinned {}.{}.{} does not satisfy {range}",
                    version.0, version.1, version.2
                ),
            ));
        }
        return Ok((
            Some(format!("{}.{}.{}", version.0, version.1, version.2)),
            commit,
        ));
    }

    let mut best: Option<((u64, u64, u64), &str)> = None;
    for tag in &tags {
        let Some(version) = parse_semver_tag(tag) else {
            continue;
        };
        if ranges.iter().all(|range| satisfies(version, range))
            && best.map(|(b, _)| version > b).unwrap_or(true)
        {
            best = Some((version, tag));
        }
    }
    let Some((version, tag)) = best else {
        return Err(conflict(
            "imports",
            format!("no tag satisfies all of {ranges:?}"),
        ));
    };
    Ok((
        Some(format!("{}.{}.{}", version.0, version.1, version.2)),
        tag_commit(cache, tag)?,
    ))
}

/// Resolve one source for all of its declarations.
fn resolve_declarations(
    identity: &str,
    declarations: &[(PathBuf, String)],
    options: &CompileOptions,
) -> Result<ResolvedSource> {
    // The common case is one declaration: keep the exact per-import behavior.
    if let [(declaring, reference)] = declarations {
        return resolve_import(reference, declaring, options);
    }
    if identity.starts_with("git:") {
        let parsed: Vec<GitRef> = declarations
            .iter()
            .map(|(_, reference)| parse_git_ref(reference))
            .collect::<Result<_>>()?;
        let first = &parsed[0];
        let cache = ensure_repo_cache(first, options)?;
        let locked = options
            .lockfile
            .as_ref()
            .and_then(|lock| lock.sources.get(identity));
        let (version, commit) = match locked {
            Some(entry) => {
                let commit = entry.commit.clone().ok_or_else(|| {
                    SkillError::new(
                        "E_LOCKFILE_OUTDATED",
                        format!("{identity}: locked entry has no commit"),
                    )
                })?;
                let verify = format!("{commit}^{{commit}}");
                if run_git_text(Some(&cache), &["rev-parse", "--verify", &verify]).is_err() {
                    return Err(SkillError::new(
                        "E_LOCKFILE_OUTDATED",
                        format!("{identity}: locked commit {commit} is not available"),
                    ));
                }
                for git in &parsed {
                    check_locked_ref(&git.ref_spec, entry.version.as_deref(), &commit, identity)?;
                }
                (entry.version.clone(), commit)
            }
            None if options.frozen => {
                return Err(SkillError::new(
                    "E_LOCKFILE_OUTDATED",
                    format!("{identity}: not in the lockfile"),
                ))
            }
            None => resolve_git_specs(
                &cache,
                &parsed
                    .iter()
                    .map(|git| git.ref_spec.clone())
                    .collect::<Vec<_>>(),
            )?,
        };
        let dir = checkout_skill(&cache, &commit, &first.skill_path, &options.workspace_root)?;
        return Ok(ResolvedSource {
            dir,
            identity: identity.to_string(),
            commit: Some(commit),
            version,
        });
    }

    // path/wellknown: one identity means one directory; only an explicit
    // digest pin can disagree.
    let mut resolved: Option<ResolvedSource> = None;
    for (declaring, reference) in declarations {
        let source = resolve_import(reference, declaring, options)?;
        if let Some(previous) = &resolved {
            if previous.commit != source.commit {
                return Err(conflict(
                    identity,
                    "importers pin different digests".to_string(),
                ));
            }
        }
        resolved = Some(source);
    }
    resolved.ok_or_else(|| {
        SkillError::new(
            "E_SKILL_NOT_FOUND",
            format!("empty declaration group {identity}"),
        )
    })
}

/// Resolve every import in the workspace and produce a fresh lockfile.
pub fn lock_workspace(root: &Path, options: &CompileOptions) -> Result<Lockfile> {
    // Group first: all declarations of one source resolve together.
    let mut groups: BTreeMap<String, Vec<(PathBuf, String)>> = BTreeMap::new();
    for dir in discover_skills(root)? {
        let skill = load_skill(&dir)?;
        for import in skill.imports.values() {
            let identity = source_identity(&import.reference, &dir, options)?;
            groups
                .entry(identity)
                .or_default()
                .push((dir.clone(), import.reference.clone()));
        }
    }
    let mut sources = BTreeMap::new();
    for (identity, declarations) in groups {
        let source = resolve_declarations(&identity, &declarations, options)?;
        let integrity = dir_digest(&source.dir)?;
        let version = source
            .version
            .clone()
            .or_else(|| load_skill(&source.dir).ok().map(|child| child.version));
        sources.insert(
            identity,
            LockedSource {
                version,
                commit: source.commit,
                integrity,
            },
        );
    }
    Ok(Lockfile {
        lockfile_version: 2,
        sources,
    })
}

fn references_include(template: &str, alias: &str) -> bool {
    template.contains(&format!("include \"{alias}\""))
        || template.contains(&format!("include '{alias}'"))
}

fn ctx_major(version: &str) -> u64 {
    version
        .split('.')
        .next()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0)
}

pub fn compile_skill(
    skill_dir: &Path,
    params: Value,
    host_ctx: &Value,
    options: &CompileOptions,
) -> Result<Compiled> {
    let skill = load_skill(skill_dir)?;
    let options_owned = {
        let mut clone = options.clone();
        clone.strict_trust = clone.strict_trust || skill.strict_trust;
        clone
    };
    let options = &options_owned;
    let ResolvedCtx {
        ctx,
        defaulted,
        dropped,
    } = resolve_ctx(host_ctx);
    if skill.is_v2 {
        if let Some(min) = &skill.ctx_req {
            let host_version = ctx.get("ctxVersion").and_then(Value::as_str).unwrap_or("?");
            if ctx_major(host_version) < ctx_major(min) {
                if skill.ctx_fallback == "degrade" {
                    eprintln!(
                        "warning: skill requires ctx {min}, host provides {host_version}; degrading"
                    );
                } else {
                    return Err(SkillError::new(
                        "E_CTX_TOO_OLD",
                        format!("skill requires ctx {min}, host provides {host_version}"),
                    ));
                }
            }
        }
    }
    let mut params = params;
    if skill.is_v2 {
        if let Some(schema) = &skill.params {
            check_schema(schema, "params")?;
            validate_defaults(schema, "params")?;
            params = apply_defaults(schema, &params);
            validate(schema, &params, "params")?;
        }
    }
    let mut root_tools = skill.allowed_tools.clone();
    root_tools.sort();
    root_tools.dedup();
    let mut provenance_imports = Vec::new();
    let mut lazy_refs = Vec::new();
    let mut resolved_sources: HashMap<String, String> = HashMap::new();
    let mut stack = Vec::new();
    let markdown = compile_node(
        &skill,
        &params,
        &ctx,
        &mut stack,
        0,
        options,
        &mut provenance_imports,
        &mut lazy_refs,
        &mut resolved_sources,
        &root_tools,
    )?;
    let markdown = canonicalize(&markdown);
    let tokens = markdown.chars().count() / 4;
    if tokens > MAX_TOKENS {
        return Err(SkillError::new(
            "E_TOKEN_BUDGET",
            format!("compiled output is ~{tokens} tokens, above the {MAX_TOKENS} hard cap"),
        ));
    }
    if tokens > WARN_TOKENS {
        eprintln!("warning: W_TOKEN_BUDGET: compiled output is ~{tokens} tokens");
    }
    let ctx_json = serde_json::to_string(&ctx).unwrap_or_default();
    let provenance = json!({
        "compiler": format!("skillbuild {}", env!("CARGO_PKG_VERSION")),
        "format": skill.format.clone().unwrap_or_else(|| "1.0".to_string()),
        "ctxVersion": ctx.get("ctxVersion").cloned().unwrap_or(Value::Null),
        "ctxHash": format!("sha256:{}", sha256_hex(&ctx_json)),
        "defaultedCtxFields": defaulted,
        "droppedCtxFields": dropped,
        "params": params,
        "imports": provenance_imports,
    });
    Ok(Compiled {
        markdown,
        provenance,
        lazy: lazy_refs,
    })
}

/// The complete `SKILL.md` artifact for a compiled skill: the source
/// frontmatter verbatim, then the compiled body. `build` writes this, so the
/// artifact is itself a valid v1 skill (loadable by hosts like OpenCode). The
/// model-facing tool output stays body-only in [`Compiled::markdown`].
pub fn artifact(skill_dir: &Path, compiled: &Compiled) -> Result<String> {
    let skill = load_skill(skill_dir)?;
    let mut frontmatter = skill.frontmatter.trim_end().to_string();
    let parsed = if frontmatter.is_empty() {
        Value::Object(Map::new())
    } else {
        crate::manifest::yaml_json(&frontmatter)?
    };
    // An artifact is a v1 skill file, so the required fields must be present
    // even when the source frontmatter omitted them.
    let mut missing = Vec::new();
    if parsed.get("name").and_then(Value::as_str).is_none() {
        missing.push(format!("name: {}", skill.name));
    }
    if parsed.get("description").and_then(Value::as_str).is_none() {
        let description = serde_yaml_ng::to_string(&skill.description)
            .map_err(|e| SkillError::new("E_MANIFEST_INVALID", e.to_string()))?;
        missing.push(format!("description: {}", description.trim_end()));
    }
    for line in missing {
        if !frontmatter.is_empty() {
            frontmatter.push('\n');
        }
        frontmatter.push_str(&line);
    }
    Ok(format!(
        "---\n{}\n---\n\n{}",
        frontmatter, compiled.markdown
    ))
}

#[allow(clippy::too_many_arguments)]
fn compile_node(
    skill: &Skill,
    params: &Value,
    ctx: &Value,
    stack: &mut Vec<String>,
    depth: usize,
    options: &CompileOptions,
    provenance: &mut Vec<Value>,
    lazy_refs: &mut Vec<LazyReference>,
    resolved_sources: &mut HashMap<String, String>,
    root_tools: &[String],
) -> Result<String> {
    let identity = relative_identity(&skill.dir, &options.workspace_root);
    if stack.contains(&identity) {
        return Err(SkillError::new(
            "E_IMPORT_CYCLE",
            format!("import cycle at {identity}"),
        ));
    }
    if depth > options.max_depth {
        return Err(SkillError::new(
            "E_IMPORT_DEPTH",
            format!("import depth exceeds {}", options.max_depth),
        ));
    }
    if skill.imports.len() > MAX_IMPORTS {
        return Err(SkillError::new(
            "E_LIMIT_EXCEEDED",
            format!(
                "{} imports, above the {MAX_IMPORTS} limit",
                skill.imports.len()
            ),
        ));
    }
    stack.push(identity);

    let scope = json!({ "params": params, "ctx": ctx });
    let mut includes: HashMap<String, String> = HashMap::new();
    let mut lazy: Vec<(String, String, Value, Option<String>, String)> = Vec::new();

    for (alias, import) in &skill.imports {
        let source = resolve_import(&import.reference, &skill.dir, options)?;
        // One source must mean one revision for the whole build: without a
        // lockfile each import resolves independently, and silent mixing is
        // worse than an explicit conflict.
        let pin = source.commit.clone().unwrap_or_default();
        match resolved_sources.entry(source.identity.clone()) {
            std::collections::hash_map::Entry::Occupied(existing) => {
                if existing.get() != &pin {
                    return Err(SkillError::new(
                        "E_IMPORT_VERSION_CONFLICT",
                        format!(
                            "{}: resolved to two revisions in one build ({} and {}); run skillbuild lock",
                            source.identity,
                            existing.get(),
                            pin
                        ),
                    ));
                }
            }
            std::collections::hash_map::Entry::Vacant(slot) => {
                slot.insert(pin);
            }
        }
        let child = load_skill(&source.dir)?;
        for tool in &child.allowed_tools {
            if !root_tools.contains(tool) {
                return Err(SkillError::new(
                    "E_TOOL_ESCALATION",
                    format!(
                        "import {alias:?} requires tool {tool:?}, not granted by the root skill"
                    ),
                ));
            }
        }

        let mut child_params = Value::Object(Map::new());
        if let Some(Value::Object(bound)) = &import.params {
            let mut rendered = Map::new();
            for (key, value) in bound {
                let out = match value {
                    Value::String(s) => Value::String(render_template(s, &scope, &HashMap::new())?),
                    other => other.clone(),
                };
                rendered.insert(key.clone(), out);
            }
            child_params = Value::Object(rendered);
        }
        if let Some(forward) = &import.forward {
            match forward {
                Value::Array(names) => {
                    for name in names.iter().filter_map(Value::as_str) {
                        if child_params.get(name).is_none() {
                            if let Some(value) = params.get(name) {
                                child_params[name] = value.clone();
                            }
                        }
                    }
                }
                Value::Object(map) => {
                    for (child_name, parent_name) in map {
                        let Some(parent_name) = parent_name.as_str() else {
                            continue;
                        };
                        if child_params.get(child_name).is_none() {
                            if let Some(value) = params.get(parent_name) {
                                child_params[child_name] = value.clone();
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        // Params bound by the manifest (explicit + forwarded), before defaults:
        // lazy references carry them so the later load_skill call reproduces
        // the binding.
        let bound_params = child_params.clone();
        if child.is_v2 {
            if let Some(schema) = &child.params {
                check_schema(schema, &format!("imports.{alias}.params"))?;
                validate_defaults(schema, &format!("imports.{alias}.params"))?;
                child_params = apply_defaults(schema, &child_params);
                validate(schema, &child_params, &format!("imports.{alias}.params"))?;
            }
        }

        let trust = trust_for_source(&source, options)?;
        let mut mode = if options.bundle {
            "inline".to_string()
        } else {
            import.mode.clone()
        };
        if mode == "inline" && trust != "verified" {
            if options.strict_trust {
                return Err(SkillError::new(
                    "E_TRUST_UNVERIFIED",
                    format!("import {alias:?} is not verified"),
                ));
            }
            mode = "lazy".to_string();
            eprintln!("warning: W_IMPORT_DOWNGRADED: {alias} is unverified; loading lazily");
            if references_include(&skill.template, alias) {
                includes.insert(
                    alias.clone(),
                    format!(
                        "<!-- skill-import: {alias} downgraded (unverified); load with load_skill(name=\"{}\") -->",
                        child.name
                    ),
                );
            }
        }
        let precedence = import
            .precedence
            .clone()
            .unwrap_or_else(|| skill.precedence.clone());

        if mode == "inline" {
            let content = compile_node(
                &child,
                &child_params,
                ctx,
                stack,
                depth + 1,
                options,
                provenance,
                lazy_refs,
                resolved_sources,
                root_tools,
            )?;
            includes.insert(
                alias.clone(),
                format!(
                    "<!-- skill-import: {alias} ({version}) trust: {trust} | precedence: {precedence} -->\n{inner}\n<!-- end-skill-import: {alias} -->\n",
                    version = child.version,
                    inner = content.trim_end()
                ),
            );
        } else {
            let version = if child.is_v2 {
                Some(child.version.clone())
            } else {
                None
            };
            lazy_refs.push(LazyReference {
                alias: alias.clone(),
                name: child.name.clone(),
                dir: source.dir.clone(),
                version: version.clone(),
                params: bound_params.clone(),
                source: source.identity.clone(),
            });
            lazy.push((
                alias.clone(),
                child.name.clone(),
                bound_params,
                version,
                import.reference.clone(),
            ));
        }

        provenance.push(json!({
            "alias": alias,
            "ref": import.reference,
            "source": source.identity,
            "version": child.version,
            "commit": source.commit,
            "trust": trust,
            "mode": mode,
            "precedence": precedence,
        }));
    }

    let mut body = render_template(&skill.template, &scope, &includes)?;

    for (alias, content) in &includes {
        if !references_include(&skill.template, alias) {
            append_section(&mut body, content);
        }
    }
    if !lazy.is_empty() {
        let mut section = String::from("<!-- available-lazy-imports -->\n");
        for (alias, name, params, version, reference) in &lazy {
            let params_hint = match params {
                Value::Object(map) if !map.is_empty() => {
                    format!(
                        ", params={}",
                        serde_json::to_string(params).unwrap_or_default()
                    )
                }
                _ => String::new(),
            };
            let version_hint = version
                .as_ref()
                .map(|version| format!(" @ {version}"))
                .unwrap_or_default();
            section.push_str(&format!(
                "- `{alias}` (`{reference}`{version_hint}): call `load_skill(name=\"{name}\"{params_hint})` when needed.\n"
            ));
        }
        append_section(&mut body, &section);
    }

    stack.pop();
    Ok(body)
}

fn append_section(body: &mut String, section: &str) {
    let trimmed = body.trim_end().to_string();
    body.clear();
    body.push_str(&trimmed);
    body.push_str("\n\n");
    body.push_str(section);
}
