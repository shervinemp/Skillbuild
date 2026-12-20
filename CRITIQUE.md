# Audit: "Designing Skills v2" (draft 2.0-rc1)

> **Status: historical.** This audit reviewed the 2.0-rc1 draft. The shipped design is
> format 1.0 - see `SPEC.md` for the normative text and `docs/GUIDE.md` for usage.
> Later fixes are in the git history; this file is kept as the original review record.

Source: `Designing Skills v2.pdf` (15-page design conversation + draft spec).
Scope: design review of the proposed Skillbuild format, `ctx` contract, import/lockfile
model, Meta-MCP runtime, and the 2.0-rc1 draft specification.

## Verdict

The architecture is sound at its core: deterministic compile-once, a strict superset of
agentskills.io, restricted templates, and a thin tools-first Meta-MCP is the right shape.
The draft spec is a good skeleton but not yet implementable without the implementer
making a dozen decisions the spec should make. The biggest gaps are **versioning
semantics**, **security/trust**, and **determinism detail**.

What's genuinely strong:

- The **static/dynamic ctx split** is the most valuable idea in the document; it is what
  keeps prefix caching intact.
- **AOT compile-once, run-deterministic**, and rejecting the live meta-LLM proxy, is
  correct reasoning.
- **Superset + sidecar** is the right adoption strategy, and the "one protocol adapter"
  exit ramp is a smart hedge.

Severity legend: **CRITICAL** = blocks production use of untrusted skills,
**MAJOR** = two conforming implementations would diverge or a core promise is
unenforceable, **MINOR** = polish / ambiguity.

---

## 1. Versioning model

**F1 (MAJOR) - One `protocol: "2.0"` field is doing three jobs.** It conflates (a) the
skill source/manifest format, (b) the `ctx` contract, and (c) the wire/runtime protocol.
These evolve at completely different rates: adding `ctx.workspace.has_git` should not
invalidate every skill. *Fix:* split into `skillFormatVersion`, `ctxVersion`, and a
separate MCP-level capability name.

**F2 (MAJOR) - No compatibility matrix or deprecation policy.** What must a 2.0
compiler do when handed a newer ctx payload? Are unknown ctx fields ignored or a compile
error? Is there an N-1 support rule? Without this, "protocol-versioned ctx" buys forward
compatibility in name only. *Fix:* unknown ctx fields ignored; unknown manifest fields
are errors under a strict flag; host must support the skill's major and any minor
>= declared.

**F3 (MINOR) - `protocol` appears twice (manifest and ctx JSON) with no rule for
disagreement.** Define which wins or make disagreement a validation error.

## 2. Source of truth & v1 compatibility

**F4 (MAJOR) - Triple source of truth.** `SKILL.md`, `skillbuild.yaml`, and
`SKILL.tmpl.md` overlap, and nothing enforces that the "v1 fallback (generated via
skillbuild build or hand-authored)" actually matches the compiled output. Hand-authored
fallbacks drift within a week. *Fix:* `skillbuild build --check` in CI comparing a recorded
digest of the compiled artifact against the committed `SKILL.md`, plus an artifact
digest in the lockfile.

**F5 (MAJOR) - The manifest can't stand alone.** `skillbuild.yaml` has no `name` or
`description`, so the embedder/search corpus indexes only the v1 frontmatter and cannot
see the Skillbuild surface (params, import summaries). *Fix:* make the sidecar self-describing
and define which description wins for discovery.

**F6 (MINOR) - Loader rules have a hole.** `SKILL.tmpl.md` present but `skillbuild.yaml`
absent is undefined. Also "strict superset" is *format*-compatible, not
*behavior*-compatible: v1 tooling silently ignores Skillbuild semantics. State this explicitly
so nobody expects v1 hosts to honor `params`.

## 3. Params & template semantics

**F7 (MAJOR) - Two-phase rendering order is unspecified.** Import params are
themselves templated (`strictness: "{{ params.severity }}"`), so compilation is
render -> validate -> render across the import graph. Define topological evaluation
order, where validation happens per node, path-qualified errors
(`imports.owasp.params.strictness`), and exactly what "template tags in user values MUST
NOT be re-evaluated" means at each phase.

**F8 (MAJOR) - JSON Schema subset gaps.** `pattern` has no defined regex flavor
(ECMA-262 vs RE2 breaks cross-language determinism); `default` values are not required
to validate against their own schema; there are no size caps (maxLength defaults, param
count, template length), which is a DoS surface. Also: **interpolating non-scalar params
is undefined** - `{{ params.list }}` could be JSON, Python repr, or `[object Object]`.
*Fix:* pin regex flavor, validate defaults at manifest load, set caps, require canonical
scalar serialization (or ban non-scalar interpolation).

**F9 (MAJOR) - Truthiness and filter semantics are left to the host language.** Is `""`
falsy? Is `"0"` truthy? Is `[]`? Does `default()` apply to missing only or also empty
string? How does `lower` handle Turkish `İ`? These are exactly where two conforming
compilers diverge. Pin them in a semantics table.

**F10 (MINOR) - Fenced code will get rendered.** Authors will write `{{ }}` inside code
blocks (Helm, GitHub Actions) and forget `{% verbatim %}`. Consider making fenced
blocks literal by default, or lint unescaped braces inside fences.

**F11 (MINOR) - Appended-section ordering is undefined.** Inline imports "appended at
the end if omitted" and lazy reference entries are also appended; define the exact
order and delimiter format for multiple sections.

## 4. ctx contract

**F12 (MAJOR) - `"unknown"` defaults silently select the wrong branch.** A skill doing
`{% if ctx.model.reasoning_tier == "standard" %}` compiled for a stock client falls to
`else` and may hand a fast model the high-reasoning instructions. A "guaranteed safe
default" is not semantically safe. *Fix:* require explicit `unknown` handling (lint when
a conditional doesn't cover it) or add `ctx.confidence` and document a conservative
branch convention.

**F13 (MAJOR) - Volatile capabilities vs. the cache key.** `ctx.capabilities.tools`
changes per session (MCP servers connect mid-session), which means a new compile per
tool-set variant. Define canonical normalization (sorted, deduped, canonical names) and
what is allowed in the cache key vs. injected at runtime. Missing from the dictionary: a
**trust level** (sandbox/local/CI) and `locale`, both static and both relevant; `model.id`
should be available for provenance even though branching on it is banned.

**F14 (MINOR) - `context_tier` boundaries should state inclusive/exclusive** (is exactly
256k medium or large?), and missing-ctx-field behavior should be defined: compile error,
or the Skillbuild.0 default dictionary?

## 5. Imports & lockfile

**F15 (MAJOR) - The reference URI grammar is ambiguous.**
`git:github.com/<org>/<repo>/<skill-path>@range` is unparseable without knowing where
repo ends and path begins (worse for GitLab subgroups and monorepos). *Fix:* explicit
fields (`repo:`, `path:`, `ref:`) or a reserved separator.

**F16 (MAJOR) - Resolution semantics are missing.** One version per source (npm-style)
or multiple (pip-style)? The lockfile is keyed by the range *string*, so `^1.3.0` and
`~1.3.2` produce duplicate entries with no dedupe or conflict rule. `path:` imports are
not locked at all. There is no update flow (`skills update <alias>`). Define
max-satisfying resolution and a conflict error.

**F17 (MAJOR) - "SHA-256 directory digest" has no algorithm.** Digest over what
serialization: file order, path normalization, mode bits, line endings? Two
implementations will produce different hashes and the lockfile stops being portable.
Needs its own section with a canonical serialization.

**F18 (MAJOR) - Lazy imports lose their pin at runtime.** The compiled reference says
version X, but `load_skill(name)` resolves by name at call time; nothing forces the
runtime to honor the lockfile. *Fix:* lazy references carry the resolved ref, and digest
is verified at load time.

**F19 (MINOR) - Precedence is advisory text.** Scoped delimiters are just words in a
prompt; the document itself already identified semantic conflicts as the core risk.
Consider compile-time contradiction lint, per-import precedence instead of a global
switch, and explicit opt-in for `import-first`.

**F20 (MINOR) - Depth 3 + "warn at 5,000 tokens" is weak protection.** A DAG can still
fan out massively. Add max import count, a hard configurable token ceiling, and token
estimates returned from `load_skill`.

## 6. Security & trust

**F21 (CRITICAL for production) - The spec has no trust model at all.** The conversation
explicitly discusses privilege escalation (untrusted skill pasted at user authority) and
cross-skill injection during rewrite, yet 2.0-rc1 has no trust levels, signatures,
source allowlists, or quarantine. Inline imports execute at root instruction authority by
default, and tool-permission monotonicity only restricts *tools*, not *instruction
authority*. *Fix:* trust propagation (verified/unverified), digest verification of
manifest + lockfile, source allowlists, and unverified inline imports downgraded to
lazy/quarantined. This is the first gap to fix if untrusted skills are ever in scope.

**F22 (MAJOR) - `path:` escape rule is vague, especially on Windows.** "Disallowed from
escaping workspace root unless configured" needs symlink resolution, case-insensitive
comparison, drive/UNC handling, and a defined check location.

**F23 (MINOR) - Compile-time network fetches are a supply-chain surface.** Define an
offline mode that resolves purely from the lockfile, and forbid executing anything from
an imported skill at compile time.

## 7. Determinism & testing

**F24 (MAJOR) - Byte-for-byte determinism is untestable as specified.** It requires
pinning: UTF-8 without BOM, NFC normalization, LF line endings, a single trailing
newline, whitespace control around block tags, YAML 1.2 in a JSON-compatible subset
(`yes`/`no` booleans and sexagesimals differ across parsers), template-engine semantics
version, and number formatting. Add a "Canonical Output" section and a **conformance
suite with golden vectors**; a spec whose central promise is determinism is only real
when two implementations can prove it.

## 8. Meta-MCP runtime

**F25 (MAJOR) - The 2-tool surface lacks schema discovery and structured errors.** The
model cannot see a skill's params schema without loading it, and invalid params come back
as opaque tool errors, costing extra turns. *Fix:* `search_skills` returns
name/description/param schema summary/token estimate; `load_skill` returns a structured
error envelope (`code`, `path`, `expected`, `got`) so the model can repair in one turn.

**F26 (MINOR) - No provenance header in compiled output.** The artifact should carry a
canonical block (compiler version, source digests, ctx hash, resolved versions). It must
be part of the deterministic output and the cache key. Also: the `_meta` session-ctx
handshake is a custom method that needs a capability name and a clean fallback.

## 9. Ecosystem strategy

**F27 (MINOR, strategic) - Re-verify ecosystem claims before building.** SEP-2640
status, Discussion #246, and RFC #42 move fast; the survey may already be stale. Until
upstream adopts params/imports, this is a private dialect with a public-compatible
surface: the superset strategy limits blast radius but does not eliminate it. The
document's recommendation to isolate this behind one protocol adapter is the right
mitigation.

---

## Top 5 to fix before writing code

1. **Security/trust model (F21)** - the only critical finding.
2. **Split the versioning model + compatibility matrix (F1, F2)**.
3. **Canonical output + conformance vectors (F24)**.
4. **Import resolution, digest algorithm, runtime pinning (F16-F18)**.
5. **Single source of truth + `build --check` (F4)**.

## Not verified

Ecosystem status claims (SEP-2640 finalized, agentskills Discussion #246, RFC #42,
community server feature lists) come from the source document and were not
independently checked; treat them as hypotheses to re-check at build time.
