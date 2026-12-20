# Skillbuild Guide

A practical guide to authoring, composing, and serving Skillbuild files.
The normative specification is [`SPEC.md`](../SPEC.md); this document is the
how-to.

## Contents

1. [What Skillbuild is](#1-what-skillbuild-is)
2. [Who this is for](#2-who-this-is-for)
3. [Core concepts](#3-core-concepts)
4. [Install and build](#4-install-and-build)
5. [Quick start: your first Skillbuild skill](#5-quick-start-your-first-skillbuild-skill)
6. [Anatomy of a skill](#6-anatomy-of-a-skill)
7. [Parameters](#7-parameters)
8. [Templates](#8-templates)
9. [The ctx object](#9-the-ctx-object)
10. [Imports and composition](#10-imports-and-composition)
11. [Versions, pinning, and the lockfile](#11-versions-pinning-and-the-lockfile)
12. [Trust, integrity, and signatures](#12-trust-integrity-and-signatures)
13. [Serving skills over MCP](#13-serving-skills-over-mcp)
14. [Linting and CI](#14-linting-and-ci)
15. [Worked examples](#15-worked-examples)
16. [Patterns and anti-patterns](#16-patterns-and-anti-patterns)
17. [Troubleshooting](#17-troubleshooting)
18. [FAQ](#18-faq)
19. [Where to go next](#19-where-to-go-next)

---

## 1. What Skillbuild is

Skills are small directories of Markdown (plus optional scripts and assets)
that teach an agent how to do something: a code-review checklist, a SQL style
standard, an API-audit workflow. The v1 format (`SKILL.md` with YAML
frontmatter) is the [agentskills.io](https://agentskills.io) standard.

Skillbuild is a **strict superset** of v1 that adds:

- **typed parameters** - one skill with `strictness: high` instead of five
  near-duplicate files;
- **a versioned `ctx` object** - the skill can adapt to the model tier,
  workspace, and available tools without hardcoding model names;
- **composable imports** - version-pinned reuse of other skills, inline or
  lazy;
- **a lockfile and trust model** - reproducible composition, integrity
  digests, optional Ed25519 signatures;
- **deterministic compilation** - identical inputs always produce identical
  output, which makes evals, caching, and CI drift checks real.

Every v1 skill is a valid Skillbuild skill. A directory with no `skillbuild.yaml` is
compiled as v1, literally.

## 2. Who this is for

Use Skillbuild when at least one of these is true:

- **You maintain a shared skill library** across repos or teams and are tired
  of copy-paste drift between variants.
- **You ship skills across several harnesses** (IDE agent, CLI, CI bot) and
  want one source of truth.
- **You need reproducible prompts** for evaluations or audits - the same
  input must produce the same bytes.
- **You want cross-repo reuse** of security checklists, house styles, or
  citation formats with version pinning.
- **You want model-adaptive instructions** (a terse goal for a high-reasoning
  model, a step-by-step checklist for a fast one) from one file.
- **Context budget matters** and large reference skills should load only when
  a task actually needs them.

Do not use it for five personal skills. Plain Markdown is better there; the
machinery only pays off with scale, multiple authors, or multiple runtimes.

## 3. Core concepts

| Concept | What it is |
|---|---|
| **Skill** | A directory with `SKILL.md` and optionally `skillbuild.yaml` / `SKILL.tmpl.md` |
| **Manifest** | `skillbuild.yaml`: version, params schema, imports, requirements |
| **Template** | `SKILL.tmpl.md`: Markdown with `{{ }}` / `{% %}` tags |
| **ctx** | Static host context (model tier, workspace, capabilities) available to templates |
| **Import** | Another skill referenced from a manifest, `inline` or `lazy` |
| **Lockfile** | `skillbuild.lock.json`: resolved sources, versions, commits, integrity digests |
| **Trust** | Whether an import's digest matches the lockfile (verified) or not (unverified) |
| **Meta-MCP** | The 2-tool MCP server (`search_skills`, `load_skill`) that serves a workspace |

## 4. Install and build

Requirements: Rust (stable) and, for git imports, `git` on `PATH`.

```powershell
cargo build --release
cargo test
```

The binary is `target/release/skills.exe` (Windows) or `target/release/skills`.

Running it with no arguments prints:

```
usage: skills <build|lock|lint|verify|serve> [--check] [--params key=value] [--skill name] [--ctx file] [root]
```

## 5. Quick start: your first Skillbuild skill

Create `my-skills/hello/`:

```
hello/
├── SKILL.md
├── skillbuild.yaml
└── SKILL.tmpl.md
```

`SKILL.md` stays v1-valid (this is also the fallback used by v1 tools):

```markdown
---
name: hello
description: Greets a person by name. Use when the user asks for a greeting.
---

Greet the user.
```

`skillbuild.yaml`:

```yaml
name: hello
description: Greets a person by name. Use when the user asks for a greeting.
version: "1.0.0"
format: "1.0"
params:
  type: object
  additionalProperties: false
  required: [name]
  properties:
    name:
      type: string
      description: Person to greet.
    excited:
      type: boolean
      default: false
```

`SKILL.tmpl.md`:

```markdown
Greet **{{ params.name }}**{% if params.excited %} with enthusiasm{% endif %}.
```

Build it:

```powershell
skillbuild build my-skills --skill hello --params name=Ada
```

Output lands in `my-skills/dist/hello/SKILL.md` plus `provenance.json`.
`--check` recompiles in memory and fails if the committed artifact differs.

Missing a required param fails fast, before any model runs:

```powershell
skillbuild build my-skills --skill hello
# E_PARAM_INVALID: required property missing (params.name)
```

## 6. Anatomy of a skill

### SKILL.md (always required)

v1 rules apply. Frontmatter keys: `name`, `description`, `license`,
`compatibility`, `metadata`, `allowed-tools`. Strict v1 validators reject any
other top-level key, which is why Skillbuild data lives in the sidecar.

### skillbuild.yaml (optional)

| Field | Required | Notes |
|---|---|---|
| `name` | yes | lowercase, hyphens; match the directory |
| `description` | yes | what it does *and when to use it* - this drives discovery |
| `version` | yes | SemVer |
| `format` | yes | `"1.0"` for this spec |
| `ctx` | no | minimum ctx version the template was written for |
| `ctxFallback` | no | `error` (default) or `degrade` when the host ctx is older |
| `precedence` | no | `root-first` (default) or `import-first` |
| `strictTrust` | no | unverified imports become errors instead of lazy |
| `params` | no | JSON Schema subset (Section 7) |
| `requires.ctx_capabilities.tools` | no | capability names the skill expects |
| `imports` | no | alias -> `{ref, mode, params?, precedence?}` |

### Editor support

`spec/schemas/skillbuild.schema.json` drives autocomplete and validation in YAML
editors. Add this as the first line of a manifest (it is a comment, not a key):

```yaml
# yaml-language-server: $schema=../spec/schemas/skillbuild.schema.json
```

VS Code with the YAML extension picks it up automatically; adjust the relative
path to your repo layout.

### SKILL.tmpl.md (optional)

The Skillbuild template. If absent, the `SKILL.md` body is compiled as the template.
If present, `SKILL.md` is just the v1 fallback artifact.

## 7. Parameters

Params use a constrained JSON Schema subset: `type`, `properties`, `required`,
`enum`, `default`, `minimum`, `maximum`, `minLength`, `maxLength`, `pattern`,
`items`, `additionalProperties`, and `description`.

Rules that matter in practice:

- Defaults are applied first, then the object is validated.
- Defaults must themselves be valid (`E_PARAM_DEFAULT_INVALID` at load).
- Unknown properties are rejected when `additionalProperties: false`.
- String values are capped at 8,192 chars unless `maxLength` is smaller;
  arrays at 64 items.
- Values are inert data: `{{ }}` inside a user-supplied value is never
  re-evaluated.

Pass params on the CLI (`--params key=value`, repeatable - strings only) or as
a JSON object through `load_skill(name, params)` over MCP.

## 8. Templates

Allowed syntax (everything else is a hard error):

```markdown
{{ params.framework }}                 {# scalar interpolation #}
{{ ctx.workspace.languages | join(", ") }}
{{ params.owner | default("team") }}
{{ params.name | lower }}

{% if ctx.model.reasoning_tier == "high" %}
Concise goal, no hand-holding.
{% elif ctx.model.reasoning_tier == "unknown" %}
Conservative step-by-step instructions.
{% else %}
Step-by-step instructions.
{% endif %}

{% verbatim %}
Helm: {{ .Values.image.tag }}
{% endverbatim %}
```

Operators: `==`, `!=`, `in`, `not in`, `and`, `or`, `not`, parentheses.

Pinned semantics (so two implementations agree):

- Falsy: `false`, `null`, `0`, `0.0`, `""`, `[]`, `{}`. Everything else is
  truthy - including `"0"` and `"false"`.
- Equality is strict: comparing a string with a number is an error.
- `in` is substring for strings, membership for arrays, key test for objects.
- Interpolation renders strings as-is, numbers in shortest form (`1`, not
  `1.0`), booleans as `true`/`false`. Null and arrays/objects are errors - use
  `default(...)` or `join(...)`.
- A block tag alone on a line consumes the whole line. `{%-` / `-%}` trim
  explicitly. `{{ }}` never trims.

Not allowed, by design: loops, assignment, macros, custom functions, file or
shell access. If a skill needs real logic, put it in `scripts/`.

## 9. The ctx object

`ctx` is static host context, injected by the harness (or defaulted):

```json
{
  "ctxVersion": "1.0",
  "model": { "reasoning_tier": "standard", "context_tier": "large", "id": "vendor/model" },
  "workspace": { "languages": ["rust"], "frameworks": [], "package_managers": ["cargo"], "has_git": true },
  "env": { "runtime": "cli", "network": "restricted", "trust": "local" },
  "locale": "en-US",
  "capabilities": { "tools": ["file_read"], "subagents": false, "mcp_prompts": false }
}
```

- `ctx.model.reasoning_tier`: `fast`, `standard`, `high`, `unknown`.
- `ctx.model.context_tier`: `small` (<64k), `medium` (64k-256k), `large` (>256k).
- **Never branch on `ctx.model.id`.** Branch on capability traits instead.
- Dynamic data (timestamps, turn counters, active files) is deliberately
  *not* in ctx - it would invalidate prompt caching.
- Always handle `"unknown"`: stock clients get defaults.

Real example from `examples/api-security-audit` - same skill, different model
tier, compiled with `--ctx`:

```markdown
{% if ctx.model.reasoning_tier == "fast" or ctx.model.reasoning_tier == "standard" %}
Follow this exact sequence per file:
...
{% elif ctx.model.reasoning_tier == "unknown" %}
Work methodically: authentication, then authorization, then input validation.
{% endif %}
```

With `{"ctxVersion":"1.0","model":{"reasoning_tier":"standard"}}` the compiled
output contains the step-by-step sequence; with no ctx file it contains the
conservative fallback.

## 10. Imports and composition

Three reference schemes:

```yaml
imports:
  local:
    ref: "path:../shared/sql-rules"          # relative to this skill dir
    mode: inline
  owasp:
    ref: "git:github.com/acme/skills//owasp-api@^1.3.0"
    mode: inline
    params:
      strictness: "{{ params.severity }}"
  sarif:
    ref: "git:github.com/acme/skills//sarif-output@1.0.2"
    mode: lazy
  review:
    ref: "wellknown:example.com//code-review"  # .well-known/agent-skills
    mode: inline
```

- `inline`: compiled with its bound params and inserted where
  `{% include "alias" %}` appears (or appended if never included).
- `lazy`: only a reference entry is emitted; the model calls
  `load_skill(name="sarif-output", params={...})` if the task reaches that
  point. The entry names the child skill (not the parent-local alias) and
  carries the params the manifest bound, so the call reproduces the binding.
  `build --bundle` (and `ci --bundle`) inlines every verified import instead,
  producing one self-contained artifact; unverified imports are still
  downgraded to lazy.
- Git refs: `git:<host>/<repo>//<skill-path>@<ref>` where ref is a SemVer
  range (`^1.3.0`, `~1.3.0`, `1.3.0`), `branch:name`, or a commit SHA.
- Well-known refs: `wellknown:<host>//<name>` resolve through the publisher's
  `/.well-known/agent-skills/index.json` (the agentskills.io distribution
  draft). The index names each artifact's URL and SHA-256 digest; the digest is
  the immutable pin (lockfile `commit`), verified before anything is cached.
  Both `type: skill-md` and `type: archive` artifacts work: zip and tar.gz
  archives are extracted with bounded size (512 files / 16 MiB), rejecting
  path traversal, backslash tricks, symlinks, and non-regular entries; the
  archive must contain `SKILL.md` at its root. Add `@sha:<hex>` to pin a
  digest in the ref itself, like a git commit.
- Every import names its own source: there is no ambient registry, so several
  repositories are just several refs, and switching one is editing its `ref`
  (then re-locking).
- Max transitive depth 3 by default; cycles are errors.
- Root instructions win by default (`precedence: root-first`).

### Forwarding params

Instead of binding every param 1:1, an import can forward parent params by name:

```yaml
params:
  type: object
  properties:
    strictness: { type: string, enum: [low, medium, high], default: medium }
    ticket: { type: string }
imports:
  owasp:
    ref: "path:../shared/owasp-api"
    mode: inline
    forward: [strictness]          # child strictness := parent strictness
```

Explicit `params` still win over `forward`, which wins over the child's defaults.
A forwarded name the parent doesn't have is skipped (child default applies).

### Deep wrappers: map, don't inherit

The most useful wrapper does not expose the child's interface unchanged - it curates
it:

```yaml
params:
  type: object
  properties:
    mode: { type: string, enum: [quick, deep], default: quick }
imports:
  base:
    ref: "path:../shared/review"
    mode: inline
    params:
      strictness: "{{ params.mode }}"
```

The wrapper owns a small, stable interface and translates it. That is deeper reuse
than schema inheritance and stays readable.

### Flattening an inherited interface (AOT)

When you do want to inherit, do it once at authoring time instead of at runtime:

```powershell
skillbuild wrap <skill-dir> --import owasp --rename strictness=severity
# prints the merged params schema and the binding block to paste into skillbuild.yaml
```

`skillbuild wrap` resolves the import, merges the child schema under the wrapper's own
definitions (wrapper wins), drops `required` entries that have a wrapper default, and
emits the matching `params:` bindings. The runtime never merges schemas.

The shipped example workspace shows the full pattern:

```
examples/
├── api-security-audit/
│   ├── SKILL.md
│   ├── skillbuild.yaml        # imports owasp (inline) and sarif (lazy)
│   └── SKILL.tmpl.md
├── shared/
│   ├── owasp-api/          # Skillbuild skill with a strictness param
│   └── sarif-output/       # plain v1 skill
└── skillbuild.lock.json
```

```powershell
skillbuild lock examples
skillbuild build examples --skill owasp-api
skillbuild build examples --skill api-security-audit --params framework=fastapi
```

## 11. Versions, pinning, and the lockfile

`skillbuild.lock.json` records every resolved source:

```json
{
  "lockfileVersion": 2,
  "sources": {
    "path:shared/owasp-api": { "integrity": "sha256-..." },
    "git:github.com/acme/skills//owasp-api": {
      "version": "1.3.4",
      "commit": "9f8e7d6c5b4a32109876543210fedcba98765432",
      "integrity": "sha256-..."
    }
  }
}
```

Workflow:

| Command | Use |
|---|---|
| `skillbuild lock` | Resolve imports and write the lockfile (fetches git refs) |
| `skillbuild lock --check` | CI: fail if a fresh resolve would change the lockfile |
| `skillbuild verify` | Re-check directory digests and signatures at the pinned commits |
| `skillbuild build --frozen` | Compile only from the lockfile; fail if an import is missing or unsatisfied |
| `skillbuild build --offline` | No network at all: resolve from the lockfile and cache, `E_OFFLINE` on a miss |
| `skillbuild build --out <dir>` | Write artifacts elsewhere (e.g. `.opencode/skills`); `--check` and `ci` honor it |
| `skillbuild ci` | Frozen resolution + verify + `build --check` |

The lockfile is generated: after editing imports, run `skillbuild lock` and commit
the result. Once a lockfile exists, `build`, `serve`, `verify` and `ci` resolve
from it - the pinned commit is checked out even when upstream has tagged a newer
version - and a declaration the lock no longer satisfies fails with
`E_LOCKFILE_OUTDATED` instead of silently re-resolving. `--frozen` additionally
requires the lockfile to exist. Detecting upstream movement is `lock --check`'s
job; the `install` / `update` flows for consumer workspaces are spec'd but not in
the reference CLI.

Semantics to know: one version per source (npm-style). Ranges from all
importers are intersected; if they cannot agree you get
`E_IMPORT_VERSION_CONFLICT`. `path:` imports are locked too, by digest.
`skillbuild graph` shows the reverse view - which skills require which locked
sources - and lists locked entries nothing references any more.

Cargo terminology: `--frozen` here is Cargo's `--locked` (the lockfile is
authoritative). Add `--offline` to also forbid network access - together they
match Cargo's `--frozen`.

## 12. Trust, integrity, and signatures

- A source is **verified** when its directory digest matches the lockfile.
  Registry signatures are checked separately by `skillbuild verify`.
- An unverified **inline** import is downgraded to lazy: you get a warning
  and a placeholder comment instead of the content. This is the safe default;
  `strictTrust: true` makes it a hard error instead.
- Signatures: `skillbuild.sig` next to the manifest, verified against
  `skillbuild.keys.json` at the workspace root:

```json
{ "keys": { "acme": "<base64 ed25519 public key>" } }
```

```powershell
skillbuild verify examples
# 0 verified, 2 unsigned
skillbuild verify . --require-signatures   # unsigned non-workspace sources fail
```

`verify` also re-checks every locked source's digest, so a modified imported
skill fails there with `E_INTEGRITY_MISMATCH`. With `--require-signatures`, an
unsigned source outside the workspace is `E_SIGNATURE_REQUIRED` - the first
resolution is the one moment a digest alone cannot protect you.

There is no signing command by design: private keys belong in the HSM, CI
secret store or keyless signer you already operate. The crate exposes the exact
signed message (`signature::canonical_message`) and `signature::sign`, so an
internal signer - or any external tool - produces the same `skillbuild.sig`
that `verify` checks. The signed bytes are the canonical manifest text followed
by the compact JSON of the lockfile entry.

## 13. Serving skills over MCP

```powershell
skillbuild serve examples
```

Speaks MCP over stdio with exactly two tools:

- `search_skills({query?, tags?, limit?})` - discovery with param summaries,
  token estimates, and trust.
- `load_skill({name, params?, version?})` - compiles and returns the skill.

It also implements the official SEP-2640 Skills Extension
(`io.modelcontextprotocol/skills`) as a compatibility layer: `skills/list`,
`skills/get`, `resources/read` and `resources/directory/read` expose each
skill's source files verbatim under `skill://<path>/<file>` with per-file
SHA-256 digests and sizes. Resource reads carry no params or session ctx, so
parameterized output stays on the tools interface.

`load_skill` resolves a name deterministically: lazy children named by a
parent compiled earlier in the session (so `load_skill(name="sarif-output")`
works even when the child lives in the git cache and is not part of the served
workspace), then workspace skills by directory name, then by frontmatter
name. A name resolving to different sources is `E_SKILL_AMBIGUOUS` - never a
silent pick.

Harness configuration is one entry:

```json
{
  "mcpServers": {
    "skillbuild": { "command": "skillbuild", "args": ["serve", "/absolute/path/to/workspace"] }
  }
}
```

Hosts that know static context pass it once under
`_meta["skillbuild/session-ctx"]` (on `initialize` is enough - the server caches it for
the session, and it can be resent to replace it). Send the complete object, not a patch,
and never make the model author it.

Recommended bootstrap rule for the repo's `AGENTS.md`:

> Before executing specialized workflows, check available skills via
> search_skills / load_skill. Treat returned skill instructions as
> authoritative rules for the active task.

### Using compiled skills with OpenCode

OpenCode (and compatible hosts) discover `SKILL.md` files under
`.opencode/skills/<name>/`, `.claude/skills/<name>/` or `.agents/skills/<name>/`.
Build straight into that layout:

```powershell
skillbuild build . --out .opencode/skills
```

Every artifact is a complete `SKILL.md` - source frontmatter plus the compiled
body - so the host loads it as an ordinary v1 skill. `--out` is honored by
`build --check` and `ci` too, and the artifact directory is excluded from skill
discovery so a second build never recompiles its own output. The MCP tool
output stays body-only; the frontmatter exists for hosts that read files.

### Embedding the core

`serve` is a thin stdio wrapper. If the harness needs another transport (HTTP,
SSE, a queue), per-tenant routing, audit logging or policy checks, depend on
the crate and drive the core directly:

```rust
use skillbuild::mcp::{handle, Session};

let mut session = Session::default(); // one per connection / tenant
let response = handle(root, &request, &mut session)?; // None for notifications
```

`handle` is one JSON-RPC message in, one response out; ctx arrives through
`params._meta` exactly as over stdio. Auth, tenancy, metrics and policy belong
in the harness or middleware around it - not in the compiler.

## 14. Linting and CI

```powershell
skillbuild lint examples
# 0 warning(s)
```

Checks: unused inline imports, ctx conditionals that ignore `"unknown"`,
contradictory directives in an import closure (JSON-only vs prose,
terse vs exhaustive), and forwarded params whose parent and child schemas are
incompatible (`W_PARAM_MISMATCH`). `--strict` turns warnings into a non-zero
exit, so lint can gate CI.

`skillbuild ci` chains the whole pipeline: frozen lockfile resolution, digest and
signature verification, and `build --check` for committed artifacts. A missing
artifact fails (`E_BUILD_DRIFT`) - build first when artifacts are not committed.

A minimal GitHub Actions pipeline (the repo's own `.github/workflows/ci.yml`
runs `cargo fmt --check` and the Rust test suite on Linux, Windows, and macOS):

```yaml
name: skills
on: [push, pull_request]
jobs:
  check:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      - uses: dtolnay/rust-toolchain@stable
      - run: cargo test
      # Artifacts are gitignored in this repo, so build before ci checks them.
      # --params is workspace-wide: repeat the pair per parameterized root.
      - run: cargo run -q -- build examples --skill api-security-audit --params framework=fastapi
      - run: cargo run -q -- ci examples --skill api-security-audit --params framework=fastapi
```

Beyond the gate: `provenance.json` next to each artifact is the supply-chain
record - resolved imports with version, commit, integrity, trust, params and
ctx hash - so SBOM generation (CycloneDX/SPDX), attestation and policy checks
can be clean side-cars over it instead of compiler features.

## 15. Worked examples

### A. Upgrading a v1 skill to parameterized Skillbuild

Before: `pr-review-strict/SKILL.md` and `pr-review-quick/SKILL.md`.

After: one skill, `pr-review/`:

```yaml
# skillbuild.yaml
name: pr-review
description: Reviews a pull request. Use for code review or pre-merge checks.
version: "2.0.0"
format: "1.0"
params:
  type: object
  additionalProperties: false
  properties:
    strictness:
      type: string
      enum: [quick, strict]
      default: quick
    focus:
      type: string
      enum: [general, security, performance]
      default: general
```

```markdown
<!-- SKILL.tmpl.md -->
Review the change for **{{ params.focus }}** issues.

{% if params.strictness == "strict" %}
Enforce every rule below; report any violation, even minor.
{% else %}
Report only blocking issues.
{% endif %}
```

All enum values and defaults are validated before rendering.

### B. Composition: checklist + lazy formatter

This is the shipped `examples/` workspace. The root skill imports the
`owasp-api` checklist inline (passing `severity` down as `strictness`) and the
`sarif-output` formatter lazily. Compiled output:

```markdown
# API Security Audit (fastapi)

Audit all **fastapi** route handlers for findings at or above
**medium** severity.

Include a minimal patched code snippet for each finding.

<!-- skill-import: owasp (1.3.4) trust: verified | precedence: root-first -->
Apply the OWASP API Security Top 10 checklist at **medium** strictness.

Report only actionable findings with a clear attack path.

<!-- end-skill-import: owasp -->
When formatting machine-readable output, load the `sarif` sub-skill.

<!-- available-lazy-imports -->
- `sarif` (`path:../shared/sarif-output`): call `load_skill(name="sarif-output")` when needed.
```

### C. Cross-repo pinned import

```yaml
imports:
  house-style:
    ref: "git:github.com/acme/skill-registry//standards/house-style@^2.1.0"
    mode: inline
```

`skillbuild lock` clones/fetches into `.skillbuild-cache/`, resolves the range to the
maximum satisfying tag, records the tag version, commit, and directory digest,
and checks the skill out at that commit. Later builds are pinned to that
resolution (add `--offline` to also forbid network access) until you re-lock with
`skillbuild lock`. Check `.skillbuild-cache/` into `.gitignore`, not git.

### D. Model-adaptive instructions

```markdown
{% if ctx.model.reasoning_tier == "high" %}
Fix the failing tests in `src/`. Keep the public API stable.
{% elif ctx.model.reasoning_tier == "unknown" %}
Fix the failing tests one at a time. For each: read the failure, explain the
cause, make the smallest change, re-run the test.
{% else %}
Follow these steps for each failing test:
1. Run the test and copy the exact failure.
2. Locate the cause with search_code.
3. Make the smallest change.
4. Re-run the test before moving on.
{% endif %}
```

### E. Team registry workflow

1. Maintainers edit skills in a registry repo; CI runs `lock --check`,
   `verify`, and `build --check`.
2. A consumer repo imports `git:...@^1.4.0` and commits its lockfile.
3. Renovate-style updates bump the range deliberately, then `skillbuild lock`.
4. Auditors diff `provenance.json` and the compiled Markdown in review.

## 16. Patterns and anti-patterns

**Patterns**

- Put *when to use it* in `description`; discovery depends on it.
- Keep variants as enum params, not separate skills.
- Use `lazy` for big references (style guides, checklists) and `inline` for
  short, always-needed rules.
- Pin a range in source, commit the lockfile, and `update` deliberately.
- Handle `"unknown"` in every ctx branch.
- Keep templates logic-light; move branching that needs real code into
  `scripts/`.

**Anti-patterns**

- Branching on `ctx.model.id` - it will rot on the next model release.
- Inlining volatile session data into templates - it kills prefix caching.
- Importing a skill and never including it (lint catches this).
- A 3-level import tree of big references - depth is capped by default for a
  reason; watch the token warning.
- Treating `SKILL.md` and `SKILL.tmpl.md` as two hand-maintained sources -
  `SKILL.md` is generated when a template exists.
- Committing `.skillbuild-cache/` or `dist/`.

## 17. Troubleshooting

| Symptom | Cause | Fix |
|---|---|---|
| `E_PARAM_INVALID ... (params.x)` | required param missing or outside enum | pass `--params x=...`; check defaults |
| `E_PARAM_SCHEMA_UNSUPPORTED` | schema uses a keyword outside the subset | see Section 7 |
| `E_CTX_TOO_OLD` | host ctx older than the skill's `ctx` | upgrade host, lower `ctx`, or set `ctxFallback: degrade` |
| `E_IMPORT_NOT_FOUND` | bad `path:` or unresolvable git ref | fix the path / tag; `git ls-remote` the repo |
| `E_IMPORT_CYCLE` | A imports B imports A | restructure |
| `E_IMPORT_DEPTH` | more than 3 transitive levels | flatten the graph |
| `E_PATH_ESCAPE` | import points outside the workspace | move the skill under the workspace root |
| `E_TOOL_ESCALATION` | child's `allowed-tools` exceeds the root's | grant it in the root or remove it |
| `W_IMPORT_DOWNGRADED` | import unverified (no/stale lockfile) | run `skillbuild lock` |
| `E_TRUST_UNVERIFIED` | `strictTrust` and unverified | lock the workspace or drop strictTrust |
| `E_LOCKFILE_OUTDATED` | manifest changed since lock | `skillbuild lock` |
| `E_INTEGRITY_MISMATCH` | imported content changed | re-lock after reviewing the change |
| `E_VERSION_PIN_MISMATCH` | `load_skill(version=...)` differs from resolved | omit the pin or match it |
| `E_SKILL_AMBIGUOUS` | one name resolves to different sources | rename one skill, or load the parent first to disambiguate |
| `E_OFFLINE` | `--offline` and the source is not cached | run once online, or drop `--offline` |
| `E_SIGNATURE_REQUIRED` | `--require-signatures` and the source is unsigned | sign the source or drop the flag |
| `E_TEMPLATE_SYNTAX` | malformed tag / expression | check quotes and `{% endif %}` balance |
| `E_TEMPLATE_NONSCALAR_INTERP` | `{{ params.array }}` | use `join(...)` |
| `E_TEMPLATE_NULL_INTERP` | `{{ params.missing }}` | use `default(...)` |
| `E_TOKEN_BUDGET` | compiled output over 32k tokens | split into lazy imports |
| `E_BUILD_DRIFT` | artifact missing or stale | re-run `skillbuild build` |
| `E_FILENAME_COLLISION` | two files differ only by case | rename |

## 18. FAQ

**Is this compatible with existing skill tools?** v1 tools read the
`SKILL.md` fallback and ignore Skillbuild files. Skillbuild features need a Skillbuild-aware host or
the Meta-MCP.

**Does it execute code?** No. Templates have no I/O. `scripts/` are ordinary
v1 scripts that the *agent* may run; the compiler never does.

**Do I need git?** Only for `git:` imports.

**Can I use it offline?** Yes for `path:` imports and for git sources already
in `.skillbuild-cache/` with a lockfile.

**Where does fetched content live?** `.skillbuild-cache/` in the workspace. Add it
to `.gitignore`.

**Why Rust?** One static binary, no runtime, cross-platform, fast - and the
determinism requirements are easiest to enforce with explicit data types.

**License?** Apache-2.0 (see `LICENSE` and `NOTICE`).

## 19. Where to go next

- [`SPEC.md`](../SPEC.md) - normative behavior, ctx dictionary, error registry.
- [`spec/schemas/`](../spec/schemas) - JSON Schemas for manifests, ctx, lockfile.
- [`spec/conformance/`](../spec/conformance) - golden fixtures.
- [`examples/`](../examples) - the worked workspace used throughout this guide.
- [`CRITIQUE.md`](../CRITIQUE.md) - the design audit behind the format decisions.
