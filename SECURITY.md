# Security Policy

Skillbuild compiles and serves skills, which are instructions an agent will
follow, and it extracts archives and checks out git trees. Treat skill content
as code you are about to trust.

## Supported versions

The project is pre-1.0: only the `main` branch receives fixes.

## Reporting a vulnerability

Please do not open a public issue with exploit details. Use GitHub's private
vulnerability reporting on this repository (Security tab -> "Report a
vulnerability"), or open a minimal public issue asking for a private channel if
that is unavailable.

Useful reports include: a crafted skill or archive that escapes its directory,
a digest or lockfile bypass, a trust downgrade that inlines unverified content,
or a template/schema input that panics or hangs the compiler.

## What is in scope

- `src/` - the compiler, MCP server, digest, lockfile, signature and
  `.well-known` resolution code.
- Archive extraction (`zip`, `tar.gz`), git checkout materialization, and path
  handling across platforms are the highest-risk surfaces.

The `SPEC.md` threat model (Section 10) describes the intended security
properties; a deviation between it and the implementation is a bug worth
reporting.
