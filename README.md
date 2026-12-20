# Skillbuild

[![CI](https://github.com/shervinemp/Skillbuild/actions/workflows/ci.yml/badge.svg)](https://github.com/shervinemp/Skillbuild/actions/workflows/ci.yml)
[![License](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE)

**Composable, verifiable agent skills.** A deterministic compiler for a strict
superset of the [Agent Skills](https://agentskills.io) format: a plain `SKILL.md`
keeps working everywhere; add a sidecar when you need parameters, imports,
integrity, or a server.

- **v1 compatible** - every Skillbuild skill is a valid v1 skill; v1 tools simply ignore
  the sidecar.
- **Composable** - import shared skills inline or lazily, forward params, pin git
  sources in a lockfile.
- **Deterministic** - the same inputs produce byte-identical output (asserted in
  tests), with per-import provenance.
- **Verifiable** - canonical directory digests, Ed25519 signatures, explicit
  trust rules.
- **Servable** - a built-in MCP server (`search_skills` / `load_skill`) that also
  speaks the official SEP-2640 Skills Extension.
- **Small** - one Rust binary, 12 runtime dependencies, no runtime.

> **Naming note:** "Skillbuild" names an independent, draft superset profile of the
> agentskills.io format. It is not an official version of the Agent Skills standard
> and is not endorsed by its maintainers. "v1" in these documents refers to the
> published agentskills.io format; "Skillbuild" refers to this profile.

## Install

```powershell
cargo install --path .        # puts `skillbuild` on PATH
# or: cargo build --release   # binary at target/release/skillbuild
```

## 60-second quickstart

```powershell
skillbuild init my-skill             # v1-valid SKILL.md + skillbuild.yaml
skillbuild build my-skill            # compiles to my-skill/dist/my-skill/SKILL.md
skillbuild serve .                   # MCP stdio server over the workspace
```

`skillbuild init` scaffolds a skill that builds immediately. Edit `SKILL.md` (or add
`SKILL.tmpl.md` for a Skillbuild template), declare params in `skillbuild.yaml`, and re-run
`skillbuild build`.

## What the superset buys you

One skill source, compiled for different hosts. Params are validated against a schema,
imports are bound and pinned, and the host context selects the instruction tone:

```powershell
skillbuild build examples --skill api-security-audit --params framework=fastapi
```

```markdown
# API Security Audit (fastapi)

Audit all **fastapi** route handlers for findings at or above
**medium** severity.

Work methodically: authentication, then authorization, then input validation.

Include a minimal patched code snippet for each finding.

<!-- skill-import: owasp (1.3.4) trust: verified | precedence: root-first -->
Apply the OWASP API Security Top 10 checklist at **medium** strictness.

Report only actionable findings with a clear attack path.
<!-- end-skill-import: owasp -->

When formatting machine-readable output, load the `sarif` sub-skill.
```

```powershell
skillbuild build examples --skill api-security-audit `
  --params framework=express --params severity=high --ctx examples/ctx-fast.json
```

```markdown
# API Security Audit (express)

Audit all **express** route handlers for findings at or above
**high** severity.

Follow this exact sequence per file:
1. Locate route definitions and middleware chains.
2. Verify authentication guards before checking request schemas.
3. Record file path, line number, and a concrete exploit path.
...
<!-- skill-import: owasp (1.3.4) trust: verified | precedence: root-first -->
Apply the OWASP API Security Top 10 checklist at **high** strictness.

Flag every finding, including informational ones, and require a proof of concept for each.
<!-- end-skill-import: owasp -->
...
```

`owasp` is a shared skill imported inline: pinned in `skillbuild.lock.json`, verified
against its digest (the banner shows the resolved version and trust), and its
`strictness` is bound from the parent's `severity`. The `sarif` import stays lazy -
the model calls `load_skill(name="sarif-output")` only when it needs machine-readable
output.

## Contents

- [`docs/GUIDE.md`](docs/GUIDE.md) - the practical guide: concepts, quick start, templates, ctx,
  imports, lockfile, trust, MCP serving, worked examples, troubleshooting, FAQ.
- [`SPEC.md`](SPEC.md) - the complete Skillbuild specification (consolidated; supersedes the 2.0-rc1 draft).
- [`spec/schemas/`](spec/schemas) - JSON Schemas for `skillbuild.yaml`, the static `ctx` payload, and
  `skillbuild.lock.json`.
- [`spec/conformance/`](spec/conformance) - conformance fixture format and required coverage.
- [`examples/`](examples) - a worked multi-skill workspace: `api-security-audit` imports
  `owasp-api` inline (with bound params) and `sarif-output` lazily.
- [`src/`](src) - the reference compiler in Rust (single static binary, no runtime).
- [`SECURITY.md`](SECURITY.md) - how to report vulnerabilities and what's in scope.
- [`CRITIQUE.md`](CRITIQUE.md) - historical: audit of the original "Designing Skills v2" proposal and
  its 2.0-rc1 spec, with severity ratings and remedies.

## Reference compiler

```
cargo build --release
cargo test
```

CLI (binary name `skillbuild`; `skillbuild help <command>` explains each one):

```
skillbuild init   my-skill                                  # scaffold a new skill
skillbuild lock   examples                                  # write examples/skillbuild.lock.json
skillbuild lock   examples --check                          # fail if the lockfile is stale
skillbuild build  examples --skill owasp-api                 # compile one skill to examples/dist
skillbuild build  examples --skill api-security-audit --params framework=fastapi
skillbuild build  examples --skill api-security-audit --params framework=fastapi --check
skillbuild build  examples --skill api-security-audit --bundle   # self-contained artifact
skillbuild build  examples --out .opencode/skills           # host-ready layout
skillbuild lint   examples
skillbuild graph  examples                                  # which skills require which locked sources
skillbuild verify examples                                  # signatures + directory digests
skillbuild ci     examples --skill owasp-api                 # frozen lockfile + verify + build --check
skillbuild wrap   examples/api-security-audit --import owasp --rename strictness=severity
skillbuild serve  examples                                  # MCP stdio server (search_skills, load_skill)
```

Options: `--check`, `--params key=value` (repeatable), `--skill name`, `--ctx file.json`,
`--out dir`, `--strict`, `--offline`, `--locked` (alias of `--frozen`),
`--require-signatures`, `--help`, `--version`.

Implemented: manifest loading, params defaults/validation, ctx defaults and
negotiation, `path:` imports (inline/lazy, DAG cycle and depth checks, trust
verification against the lockfile, inline downgrade for unverified imports with
quarantine placeholders, tool-permission monotonicity), `wellknown:` imports
against the agentskills.io `.well-known/agent-skills` discovery draft
(skill-md and zip/tar.gz archive artifacts, digest-pinned, cached by digest,
archive extraction bounded and traversal-safe), the restricted template
engine, canonical output, provenance, the canonical directory digest, and an
MCP server (`serve` over stdio, or the embeddable `mcp::handle` core)
implementing both the SEP-2640 Skills Extension and the 2-tool surface, with
session-scoped lazy-child resolution.

Ecosystem compatibility is test-enforced, not just claimed: the template subset is
differentially tested against Jinja2 (`minijinja`) with every divergence pinned, params
against JSON Schema Draft 2020-12 (`jsonschema`), manifest versions against SemVer, and
every `SKILL.md` against the agentskills.io v1 frontmatter rules. These are dev-only
dependencies - the shipped binary uses neither Jinja nor a full JSON Schema validator.
The official `anthropics/skills` library also compiles unchanged (20 skills, checked
against `main` in Dec 2026) - v1 compatibility is exercised on real content, not just
our own fixtures.

Known limits of the reference implementation: `git:` resolution requires `git` on PATH
(tested against a local remote); contradiction lint covers output-format and verbosity
conflicts only (tool and severity-threshold detectors are not implemented); signatures
are verified but there is no signing command.

## Status

Design phase: the format is a draft, and the reference compiler covers the
deterministic core, the MCP server (tools + SEP-2640), and `.well-known`
distribution. See `SPEC.md` Section 16 for open items.

## Contributing

Issues and pull requests are welcome. Before sending a PR:

```powershell
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

`SPEC.md` is normative: behavior changes come with a spec update and, when the
compiled output changes, updated conformance fixtures.

## License

Apache-2.0. See `LICENSE` and `NOTICE`. Security reports: see `SECURITY.md`.
