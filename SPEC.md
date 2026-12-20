# Skillbuild Specification

Version 1.0 (draft). Supersedes 2.0-rc1. Normative keywords follow RFC 2119
(MUST, MUST NOT, SHOULD, MAY).

## 1. Scope & Conformance

Terminology: "v1" means the published agentskills.io format; "Skillbuild" means this
independent draft profile, which is not an official version of that standard.

This specification defines:

- the **skill source format**: `SKILL.md` plus optional `skillbuild.yaml` and
  `SKILL.tmpl.md` in one directory;
- the **static ctx contract** (`ctx`) that templates may read;
- **import, resolution, and lockfile** semantics;
- **trust and security** rules;
- an optional **Meta-MCP tool surface** for serving skills over MCP.

A **conforming compiler** MUST:

1. reproduce canonical output byte-for-byte for identical inputs (Section 8);
2. support format majors `N` and `N-1` (Section 2);
3. pass the shared conformance fixtures (Section 8.6).

A **conforming skill** is a directory containing a v1-valid `SKILL.md` and,
optionally, the Skillbuild files. A skill directory without `skillbuild.yaml` is a v1 skill
(format `1.0`) and MUST keep working unchanged.

## 2. Versioning

Three artifacts are versioned independently:

| Artifact | Field | Declared in | Changes when |
|---|---|---|---|
| Skill format (manifest + template grammar) | `format` | `skillbuild.yaml` | frontmatter fields, template syntax, import grammar |
| Context contract | `ctx` (skill) / `ctxVersion` (host payload) | manifest, ctx payload | fields added or removed from the ctx dictionary |
| Wire protocol | MCP capability `skillbuild` | MCP `initialize` | transport or tool surface changes |

All three use SemVer 2.0.0.

**Compatibility matrix.** For a skill declaring format major `N` and a compiler
implementing major `C`:

| Case | Behavior |
|---|---|
| `N == C` | Full support. |
| `N == C - 1` | MUST be supported. Warn on each deprecated construct used. |
| `N < C - 1` | MAY be supported; if not, `E_FORMAT_TOO_OLD`. |
| `N > C` | `E_FORMAT_TOO_NEW`, stating the minimum compiler version. |

**Deprecation.** A construct is deprecated in a minor release, keeps working through
the rest of that major, and is removable only in the next major. Compilers MUST warn
on deprecated constructs.

2.0-rc1's single `protocol` field is replaced by the three above (Section 15).

## 3. Directory Layout & v1 Compatibility

The agentskills.io v1 layout is unchanged: `SKILL.md` (required) with YAML
frontmatter keys `name`, `description`, `license`, `compatibility`, `metadata`,
`allowed-tools`, plus optional `scripts/`, `references/`, and `assets/` directories.
Strict v1 validators reject unknown top-level frontmatter keys, so Skillbuild data lives in
the sidecar, never in `SKILL.md` frontmatter.

```
api-security-audit/
├── SKILL.md           # Required. v1-valid fallback (or AOT-compiled default output)
├── skillbuild.yaml      # Optional. Enables Skillbuild params, ctx, imports
├── SKILL.tmpl.md      # Optional. Skillbuild template source (defaults to SKILL.md body)
├── scripts/           # Standard v1 executable scripts
├── references/        # Standard v1 reference docs
└── assets/            # Standard v1 static assets
```

**Loader resolution:**

1. No `skillbuild.yaml`: load as format `1.0`. The `SKILL.md` body is literal text
   with zero template evaluation; a `SKILL.tmpl.md` without a manifest is ignored.
2. `skillbuild.yaml` + `SKILL.tmpl.md`: compile the template. `SKILL.md` is the v1
   fallback and is a **build artifact** (Section 11), not a second source of truth.
3. `skillbuild.yaml`, no `SKILL.tmpl.md`: compile the `SKILL.md` body as the template.

The sidecar is self-describing (`name`, `description`), so discovery tooling can index
Skillbuild skills without parsing v1 frontmatter.

This is a **format-compatible** superset, not a behavior-compatible one: v1 tools
accept Skillbuild directories but ignore the sidecar.

## 4. Manifest (`skillbuild.yaml`)

Machine-readable schema: `spec/schemas/skillbuild.schema.json`.

| Field | Type | Required | Notes |
|---|---|---|---|
| `name` | string | yes | `^[a-z0-9]([a-z0-9-]{0,62}[a-z0-9])?$`; should match the directory |
| `description` | string | yes | 1-1024 chars |
| `version` | string | yes | SemVer 2.0.0 |
| `format` | string | yes | `MAJOR.MINOR` (Section 2) |
| `ctx` | string | no | Minimum ctx major/minor the template was authored against |
| `ctxFallback` | `error` \| `degrade` | no | Default `error` (Section 6.2) |
| `precedence` | `root-first` \| `import-first` | no | Default `root-first` |
| `strictTrust` | boolean | no | Upgrade unverified-import downgrades to errors |
| `params` | schema | no | Section 5 |
| `requires.ctx_capabilities.tools` | string[] | no | Canonical capability names |
| `imports.<alias>` | object | no | `ref` (required), `mode` (`inline`/`lazy`, required), `params`, `forward`, `precedence` |

Unknown fields are `E_MANIFEST_INVALID`. At most 32 imports. Import `params` values
are templates rendered in the parent scope before validation against the imported
skill's schema (Section 5.6).

```yaml
name: api-security-audit
description: Audits REST API endpoints for auth, injection, and validation flaws.
version: "1.2.0"
format: "1.0"
ctx: "1"
params:
  type: object
  additionalProperties: false
  required: [framework]
  properties:
    framework:
      type: string
      enum: [fastapi, express, rails]
imports:
  owasp:
    ref: "path:../shared/owasp-api"
    mode: inline
    params:
      strictness: "{{ params.severity | default(\"medium\") }}"
  sarif:
    ref: "git:github.com/acme/skills//sarif-output@^1.0.0"
    mode: lazy
precedence: root-first
```

## 5. Params

### 5.1 Keyword subset

Allowed JSON Schema (Draft 2020-12) keywords: `type` (`string`, `number`,
`integer`, `boolean`, `array`, `object`), `properties`, `required`, `enum`,
`default`, `minimum`, `maximum`, `minLength`, `maxLength`, `pattern`, `items`,
`additionalProperties`, and `description` (annotation only, max 1024 chars).

`$ref`, `$defs`, `format`, `oneOf`, `anyOf`, `allOf`, `not`, `if`/`then`/`else`,
`patternProperties`, `dependencies`, `const`, and anything else are
`E_PARAM_SCHEMA_UNSUPPORTED`. The subset is small enough for a few-hundred-line
validator in any language. It is differentially tested against a full Draft
2020-12 validator: for every supported keyword the reference compiler's verdict
matches the standard, and `integer` follows JSON Schema by accepting integral
floats (`2.0`).

### 5.2 Regex flavor

`pattern` uses ECMA-262 expressions with the `u` flag and JSON Schema semantics (a
partial match, not implicitly anchored). Invalid patterns are rejected at manifest
load. The reference compiler uses Rust's `regex` dialect, a documented subset of
ECMA-262; implementations MUST document any divergence.

### 5.3 Limits (host defaults)

| Item | Limit |
|---|---|
| params per schema | 64 |
| param schema size | 64 KiB |
| template file size | 256 KiB |
| string value (unless `maxLength`) | 8,192 chars |
| array value | 64 items |
| imports per skill | 32 |
| compiled output warning | 5,000 tokens (estimated `chars / 4`) |
| compiled output hard cap | 32,000 tokens (`E_TOKEN_BUDGET`) |

### 5.4 Defaults

Every `default` MUST validate against its own subschema at manifest load
(`E_PARAM_DEFAULT_INVALID`). Defaults are applied before input validation.

### 5.5 Fail-fast execution

Compilers apply defaults, then validate the resulting object, then evaluate the
template. Invalid input is `E_PARAM_INVALID` with a JSON path and no model
invocation. Param values are inert data: template tags inside user-supplied values
MUST NOT be re-evaluated.

### 5.6 Two-phase rendering across imports

Import bindings are themselves templates. Compilation evaluates them in topological
order: a node's params are validated before its template (and its imports) are
rendered. Errors are path-qualified (`imports.<alias>.params.<field>`).

## 6. ctx Contract

### 6.1 Static vs dynamic

To preserve KV/prefix caching, ctx is partitioned:

- **Static ctx** (compile time): safe to interpolate; part of the cache key.
- **Dynamic ctx** (ephemeral): turn counters, timestamps, user ids, active file
  lists. These MUST NOT appear in templates; hosts inject them into the runtime
  message stream outside the cached skill body.

### 6.2 Negotiation

The host sends a ctx payload with `ctxVersion`. For a skill declaring `ctx`:

1. Same major, host minor >= skill minor: pass through; unknown fields are ignored.
2. Same major, host minor < skill minor: fields added later are filled from the
   default dictionary; each defaulted field is recorded in provenance.
3. Host major > skill major: drop fields removed in the host major; record them.
4. Host major < skill major: `E_CTX_TOO_OLD` unless the skill declares
   `ctxFallback: degrade` (then case 2 applies with a warning).

A template may assume every dictionary field is present. `"unknown"` is a value,
not a missing field.

### 6.3 Canonical dictionary

Every field has a safe default so templates never crash on stock clients:

```json
{
  "ctxVersion": "1.0",
  "model": { "reasoning_tier": "unknown", "context_tier": "unknown", "id": "unknown" },
  "workspace": {
    "languages": [], "frameworks": [], "package_managers": [], "has_git": false
  },
  "env": { "runtime": "unknown", "network": "unknown", "trust": "unknown" },
  "locale": "unknown",
  "capabilities": { "tools": [], "subagents": false, "mcp_prompts": false }
}
```

| Namespace | Allowed values / types | Default |
|---|---|---|
| `ctx.model.reasoning_tier` | `fast`, `standard`, `high`, `unknown` | `unknown` |
| `ctx.model.context_tier` | `small` (< 64k), `medium` (64k-256k inclusive), `large` (> 256k), `unknown` | `unknown` |
| `ctx.model.id` | string; provenance/logging only | `unknown` |
| `ctx.workspace.*` | string arrays inferred from files/MCP roots; `has_git` boolean | `[]` / `false` |
| `ctx.env.runtime` | `ide`, `cli`, `ci`, `chat`, `unknown` | `unknown` |
| `ctx.env.network` | `none`, `restricted`, `full`, `unknown` | `unknown` |
| `ctx.env.trust` | `sandbox`, `local`, `ci`, `unknown` | `unknown` |
| `ctx.locale` | BCP 47 when known | `unknown` |
| `ctx.capabilities.tools` | canonical capability names (`file_read`, `shell_exec`, ...) | `[]` |

`env.trust` and `locale` are newer ctx additions; `model.id` exists for provenance.

### 6.4 `unknown` is a value

A conditional on a ctx enum that includes `"unknown"` MUST handle it explicitly, or
lint emits `W_CTX_UNKNOWN_FALLTHROUGH`. Recommended: an `elif` chain ending in a
conservative branch for `"unknown"`.

### 6.5 Capability traits, not model names

Templates MUST branch on capability traits (`ctx.model.reasoning_tier`,
`ctx.capabilities.tools`), never on exact model ids. `ctx.model.id` is for logs.

## 7. Template Language

### 7.1 Allowed syntax

- Scalar interpolation: `{{ params.framework }}`, `{{ ctx.env.runtime }}`.
- Allowlisted pure filters (exactly three):
  - `join("<sep>")` on arrays of scalars,
  - `default("<val>")` when a value is undefined or null,
  - `lower`.
- Static conditionals: `{% if <expr> %} ... {% elif <expr> %} ... {% else %} ... {% endif %}`.
- Operators: `==`, `!=`, `in`, `not in`, `and`, `or`, `not`, parentheses, and
  truthiness checks on `params.*` / `ctx.*`.
- Inline inclusion: `{% include "<alias>" %}` for an alias declared `mode: inline`.
- Literal escaping: `{% verbatim %} ... {% endverbatim %}`.

### 7.2 Banned constructs (hard compile errors)

Loops, variable assignment or mutation, macros/functions/lambdas/custom filters,
arbitrary attribute reflection, and file I/O, shell execution, or environment
lookups inside templates (delegate to `scripts/`).

### 7.3 Pinned semantics

**Truthiness:** `false`, `null`, `0`, `0.0`, `""`, `[]`, `{}` are falsy; every other
value (including `"0"` and `"false"`) is truthy.

**Equality and comparison:** strict, no type coercion. Comparing a string with a
number is `E_TEMPLATE_TYPE`. Ordering applies to numbers and strings only.

**`in`:** substring for strings, membership for arrays, key test for objects.

**Operator precedence:** `not` > `and` > `or`; comparisons bind tighter than `not`;
`and`/`or` short-circuit left to right.

**Interpolation:**

| Type | Rendered as |
|---|---|
| string | as-is |
| integer | decimal digits |
| number | shortest round-trip decimal (`1`, not `1.0`) |
| boolean | `true` / `false` |
| null / undefined | `E_TEMPLATE_NULL_INTERP` |
| array / object | `E_TEMPLATE_NONSCALAR_INTERP` |

**Filters:** unknown filters are `E_TEMPLATE_FILTER_UNKNOWN`; `default` substitutes
only for undefined or null (not empty strings); `lower` is locale-independent
Unicode lowercase; array elements joined by `join` follow the interpolation table.

### 7.4 Whitespace control

- A block tag alone on a line consumes the whole line.
- `{%-` and `-%}` trim adjacent whitespace explicitly.
- `{{ ... }}` never trims.

### 7.5 Relationship to Jinja2

The syntax is a subset of Jinja2. The reference compiler's test suite renders a
shared corpus through both its engine and `minijinja` and asserts identical output
for the supported subset. The intentional divergences, each pinned by a test:

- numbers interpolate as shortest round-trip (`1`, not `1.0`);
- `default` also substitutes for `null`, not only for undefined;
- comparisons never coerce types (a boolean is not equal to a number);
- block whitespace follows Section 7.4 literally: Jinja's `trim_blocks` /
  `lstrip_blocks` behavior is not implied, and `{%-` / `-%}` trim adjacent
  whitespace only.

These are test-enforced so neither engine can drift silently.

## 8. Canonical Output & Determinism

Given the same compiler version and the same inputs (skill files, lockfile,
validated params, static ctx), any conforming compiler MUST produce byte-identical
output on any platform. Cross-version output MAY differ; the cache key includes the
compiler version.

### 8.1 Input canonicalization

- UTF-8, no BOM, NFC-normalized text.
- CRLF and lone CR are read as LF.
- YAML 1.2 core schema, JSON-compatible subset. Anchors, aliases, and custom tags are
  prohibited; duplicate keys are errors. YAML 1.1 booleans (`yes`/`no`/`on`/`off`)
  MUST NOT be used.

### 8.2 Output canonical form

UTF-8, no BOM, LF, NFC, exactly one trailing newline, no compiler-introduced trailing
whitespace.

### 8.3 Compile cache key

At minimum: compiler + template-semantics version, format version, every resolved
lockfile entry, canonical static ctx, validated params. Dynamic session data MUST NOT
enter the key.

### 8.4 Provenance artifact

Compilers emit `provenance.json` next to the compiled Markdown (never inside the
prompt). It records: compiler name/version, format, ctx version + hash, defaulted and
dropped ctx fields, resolved imports (alias, source, version, commit, integrity,
trust, mode, precedence), and param values with secrets redacted. Determinism applies
to it too.

### 8.5 Conformance suite

Format: `spec/conformance/README.md`. An implementation conforms only if every
fixture reproduces byte-for-byte.

## 9. Imports, Resolution & Lockfile

### 9.1 Load modes

- `inline`: compiled eagerly with bound params and inserted where the include
  appears (or appended if the template never includes it).
- `lazy`: not inlined. The compiled output gets a compact reference entry with the
  child skill name (not the parent-local alias), pinned source, resolved version,
  and any params bound by the manifest, so the model can reproduce the binding
  when it calls `load_skill`.

### 9.1.1 Param forwarding

An import MAY declare `forward` to pass parent params into the child by name:

```yaml
imports:
  owasp:
    ref: "..."
    mode: inline
    forward: [strictness]                  # child strictness := parent strictness
  sarif:
    ref: "..."
    mode: lazy
    forward: { format: output_format }      # child format := parent output_format
```

Binding precedence: explicit `params` > `forward` > child defaults. Forwarding only
fills values the child did not receive explicitly; a missing parent value is skipped
and the child default applies. The parent MUST declare every forwarded source param
in its own schema, so the wrapper interface stays local and reviewable.

Deliberately NOT part of the format: namespaced params (`owasp.strictness`) and
`forward: all`. Both trade reviewability for a few saved lines. Schema inheritance
(`wraps` / `include`) is an authoring-time operation (Section 11), never a runtime
merge.

### 9.2 Reference grammar

```
ref        = path-ref / git-ref / wellknown-ref
path-ref   = "path:" relative-path
git-ref    = "git:" host "/" repo-path "//" [ skill-path ] "@" ref-spec
wellknown-ref = "wellknown:" host "//" skill-name [ "@sha:" 64HEX ]
host       = segment *( "." segment )
repo-path  = segment *( "/" segment )
skill-path = segment *( "/" segment )
skill-name = 1*( %x61-7A / DIGIT / "-" )
segment    = 1*( ALPHA / DIGIT / "." / "_" / "-" / "~" )
ref-spec   = semver-range / "branch:" branch-name / [ "sha:" ] commit-hex
commit-hex = 7*40( HEXDIG )
```

Normalization:

1. The repo/skill boundary is the first `//` after the host; the ref is everything
   after the last `@` (skill paths MUST NOT contain `@`).
2. Hosts are lowercased; repo and skill paths are case-sensitive.
3. No trailing slashes; empty skill path means the repository root.
4. No percent-encoding, default ports, or `git+` prefixes.
5. A SemVer range is a range; 7-40 hex is a commit; branches MUST be written
   `branch:name` and are resolved to a commit at lock time.
6. `path:` references are relative to the declaring skill directory, use `/`, and
   MUST NOT escape the workspace root (Section 10.3).
7. `wellknown:` references resolve through the publisher's
   `<origin>/.well-known/agent-skills/index.json` (agentskills.io distribution
   draft). The index entry's `digest` is verified against the fetched artifact;
   it is the immutable pin, stored in the lockfile entry's `commit`. A `@sha:`
   pin in the ref must agree with the lockfile.

Canonical reference string (used in messages and provenance): the normalized source
without the ref, e.g. `git:github.com/acme/skills//owasp-api`,
`wellknown:example.com//code-review`, or `path:../shared/sql-rules`.

### 9.3 Resolution

Single version per source (npm-style), not multi-version:

1. Group all declarations by canonical source identity.
2. Resolve to the maximum version satisfying the intersection of all ranges.
3. Empty intersection: `E_IMPORT_VERSION_CONFLICT`, listing each requirer and range.
4. A pinned commit must satisfy all other ranges or it is the same conflict.
5. Compile each `(source, version, rendered params)` tuple once; aliases are
   deduplicated but each include site keeps its own banner.
6. Digest-addressed sources (`wellknown:`) have no version range: the published
   artifact digest is the pin, and a locked digest resolves from cache without
   the network. A changed upstream digest against a lockfile entry is
   `E_LOCKFILE_OUTDATED`; a digest that disagrees with the fetched bytes is
   `E_INTEGRITY_MISMATCH`.

### 9.4 Composition guardrails

1. **DAG**: circular imports fail immediately (`E_IMPORT_CYCLE`).
2. **Depth**: default maximum transitive depth 3 (`E_IMPORT_DEPTH`).
3. **Token budget**: warn above 5,000 estimated tokens, hard cap 32,000
   (`E_TOKEN_BUDGET`).
4. **Precedence**: `root-first` is the default and the only default. `import-first`
   is opt-in per import and rejected for unverified imports. Inline imports are
   wrapped in scoped delimiters stating that the parent overrides conflicts.
5. **Tool monotonicity**: an imported skill MUST NOT expand the root skill's
   `allowed-tools` (`E_TOOL_ESCALATION`).

### 9.5 Lockfile (`skillbuild.lock.json`)

Keyed by canonical source identity, not by range string:

```json
{
  "lockfileVersion": 2,
  "sources": {
    "git:github.com/acme/skills//owasp-api": {
      "version": "1.3.4",
      "commit": "9f8e7d6c5b4a32109876543210fedcba98765432",
      "integrity": "sha256-47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU="
    },
    "path:examples/shared/sql-rules": { "integrity": "sha256-Kq3z..." }
  }
}
```

`path:` keys are canonical **workspace-relative** paths (not relative to the
declaring skill), so two skills importing one directory share an entry. For
digest-addressed sources (`wellknown:`) `version` is absent and `commit` holds
the artifact SHA-256. A reader MUST reject a `lockfileVersion` it does not
support (`E_LOCKFILE_INVALID`); v1 lockfiles are regenerated by `skillbuild lock`.

| Command | Behavior |
|---|---|
| `skillbuild lock` | Resolve fresh (max-satisfying), fetch into the local store, rewrite the lockfile. This is the install / update-all flow. |
| `skillbuild ci` / `--frozen` / `--offline` | Never writes. `E_LOCKFILE_OUTDATED` if a manifest range is unsatisfied or a source is missing; `--offline` forbids fetching (`E_OFFLINE`). |
| `skillbuild verify [--require-signatures]` | Check signatures and directory digests; with the flag, an unsigned non-workspace source is `E_SIGNATURE_REQUIRED`. |

Selective per-alias update is not in the reference CLI; `lock` re-resolves everything.

The lockfile is generated: on merge conflicts, delete it and re-run install.

### 9.6 Canonical directory digest

```
digest(D)  = "sha256-" base64( SHA256( header || records ) )
header     = "skillbuild-dir-v1\n"
record(f)  = hex( SHA256( path || 0x00 || decimal(size) || 0x00 || hex( SHA256(content) ) ) ) || "\n"
```

1. Enumerate files recursively; paths are relative, `/`-separated, NFC, sorted by
   UTF-8 bytes.
2. Symlinks are recorded as link records (`path || 0x00 || "L" || target`) and never
   followed; escaping targets are `E_PATH_ESCAPE`. FIFOs, devices, and sockets are
   `E_UNSUPPORTED_FILE`.
3. Exclude `.git/**` and paths matched by a root `.skillbuildignore` (gitignore syntax;
   the reference implementation supports `*` and `?` only).
4. Permission bits are not part of the digest; content is the security boundary.
5. Paths colliding case-insensitively are `E_FILENAME_COLLISION`.
6. Empty directory: the header-only digest.
7. Content is hashed after read-time canonicalization (Section 8.1).

## 10. Trust & Security

### 10.1 Source classes

| Source class | Determined by | Baseline trust |
|---|---|---|
| `workspace` | `path:` resolving under the workspace root | verified if digest matches lockfile |
| `registry` | host on the allowlist | verified only if signature verifies AND digest matches |
| `remote` | anything else | unverified |

### 10.2 Instruction-authority rules

1. Unverified imports MUST NOT be inlined. An `inline` import that is unverified is downgraded to `lazy` with `W_IMPORT_DOWNGRADED` (or `E_TRUST_UNVERIFIED` under `strictTrust`). If the template includes the alias, the include site renders a quarantine placeholder comment naming the alias and the `load_skill` call; it never fails silently and never injects unverified text.
2. Every inlined import is wrapped in open/close delimiters stating alias, resolved version, trust, and precedence, e.g.
   `<!-- skill-import: owasp (1.3.4) trust: verified | precedence: root-first -->` ... `<!-- end-skill-import: owasp -->`.
3. Unverified lazy imports, when loaded at runtime, are quarantined as untrusted data and MUST NOT be promoted to user/developer authority.
4. A post-compile check verifies matched delimiters and banners (`E_IMPORT_DELIMITER`).
5. `root-first` is the only default; `import-first` is opt-in per import.

### 10.3 Path resolution

Resolve the workspace root from MCP roots or cwd, canonicalize it, resolve the target through symlinks, and require the real path to stay under the root. Prefix comparison is case-insensitive on case-insensitive filesystems. Drive-relative and UNC paths are rejected (`E_PATH_ESCAPE`).

### 10.4 Network and execution

- Fetch only from allowlisted `registry` hosts; `remote` sources require explicit config.
- Verify integrity against the lockfile before parsing. For immutable sources (a pinned commit) a mismatch is always `E_INTEGRITY_MISMATCH`. For mutable workspace paths it marks the import unverified instead (Section 10.2), so development continues under `W_IMPORT_DOWNGRADED` rather than failing on every edit.
- Offline mode resolves exclusively from the lockfile and cache.
- Compilers MUST NOT execute imported scripts at compile time.

### 10.5 Signatures

Registry manifests MAY carry a detached Ed25519 signature over the canonical
`skillbuild.yaml` bytes plus the lockfile entry; `skillbuild verify` checks it against a
configured key set. Workspace skills need no signature. Clients MAY require
signatures for non-workspace sources (`verify --require-signatures`), which closes
the first-resolution trust gap; workspace (`path:`) sources stay exempt.

The signed message is the canonical manifest text (UTF-8, NFC, LF, exactly one
trailing newline) followed by the compact canonical JSON of the lockfile entry.
Signature and key files: `skillbuild.sig` (`{"keyId": "...", "signature": "<base64>"}`)
and `skillbuild.keys.json` (`{"keys": {"<keyId>": "<base64 public key>"}}`).

## 11. Build Workflow

| Command | Behavior |
|---|---|
| `skillbuild build` | Compile every skill; write `<out>/<skill>/SKILL.md` and `provenance.json` (default out is `dist`). The written artifact is the complete skill: source frontmatter (completed with `name`/`description` when missing) plus the compiled body, so it is itself a valid v1 `SKILL.md`. `--frozen` (alias `--locked`) requires every import to resolve from the lockfile; `--offline` forbids all network access and resolves from the lockfile and cache only (`E_OFFLINE` on a cache miss); `--bundle` inlines every verified import into one self-contained artifact; `--out` selects the artifact directory. |
| `skillbuild build --check` | Compile in memory and byte-compare with committed artifacts; drift is `E_BUILD_DRIFT`. Writes nothing. |
| `skillbuild wrap <dir> --import <alias>` | Authoring-time flattening (Section 9.1.1): print the merged params schema and the binding block to paste into the manifest. Supports `--include`, `--exclude`, `--rename child=parent`, `--root`. Warns (`W_PARAM_SHADOW`) when a wrapper param overrides an import param of the same name with a different schema. |
| `skillbuild ci` | One-command pipeline: frozen lockfile resolution (Section 9.5) -> `verify` -> `build --check` from the lockfile. A missing artifact is `E_BUILD_DRIFT`, not a silent skip. |
| `skillbuild verify` | Section 10.5: re-check every locked source's digest and signature (`--require-signatures`). |
| `skillbuild graph` | Read-only audit: which skills require which locked sources, plus locked entries nothing references. |
| `skillbuild lint` | Section 12. |

Recommended CI pipeline: `skillbuild ci` → conformance suite. Run `lock --check`
separately (e.g. a scheduled job) to detect upstream movement - it fails by
design when a newer version satisfies a range, which should not block unrelated
merges.

## 12. Lint

Warnings, sorted by (skill, check, location):

1. `W_SKILL_CONTRADICTION`: opposing directives across a compiled closure. Detected: JSON-only vs prose output, and terse vs exhaustive output (including a skill contradicting itself). Tool "required vs forbidden" and severity-threshold inversion have no sound signal in the format yet - there is no `forbids` concept, and threshold params are not identifiable generically - so they are deliberately not detected rather than guessed.
2. `W_CTX_UNKNOWN_FALLTHROUGH` (Section 6.4).
3. `W_IMPORT_UNUSED`: a declared inline import never included or appended.
4. `W_PRECEDENCE_BANNER_MISSING`: an import block without a precedence banner.
5. `W_PARAM_MISMATCH`: a forwarded param whose parent and child schemas are incompatible (different JSON types, or disjoint enums). Conservative by design: only unambiguous mismatches are reported.

Lint never rewrites. Exit code is 0 unless `--strict`.

## 13. Meta-MCP Tool Surface

Two tools is the surface. Tools are the primary contract (universal MCP support, full
JSON Schema arguments); MCP prompts are an optional bonus for slash-command UIs.

### 13.1 `search_skills`

Input: `{ "query": string?, "tags": string[]?, "limit": integer? }` (default 10,
max 50).

Output: an array of `{ name, description, version, params: [{name, type, required, enum?, default?, minimum?, maximum?, description?}], tokenEstimate, score, trust }`, sorted by score descending then name ascending.

### 13.2 `load_skill`

Input: `{ "name": string, "params": object?, "version": string? }`. A pin MUST equal
the lockfile-resolved version (`E_VERSION_PIN_MISMATCH`).

Name resolution is deterministic and never guesses. Lazy children named by a parent
compiled earlier in the same session resolve first (so a hint stays loadable even when
the child lives outside the served workspace, e.g. in the git cache); then workspace
skills by directory name, then by frontmatter name. A name that resolves to different
sources is `E_SKILL_AMBIGUOUS`.

Success: `{ "markdown": string, "meta": { version, source, trust, tokenEstimate, imports: [{alias, ref, mode, trust}] } }`.

Failure is a structured envelope so the model can repair in one turn:

```json
{ "error": { "code": "E_PARAM_INVALID", "path": "params.framework",
             "message": "...", "expected": "enum[fastapi, express, rails]", "got": "\"django\"" } }
```

### 13.3 Session ctx

Capability name: `skillbuild/session-ctx`, carried in MCP `_meta`. It is
session-scoped: hosts SHOULD send it once (on `initialize`) and MAY resend it to
replace the session value; servers MUST cache the latest value and MUST NOT require it
on every call. Models MUST NOT be asked to author it - it is host-injected metadata,
not a task param. When absent, the Section 6.3 defaults apply. Hosts that send it MUST
send the complete static ctx object, never partial patches, so the cache key is well
defined.

### 13.4 Authority placement

The same compiled skill can be delivered as a user turn (MCP prompt; high
instruction authority, no extra round-trip, but manual discovery) or as a
`tool_result` (MCP tool; automatic discovery and lazy composition, but lower
authority and pruned first during compaction). Production harnesses should expose
both from one server, promote trusted skills to a durable instruction block, and
quarantine untrusted ones.

### 13.5 SEP-2640 Skills Extension (resources)

The reference server also implements the official MCP Skills Extension
(`io.modelcontextprotocol/skills`, SEP-2640) as a compatibility layer:

- `skills/list` and `skills/get` enumerate skills as
  `skill://<path>/<file>` resources with verbatim `SKILL.md` frontmatter and
  per-file `sha256:` digests + sizes.
- `resources/read` serves the skill's source files **verbatim** - never compiled
  output - because SEP-2640 hosts verify digests and frontmatter identity. A
  nested skill's `SKILL.md` is ordinary content from its parent's perspective.
- `resources/directory/read` (`directoryRead: true`) lists direct children of a
  directory resource; directories are `inode/directory`.
- Hidden files and directories are never served (the likeliest place for local
  secrets), and a skill exceeding the SEP limits (512 resources, 16 MiB) is
  omitted from the extension with a stderr warning.

Parameterized, ctx-aware output remains on the tools surface: the resources
interface carries no params or session ctx, by SEP-2640's design.

## 14. Error Registry

`Ref` = enforced by the reference compiler in `src/`.

| Code | Meaning | Ref |
|---|---|---|
| `E_VERSION_CONFLICT` | 2.0-rc1 `protocol` mixed with 1.0 version fields | no |
| `E_FORMAT_TOO_NEW` / `E_FORMAT_TOO_OLD` | format major outside the supported range | no |
| `E_CTX_TOO_OLD` | host ctx major below the skill minimum without degrade opt-in | yes |
| `E_ENCODING_INVALID` | input is not valid UTF-8 | no |
| `E_YAML_UNSUPPORTED` | YAML outside the allowed subset (including duplicate keys) | yes |
| `E_JSON_INVALID` | malformed JSON input | yes |
| `E_MANIFEST_INVALID` | manifest violates Section 4 | yes |
| `E_SKILL_NOT_FOUND` | no `SKILL.md` at the path | yes |
| `E_FS_ERROR` | filesystem failure | yes |
| `E_LOCKFILE_INVALID` | lockfile unreadable or malformed | yes |
| `E_LOCKFILE_OUTDATED` | frozen install with unsatisfied ranges | yes |
| `E_TEMPLATE_SYNTAX` | template parse error | yes |
| `E_TEMPLATE_TYPE` | comparison across incompatible types | yes |
| `E_TEMPLATE_NULL_INTERP` | null/undefined interpolation | yes |
| `E_TEMPLATE_NONSCALAR_INTERP` | array/object interpolation without a filter | yes |
| `E_TEMPLATE_FILTER_UNKNOWN` | filter outside the allowlist | yes |
| `E_TEMPLATE_INCLUDE_UNKNOWN` | include of an undeclared or lazy alias | yes |
| `E_PARAM_INVALID` | argument fails params validation | yes |
| `E_PARAM_DEFAULT_INVALID` | a default fails its own subschema | yes |
| `E_PARAM_SCHEMA_UNSUPPORTED` | keyword outside the subset, or bad pattern | yes |
| `E_LIMIT_EXCEEDED` | a Section 5.3 limit is exceeded | yes |
| `E_PATH_ESCAPE` | import resolves outside the workspace root | yes |
| `E_IMPORT_NOT_FOUND` | import target does not exist | yes |
| `E_IMPORT_CYCLE` | import graph is not a DAG | yes |
| `E_IMPORT_DEPTH` | transitive depth above the limit | yes |
| `E_IMPORT_DELIMITER` | missing/mismatched import delimiters or banner | no |
| `E_IMPORT_VERSION_CONFLICT` | no version satisfies all ranges | no |
| `E_INTEGRITY_MISMATCH` | content does not match the lockfile digest | no (immutable sources fail; mutable downgrade) |
| `E_TOOL_ESCALATION` | import expands root tool permissions | yes |
| `E_TRUST_UNVERIFIED` | strict trust and an unverified import | yes |
| `E_REF_SYNTAX` | reference violates the Section 9.2 grammar | partial (`E_REF_UNSUPPORTED`) |
| `E_REF_UNSUPPORTED` | scheme not supported by this resolver | yes |
| `E_VERSION_PIN_MISMATCH` | `load_skill` pin differs from the resolved version | yes |
| `E_SKILL_AMBIGUOUS` | one skill name resolves to different sources | yes |
| `E_OFFLINE` | `--offline` and a source is not in the cache | yes |
| `E_SIGNATURE_REQUIRED` | `--require-signatures` and a non-workspace source is unsigned | yes |
| `E_TOOL_UNKNOWN` | unknown MCP tool name | yes |
| `E_RESOURCE_NOT_FOUND` | unknown MCP resource or directory URI (SEP-2640 layer) | yes |
| `E_BUILD_DRIFT` | committed artifact missing or differs from recompiled output | yes |
| `E_FILENAME_COLLISION` | paths collide case-insensitively | yes |
| `E_UNSUPPORTED_FILE` | FIFO/device/socket in a skill directory | yes |
| `E_SIGNATURE_INVALID` | registry signature fails | no |
| `E_TOKEN_BUDGET` | compiled output above the hard cap | yes |
| `E_CLI_USAGE` | invalid CLI arguments | yes |

Warnings: `W_CTX_UNKNOWN_FALLTHROUGH` (yes), `W_IMPORT_DOWNGRADED` (yes),
`W_TOKEN_BUDGET` (yes), `W_DEPRECATED` (no), `W_SKILL_CONTRADICTION` (no),
`W_IMPORT_UNUSED` (yes), `W_PRECEDENCE_BANNER_MISSING` (no).

## 15. Migration from the 2.0-rc1 draft

The pre-public drafts were numbered 2.0-rc1 and 2.1; this is the first public
release and is renumbered 1.0. From the last draft:

- `protocol: "2.0"` is read as `format: "2.0"` + `ctx: "2.0"`. Mixing `protocol` with
  the new fields is `E_VERSION_CONFLICT`.
- Lockfile v1 (keyed by range string) is migrated to the Skillbuild lockfile (keyed by
  source identity); `path:` entries are re-keyed to workspace-relative paths.
- `imports.<alias>.ref` keeps its string form; the grammar's `//` separator is
  mandatory for `git:` references.
- Import banners now include trust and precedence.

## 16. Unverified & Open Items

- Ecosystem status claims from the source design document were not independently verified (community servers, RFC numbers), except SEP-2640, now confirmed as the official MCP Skills Extension (`io.modelcontextprotocol/skills`) serving skills as resources; `serve` implements both the extension and the tools surface. Re-check the rest before relying on them.
- The `pattern` regex dialect and the reference compiler's Rust regex subset diverge from full ECMA-262.
- Deeper lint detectors (tool conflicts, severity inversion) and a signing CLI remain unimplemented.
- `.well-known/agent-skills` support follows the 0.2.0 draft index (the agentskills.io distribution proposal); field names may move before it is final.
