---
type: Naming Convention
title: ExamShield code naming conventions
description: Observed file, module, component, symbol, test, and migration naming patterns with guidance for new code.
tags: [naming, conventions, javascript, svelte, rust, tests]
timestamp: 2026-11-16T03:23:00Z
status: stable
sources:
  - resource: ../../src/lib/components
    id: svelte-components
    title: Svelte component filenames
  - resource: ../../backend/src
    id: rust-modules
    title: Rust module and symbol filenames
  - resource: ../../tests
    id: javascript-tests
    title: Node and Playwright test filenames
  - resource: ../../backend/migrations
    id: sql-migrations
    title: SQL migration filenames
---
# Scope

This page separates conventions visible in current code from recommended consistency rules for future additions. It does not require bulk renaming existing code. If a framework requires a filename or a nearby established subsystem has a different pattern, follow that local/framework convention and update this page when the difference becomes intentional.

# JavaScript and Svelte

| Element | Observed pattern | Examples | Guidance for new code |
|---|---|---|---|
| Variables and functions | `camelCase` | `nextPollDelay`, `checkAttemptStatus` | Use descriptive `camelCase`; boolean predicates commonly start with `is`, `has`, `can`, or `should` when that reads naturally |
| Constants | `UPPER_SNAKE_CASE` for shared fixed policy values; local constants also commonly use `camelCase` | `POLLING_POLICY`, `MAX_*` | Use `UPPER_SNAKE_CASE` for module-level fixed configuration/policy constants; do not uppercase every `const` binding |
| Svelte component files | `PascalCase.svelte` | `BrandLogo.svelte`, `EnterPinModal.svelte` | Use a noun or role plus component type where helpful, such as `ExamSelect.svelte` or `ExitExamModal.svelte` |
| SvelteKit route files | Framework-reserved names | `+page.svelte`, `+page.js`, `+layout.js` | Keep required `+` names exactly; add route-local components named in `PascalCase` |
| Ordinary JavaScript modules | Mostly descriptive `kebab-case.js` for multiword shared modules; some established names use a single lowercase word | `exam-policy.js`, `teacher-api.js`, `polling.js` | Prefer short `kebab-case.js` filenames for new shared modules; match existing folder-local patterns |
| Node tests | `<subject>.test.js` | `polling.test.js`, `api-client.test.js` | Place under `tests/`; name for the behavior/module under test |
| Playwright specs | `<flow>.spec.js` | `workflow.spec.js`, `teacher-pages.spec.js` | Use `.spec.js` in the relevant E2E suite and name the user flow or page area |
| JSON/API fields | Existing public contract names, usually `camelCase` | `serverNow`, `remainingSeconds` | Preserve established wire names; do not rename API fields as a style-only change |

# Rust

| Element | Rust convention | Repository examples | Guidance for new code |
|---|---|---|---|
| Source files and modules | `snake_case.rs` / `snake_case` | `page_loads.rs`, `rate_limit/` | Use one module per cohesive feature or shared concern |
| Functions, methods, local variables | `snake_case` | `validate_for_serve`, `heartbeat_attempt` | Prefer verbs for operations and clear nouns for values |
| Structs, enums, traits, type aliases | `UpperCamelCase` | `Config`, `ConfigError`, `SecretString` | Use descriptive domain names; error enums typically end in `Error` |
| Constants and statics | `SCREAMING_SNAKE_CASE` | `DEFAULT_PORT`, `MIN_SESSION_SECRET_BYTES` | Prefix defaults/limits with context where necessary to avoid ambiguity |
| Feature files | Role-qualified lowercase names | `handlers.rs`, `repository.rs`, `lifecycle.rs`, `model.rs` | Keep role names consistent within a feature module; split handler files when distinct HTTP responsibilities warrant it |
| Tests | `#[test]`/`#[tokio::test]` functions with behavior-oriented names; integration test files use `snake_case.rs` | `backend/tests/auth_http.rs`, `monitoring_revision.rs` | Name tests after observable behavior, including conditions/outcomes where useful |

# SQL, scripts, and documentation

- **Migrations:** use zero-padded, monotonically increasing prefixes followed by a concise `snake_case` description, for example `0004_nullable_legacy_logs.sql`. Add a new forward migration rather than editing an already-applied migration. Update migration tests and `backend/migrations/README.md` when schema behavior changes.
- **Scripts:** use descriptive `kebab-case` filenames for Node `.mjs` utilities and lowercase shell script names with `.sh`; keep tests adjacent or under the matching `tests/` tree.
- **OKF concepts:** use descriptive `kebab-case.md` filenames. Each non-reserved concept file has YAML frontmatter with a non-empty `type`; `index.md` is the bundle directory listing and has no concept `type`.
- **Route paths:** use the established route hierarchy and framework conventions. Avoid renaming public routes without an API compatibility/migration reason.

# Compatibility and exceptions

Naming is part of public interfaces when it affects route paths, JSON keys, database columns, migration filenames, environment-variable names, or persisted values. A style cleanup must not silently change those contracts. Add aliases/migrations or a separately reviewed compatibility plan when a public name must change.

The repository contains legacy and transition-era files. For example, `src/routes/api/` and `src/lib/server/` remain in the tree while the Rust backend owns the current API service; `backend/src/auth/WIRING.md` is an existing uppercase documentation exception. Preserve such names unless there is a concrete cleanup task with references checked and tests updated.

# Examples

Recommended frontend helper and test pairing:

```text
src/lib/exam-policy.js
tests/exam-policy.test.js
```

Recommended Rust feature module:

```text
backend/src/feature_name/
  mod.rs
  handlers.rs
  repository.rs
```

Use the actual existing module shape before adding files. Rust source is organized by subsystem and does not universally require every feature to contain all three files.

# Related concepts

- [Repository structure](/code-structure.md)
- [Architecture](/architecture.md)
- [Developer setup](/setup.md)

# Citations

The examples and observed patterns are grounded in repository files listed in `sources`. Language-specific conventions are described as conventions, not enforced formatting rules, unless repository tooling explicitly enforces them.
