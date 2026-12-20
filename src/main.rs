use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

use skillbuild::compiler::{
    artifact, compile_skill, lock_workspace, resolve_import, CompileOptions,
};
use skillbuild::error::{Result, SkillError};
use skillbuild::lockfile::{load as load_lockfile, save as save_lockfile};

fn main() {
    if let Err(e) = run() {
        eprintln!("{e}");
        std::process::exit(1);
    }
}

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn run() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let wants_help = args.iter().any(|a| a == "--help" || a == "-h");
    match args.first().map(String::as_str) {
        None => {
            print_root_help();
            Ok(())
        }
        Some("help") => {
            match args.get(1) {
                Some(command) => print_command_help(command),
                None => print_root_help(),
            }
            Ok(())
        }
        Some("--version") | Some("-V") => {
            println!("skillbuild {VERSION}");
            Ok(())
        }
        _ if wants_help => {
            match args.first() {
                Some(command) if !command.starts_with('-') => print_command_help(command),
                _ => print_root_help(),
            }
            Ok(())
        }
        Some("init") => cmd_init(&args[1..]),
        Some("build") => cmd_build(&args[1..]),
        Some("lock") => cmd_lock(&args[1..]),
        Some("lint") => cmd_lint(&args[1..]),
        Some("graph") => cmd_graph(&args[1..]),
        Some("verify") => cmd_verify(&args[1..]),
        Some("ci") => cmd_ci(&args[1..]),
        Some("wrap") => cmd_wrap(&args[1..]),
        Some("serve") => cmd_serve(&args[1..]),
        Some(other) => {
            eprintln!("error: unknown command {other:?}");
            eprintln!("run `skillbuild help` for usage");
            std::process::exit(2);
        }
    }
}

fn print_root_help() {
    println!(
        "\
skillbuild {VERSION} - compile, verify and serve Skillbuild workspaces

USAGE
  skillbuild <command> [options] [root]

COMMANDS
  init      Scaffold a new skill (v1-valid SKILL.md + skillbuild.yaml)
  build     Compile skills into dist/<name>/SKILL.md
  lock      Resolve imports and write skillbuild.lock.json
  lint      Check a workspace for warnings
  graph     Show which skills require which locked sources
  verify    Verify lockfile digests and signatures
  ci        Frozen lockfile + verify + build --check
  wrap      Print a flattened params schema for an import
  serve     Run the MCP stdio server
  help      Show help (try: skillbuild help build)

COMMON OPTIONS
  --check              Compare instead of writing (build, lock)
  --frozen, --locked   Resolve only from the lockfile (build, ci)
  --offline            Never touch the network; use the lockfile and cache only
  --bundle             Inline every import into a self-contained artifact (build, ci)
  --out <dir>          Artifact directory, relative to root (build, ci; default: dist)
  --strict             Non-zero exit when lint finds warnings
  --require-signatures  Fail verify when a non-workspace source is unsigned
  --params key=value   Set a skill parameter (repeatable)
  --skill <name>       Restrict to one skill
  --ctx <file.json>    Host context payload
  --help, -h           Show help for a command
  --version            Show the version

EXAMPLES
  skillbuild init my-skill
  skillbuild build my-skill
  skillbuild serve ."
    );
}

fn print_command_help(command: &str) {
    let text = match command {
        "init" => {
            "\
skillbuild init [dir] [--name <name>] [--description <text>]

Scaffold a new skill: a v1-valid SKILL.md plus skillbuild.yaml.
Refuses to overwrite existing files.

EXAMPLES
  skillbuild init my-skill
  skillbuild init . --name release-notes --description \"Writes release notes from a diff.\""
        }
        "build" => {
            "\
skillbuild build [root] [--skill <name>] [--params key=value] [--check] [--frozen|--locked] [--offline] [--bundle] [--out <dir>] [--ctx <file>]

Compile matching skills into <root>/dist/<name>/SKILL.md plus provenance.json.
With --check, compare against committed artifacts and fail on drift.
With --frozen (alias --locked), every import must resolve from the lockfile.
With --offline, never touch the network: the lockfile and cache must suffice.
With --bundle, every verified import is inlined into one self-contained skill.
With --out, write to another directory (e.g. .opencode/skills for OpenCode).

EXAMPLES
  skillbuild build .
  skillbuild build examples --skill api-security-audit --params framework=fastapi"
        }
        "lock" => {
            "\
skillbuild lock [root] [--check]

Resolve imports and write skillbuild.lock.json (or verify it with --check)."
        }
        "lint" => {
            "\
skillbuild lint [root] [--strict]

Print workspace warnings (unused imports, ctx fallthrough, contradictions,
param mismatches). With --strict, exit non-zero if there are warnings."
        }
        "graph" => {
            "\
skillbuild graph [root] [--skill <name>]

Print which skills require which locked sources, grouped by source, plus
locked sources no skill references any more. Read-only; resolves git
imports at their pinned commits when a lockfile exists."
        }
        "verify" => {
            "\
skillbuild verify [root] [--require-signatures] [--offline]

Check lockfile digests and Ed25519 signatures of every pinned source.
With --require-signatures, an unsigned non-workspace source is an error
(E_SIGNATURE_REQUIRED); path: sources are exempt."
        }
        "ci" => {
            "\
skillbuild ci [root] [--skill <name>] [--params key=value] [--bundle] [--out <dir>] [--offline] [--ctx <file>]

Run the full pipeline: frozen lockfile resolution, verify, then build --check
for committed artifacts. Fails when an artifact is missing (run
`skillbuild build` first) or stale. Never writes; upstream movement is only
reported by `skillbuild lock --check`."
        }
        "wrap" => {
            "\
skillbuild wrap <skill-dir> --import <alias> [--include a,b] [--exclude c]
            [--rename child=parent] [--root <workspace>]

Print the merged params schema and the binding block for an import, to paste
into skillbuild.yaml."
        }
        "serve" => {
            "\
skillbuild serve [root]

Run the MCP stdio server: search_skills and load_skill, plus the SEP-2640
skills extension over resources, for the workspace."
        }
        _ => {
            print_root_help();
            return;
        }
    };
    println!("{text}");
}

struct CommonArgs {
    root: PathBuf,
    params: Map<String, Value>,
    check: bool,
    frozen: bool,
    offline: bool,
    bundle: bool,
    strict: bool,
    require_signatures: bool,
    out: PathBuf,
    skill: Option<String>,
    ctx: Option<PathBuf>,
}

fn parse_common(args: &[String]) -> Result<CommonArgs> {
    let mut out = CommonArgs {
        root: PathBuf::from("."),
        params: Map::new(),
        check: false,
        frozen: false,
        offline: false,
        bundle: false,
        strict: false,
        require_signatures: false,
        out: PathBuf::from("dist"),
        skill: None,
        ctx: None,
    };
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--check" => out.check = true,
            "--frozen" | "--locked" => out.frozen = true,
            "--offline" => out.offline = true,
            "--bundle" => out.bundle = true,
            "--strict" => out.strict = true,
            "--require-signatures" => out.require_signatures = true,
            "--out" => {
                i += 1;
                out.out =
                    PathBuf::from(args.get(i).cloned().ok_or_else(|| {
                        SkillError::new("E_CLI_USAGE", "--out needs a directory")
                    })?);
            }
            "--params" => {
                i += 1;
                let kv = args
                    .get(i)
                    .ok_or_else(|| SkillError::new("E_CLI_USAGE", "--params needs key=value"))?;
                let (key, value) = kv
                    .split_once('=')
                    .ok_or_else(|| SkillError::new("E_CLI_USAGE", "--params needs key=value"))?;
                out.params
                    .insert(key.to_string(), Value::String(value.to_string()));
            }
            "--skill" => {
                i += 1;
                out.skill = Some(
                    args.get(i)
                        .cloned()
                        .ok_or_else(|| SkillError::new("E_CLI_USAGE", "--skill needs a name"))?,
                );
            }
            "--ctx" => {
                i += 1;
                out.ctx =
                    Some(PathBuf::from(args.get(i).cloned().ok_or_else(|| {
                        SkillError::new("E_CLI_USAGE", "--ctx needs a file")
                    })?));
            }
            other if other.starts_with('-') => {
                return Err(SkillError::new(
                    "E_CLI_USAGE",
                    format!("unknown option {other:?} (try: skillbuild help)"),
                ));
            }
            other => out.root = PathBuf::from(other),
        }
        i += 1;
    }
    out.root = out
        .root
        .canonicalize()
        .map_err(|e| SkillError::new("E_FS_ERROR", format!("{}: {e}", out.root.display())))?;
    Ok(out)
}

fn discover_skills(root: &Path, exclude: Option<&Path>) -> Result<Vec<PathBuf>> {
    fn walk(dir: &Path, exclude: Option<&Path>, out: &mut Vec<PathBuf>) -> Result<()> {
        if let Some(exclude) = exclude {
            if dir.starts_with(exclude) {
                return Ok(());
            }
        }
        if dir.join("SKILL.md").is_file() {
            out.push(dir.to_path_buf());
        }
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with('.') || name == "dist" || name == "target" {
                continue;
            }
            if entry.file_type()?.is_dir() {
                walk(&entry.path(), exclude, out)?;
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(root, exclude, &mut out)?;
    out.sort();
    Ok(out)
}

fn display_path(path: &Path) -> String {
    let text = path.display().to_string();
    text.strip_prefix(r"\\?\").unwrap_or(&text).to_string()
}

fn slugify(input: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for c in input.chars().flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() {
            out.push(c);
            last_dash = false;
        } else if !last_dash && !out.is_empty() {
            out.push('-');
            last_dash = true;
        }
    }
    out.truncate(64);
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        "my-skill".to_string()
    } else {
        out
    }
}

/// Single-quote a value for YAML ('' escapes a quote).
fn yaml_scalar(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

fn cmd_init(args: &[String]) -> Result<()> {
    let mut dir = PathBuf::from(".");
    let mut name: Option<String> = None;
    let mut description: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--name" => {
                i += 1;
                name = Some(
                    args.get(i)
                        .cloned()
                        .ok_or_else(|| SkillError::new("E_CLI_USAGE", "--name needs a value"))?,
                );
            }
            "--description" => {
                i += 1;
                description = Some(args.get(i).cloned().ok_or_else(|| {
                    SkillError::new("E_CLI_USAGE", "--description needs a value")
                })?);
            }
            other if other.starts_with('-') => {
                return Err(SkillError::new(
                    "E_CLI_USAGE",
                    format!("unknown option {other:?} (try: skillbuild help init)"),
                ));
            }
            other => dir = PathBuf::from(other),
        }
        i += 1;
    }

    let folder = dir
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "my-skill".to_string());
    let name = name.unwrap_or_else(|| slugify(&folder));
    let valid = !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('-')
        && !name.ends_with('-')
        && !name.contains("--")
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    if !valid {
        return Err(SkillError::new(
            "E_CLI_USAGE",
            format!(
                "invalid skill name {name:?}: use lowercase letters, digits and single hyphens (max 64)"
            ),
        ));
    }

    let description = description
        .unwrap_or_else(|| {
            "Describe what this skill does and when an agent should use it.".to_string()
        })
        .replace(['\r', '\n'], " ");
    if description.chars().count() > 1024 {
        return Err(SkillError::new(
            "E_CLI_USAGE",
            "description must be 1024 characters or fewer",
        ));
    }

    fs::create_dir_all(&dir)?;
    let skill_md = dir.join("SKILL.md");
    let manifest = dir.join("skillbuild.yaml");
    if skill_md.exists() || manifest.exists() {
        return Err(SkillError::new(
            "E_CLI_USAGE",
            format!(
                "{} already contains a skill; refusing to overwrite",
                display_path(&dir)
            ),
        ));
    }

    let skill = format!(
        "---\nname: {name}\ndescription: {description_yaml}\n---\n\n# {name}\n\n{description}\n\n## Instructions\n\n1. Replace this step with the real workflow.\n2. Keep `SKILL.md` valid for v1 tools; its body is also the Skillbuild template until you add `SKILL.tmpl.md`.\n",
        description_yaml = yaml_scalar(&description),
    );
    let yaml = format!(
        "name: {name}\ndescription: {description_yaml}\nversion: \"0.1.0\"\nformat: \"1.0\"\n\n# Optional: declare parameters (JSON Schema subset, see SPEC.md Section 5).\n# params:\n#   type: object\n#   additionalProperties: false\n#   properties:\n#     language:\n#       type: string\n#       default: English\n",
        description_yaml = yaml_scalar(&description),
    );
    fs::write(&skill_md, skill)?;
    fs::write(&manifest, yaml)?;

    println!("created {}", display_path(&skill_md));
    println!("created {}", display_path(&manifest));
    println!("next: skillbuild build {}", display_path(&dir));
    println!("      skillbuild serve {}", display_path(&dir));
    Ok(())
}

fn cmd_build(args: &[String]) -> Result<()> {
    let common = parse_common(args)?;
    let mut options = CompileOptions::new(common.root.clone());
    options.lockfile = load_lockfile(&common.root.join("skillbuild.lock.json"))?;
    options.frozen = common.frozen;
    options.offline = common.offline;
    options.bundle = common.bundle;
    if common.frozen && options.lockfile.is_none() {
        return Err(SkillError::new(
            "E_LOCKFILE_INVALID",
            "--frozen needs skillbuild.lock.json",
        ));
    }

    let host_ctx = match &common.ctx {
        Some(path) => serde_json::from_str(&fs::read_to_string(path)?)?,
        None => json!({ "ctxVersion": "1.0" }),
    };

    let mut failed = false;
    let mut compiled_any = false;
    let out_root = common.root.join(&common.out);
    for dir in discover_skills(&common.root, Some(&out_root))? {
        let name = dir
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        if let Some(wanted) = &common.skill {
            if &name != wanted {
                continue;
            }
        }
        compiled_any = true;
        match compile_skill(
            &dir,
            Value::Object(common.params.clone()),
            &host_ctx,
            &options,
        ) {
            Ok(compiled) => {
                let out_dir = out_root.join(&name);
                let md_path = out_dir.join("SKILL.md");
                let document = artifact(&dir, &compiled)?;
                if common.check {
                    let existing = fs::read_to_string(&md_path).unwrap_or_default();
                    if existing != document {
                        eprintln!("E_BUILD_DRIFT: {}", display_path(&md_path));
                        failed = true;
                    }
                } else {
                    fs::create_dir_all(&out_dir)?;
                    fs::write(&md_path, &document)?;
                    fs::write(
                        out_dir.join("provenance.json"),
                        format!("{}\n", serde_json::to_string_pretty(&compiled.provenance)?),
                    )?;
                    println!("built {}", display_path(&md_path));
                }
            }
            Err(e) => {
                eprintln!("{}: {e}", display_path(&dir));
                failed = true;
            }
        }
    }
    if !compiled_any {
        return Err(SkillError::new("E_SKILL_NOT_FOUND", "no matching skill"));
    }
    if failed {
        std::process::exit(1);
    }
    Ok(())
}

fn cmd_lock(args: &[String]) -> Result<()> {
    let common = parse_common(args)?;
    let lock_path = common.root.join("skillbuild.lock.json");
    let existing = load_lockfile(&lock_path)?.unwrap_or_default();
    let mut options = CompileOptions::new(common.root.clone());
    options.offline = common.offline;
    let lockfile = lock_workspace(&common.root, &options)?;
    if common.check {
        if existing.lockfile_version != lockfile.lockfile_version
            || existing.sources != lockfile.sources
        {
            eprintln!("E_LOCKFILE_OUTDATED: {}", display_path(&lock_path));
            std::process::exit(1);
        }
    } else {
        save_lockfile(&lock_path, &lockfile)?;
        println!("wrote {}", display_path(&lock_path));
    }
    Ok(())
}

fn cmd_lint(args: &[String]) -> Result<()> {
    let common = parse_common(args)?;
    let mut options = CompileOptions::new(common.root.clone());
    options.offline = common.offline;
    let warnings = skillbuild::lint::lint_workspace(&common.root, &options)?;
    for warning in &warnings {
        println!("{warning}");
    }
    println!("{} warning(s)", warnings.len());
    if common.strict && !warnings.is_empty() {
        std::process::exit(1);
    }
    Ok(())
}

fn cmd_graph(args: &[String]) -> Result<()> {
    let common = parse_common(args)?;
    let mut options = CompileOptions::new(common.root.clone());
    options.offline = common.offline;
    options.lockfile = load_lockfile(&common.root.join("skillbuild.lock.json"))?;
    let requirements = skillbuild::graph::graph_workspace(&common.root, &options)?;

    let mut grouped: std::collections::BTreeMap<&str, Vec<&skillbuild::graph::Requirement>> =
        std::collections::BTreeMap::new();
    for requirement in &requirements {
        if let Some(wanted) = &common.skill {
            if &requirement.skill != wanted {
                continue;
            }
        }
        grouped
            .entry(requirement.source.as_str())
            .or_default()
            .push(requirement);
    }
    for (source, reqs) in &grouped {
        match reqs.iter().find_map(|r| r.version.as_deref()) {
            Some(version) => println!("{source} @ {version}"),
            None => println!("{source}"),
        }
        for r in reqs {
            println!(
                "  {:<24} {:<10} {:<6} {}",
                r.skill, r.alias, r.mode, r.reference
            );
        }
    }
    if grouped.is_empty() {
        println!("no imports");
    }
    if let Some(lock) = &options.lockfile {
        let unreferenced = skillbuild::graph::unreferenced(lock, &requirements);
        if !unreferenced.is_empty() {
            println!();
            println!("unreferenced locked sources:");
            for source in unreferenced {
                println!("  {source}");
            }
        }
    }
    Ok(())
}

fn do_verify(common: &CommonArgs) -> Result<()> {
    let mut options = CompileOptions::new(common.root.clone());
    let lock = load_lockfile(&common.root.join("skillbuild.lock.json"))?
        .ok_or_else(|| SkillError::new("E_LOCKFILE_INVALID", "no skillbuild.lock.json"))?;
    // Resolve from the lockfile: verification checks the pinned commit, not
    // whatever the range resolves to today.
    options.lockfile = Some(lock.clone());
    options.offline = common.offline;
    let keys = skillbuild::signature::load_keys(&common.root)?;
    let mut verified = 0;
    let mut unsigned = 0;
    for (identity, entry) in &lock.sources {
        let reference = match &entry.commit {
            Some(commit) => format!("{identity}@sha:{commit}"),
            None => identity.clone(),
        };
        let source = resolve_import(&reference, &common.root, &options)?;
        let digest = skillbuild::digest::dir_digest(&source.dir)?;
        if digest != entry.integrity {
            return Err(SkillError::new(
                "E_INTEGRITY_MISMATCH",
                format!("{identity}: lockfile digest does not match the source"),
            ));
        }
        let signature = skillbuild::signature::load_signature(&source.dir)?;
        if common.require_signatures {
            skillbuild::signature::require_signature(identity, signature.as_ref())?;
        }
        let Some(signature) = signature else {
            unsigned += 1;
            continue;
        };
        let manifest_text =
            fs::read_to_string(source.dir.join("skillbuild.yaml")).map_err(|_| {
                SkillError::new(
                    "E_SIGNATURE_INVALID",
                    format!("{identity}: signature without skillbuild.yaml"),
                )
            })?;
        let public_key = keys.get(&signature.key_id).ok_or_else(|| {
            SkillError::new(
                "E_SIGNATURE_INVALID",
                format!("{identity}: unknown key id {:?}", signature.key_id),
            )
        })?;
        let entry_json = serde_json::to_value(entry)?;
        skillbuild::signature::verify(
            &manifest_text,
            &entry_json,
            &signature.signature,
            public_key,
        )?;
        verified += 1;
    }
    println!("{verified} verified, {unsigned} unsigned");
    Ok(())
}

fn cmd_verify(args: &[String]) -> Result<()> {
    let common = parse_common(args)?;
    do_verify(&common)
}

fn cmd_ci(args: &[String]) -> Result<()> {
    let common = parse_common(args)?;

    // 1. Frozen: every declared ref must be satisfied by the lockfile and
    //    every source must resolve at its pinned commit. Detecting upstream
    //    movement is `lock --check`'s job, not a merge gate's.
    let lock_path = common.root.join("skillbuild.lock.json");
    let lockfile = load_lockfile(&lock_path)?.ok_or_else(|| {
        SkillError::new(
            "E_LOCKFILE_INVALID",
            format!("no {}; run skillbuild lock", display_path(&lock_path)),
        )
    })?;
    let mut frozen = CompileOptions::new(common.root.clone());
    frozen.lockfile = Some(lockfile.clone());
    frozen.frozen = true;
    frozen.offline = common.offline;
    lock_workspace(&common.root, &frozen)?;

    // 2. Digests and signatures.
    do_verify(&common)?;

    // 3. Committed build artifacts must match a compile from the lockfile.
    let mut build_options = CompileOptions::new(common.root.clone());
    build_options.lockfile = Some(lockfile);
    build_options.offline = common.offline;
    build_options.bundle = common.bundle;
    let host_ctx = match &common.ctx {
        Some(path) => serde_json::from_str(&fs::read_to_string(path)?)?,
        None => json!({ "ctxVersion": "1.0" }),
    };
    let mut checked = 0;
    let out_root = common.root.join(&common.out);
    for dir in discover_skills(&common.root, Some(&out_root))? {
        let name = dir
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        if let Some(wanted) = &common.skill {
            if &name != wanted {
                continue;
            }
        }
        let artifact_path = out_root.join(&name).join("SKILL.md");
        if !artifact_path.is_file() {
            return Err(SkillError::new(
                "E_BUILD_DRIFT",
                format!(
                    "{}: artifact missing; run skillbuild build",
                    display_path(&artifact_path)
                ),
            ));
        }
        let compiled = compile_skill(
            &dir,
            Value::Object(common.params.clone()),
            &host_ctx,
            &build_options,
        )?;
        let committed = fs::read_to_string(&artifact_path)?;
        if committed != artifact(&dir, &compiled)? {
            return Err(SkillError::new(
                "E_BUILD_DRIFT",
                display_path(&artifact_path),
            ));
        }
        checked += 1;
    }
    println!("ci: ok ({checked} artifact(s) checked)");
    Ok(())
}

fn cmd_serve(args: &[String]) -> Result<()> {
    if args.len() > 1 || args.first().map(|a| a.starts_with('-')).unwrap_or(false) {
        return Err(SkillError::new(
            "E_CLI_USAGE",
            "usage: skillbuild serve [root]",
        ));
    }
    let root = args
        .first()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    let root = root
        .canonicalize()
        .map_err(|e| SkillError::new("E_FS_ERROR", format!("{}: {e}", root.display())))?;
    skillbuild::mcp::serve(&root)
}

fn cmd_wrap(args: &[String]) -> Result<()> {
    let mut skill_dir = None;
    let mut alias = None;
    let mut include = None;
    let mut exclude = Vec::new();
    let mut rename = Map::new();
    let mut root = PathBuf::from(".");
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--import" => {
                i += 1;
                alias =
                    Some(args.get(i).cloned().ok_or_else(|| {
                        SkillError::new("E_CLI_USAGE", "--import needs an alias")
                    })?);
            }
            "--include" => {
                i += 1;
                let value = args
                    .get(i)
                    .ok_or_else(|| SkillError::new("E_CLI_USAGE", "--include needs names"))?;
                include = Some(
                    value
                        .split(',')
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .collect(),
                );
            }
            "--exclude" => {
                i += 1;
                let value = args
                    .get(i)
                    .ok_or_else(|| SkillError::new("E_CLI_USAGE", "--exclude needs names"))?;
                exclude.extend(
                    value
                        .split(',')
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string),
                );
            }
            "--rename" => {
                i += 1;
                let value = args
                    .get(i)
                    .ok_or_else(|| SkillError::new("E_CLI_USAGE", "--rename needs child=parent"))?;
                let (child, parent) = value
                    .split_once('=')
                    .ok_or_else(|| SkillError::new("E_CLI_USAGE", "--rename needs child=parent"))?;
                rename.insert(child.to_string(), Value::String(parent.to_string()));
            }
            "--root" => {
                i += 1;
                root = PathBuf::from(
                    args.get(i)
                        .cloned()
                        .ok_or_else(|| SkillError::new("E_CLI_USAGE", "--root needs a path"))?,
                );
            }
            other if other.starts_with('-') => {
                return Err(SkillError::new(
                    "E_CLI_USAGE",
                    format!("unknown option {other:?} (try: skillbuild help wrap)"),
                ));
            }
            other => skill_dir = Some(PathBuf::from(other)),
        }
        i += 1;
    }
    let skill_dir = skill_dir
        .ok_or_else(|| SkillError::new("E_CLI_USAGE", "wrap needs a skill directory"))?
        .canonicalize()?;
    let root = root.canonicalize()?;
    let alias = alias.ok_or_else(|| SkillError::new("E_CLI_USAGE", "wrap needs --import"))?;
    let options = CompileOptions::new(root);
    let wrapped = skillbuild::wrap::wrap_import(
        &skill_dir,
        &alias,
        &options,
        &skillbuild::wrap::WrapOptions {
            include,
            exclude,
            rename,
        },
    )?;
    for warning in &wrapped.warnings {
        eprintln!("warning: {warning}");
    }
    let doc = json!({
        "params": wrapped.params,
        "imports": { alias.clone(): { "params": wrapped.import_params } },
    });
    println!("# generated by skillbuild wrap for import {alias:?}");
    println!(
        "# merge into {}/skillbuild.yaml (keep the import's ref and mode)",
        display_path(&skill_dir)
    );
    let yaml = serde_yaml_ng::to_string(&doc)
        .map_err(|e| SkillError::new("E_MANIFEST_INVALID", e.to_string()))?;
    print!("{yaml}");
    Ok(())
}
