---
okf_version: "0.2"
---
# ExamShield Knowledge Bundle

This OKF 0.2 bundle documents current architecture, developer setup, workload,
and CI/deployment boundaries. The main repository README and detailed historical
runbooks remain outside this bundle.

## Concepts

- [Repository structure](code-structure.md) - Directory map, request flow, and guidance on where code and tests belong.
- [Naming conventions](naming-conventions.md) - Observed and recommended naming patterns for JavaScript, Svelte, Rust, tests, migrations, and docs.
- [Architecture](architecture.md) - Current frontend, Rust API, persistence, and trust boundaries.
- [Developer setup](setup.md) - Local prerequisites, configuration, and checks.
- [Workload and load testing](load-testing.md) - Known workload behavior, synthetic benchmark, and measurement status.
- [CI and deployment](ci-deployment.md) - Checks-only GitHub Actions and deployment/IaC boundaries.
