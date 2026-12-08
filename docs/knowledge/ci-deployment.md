---
type: CI and Deployment Policy
title: ExamShield CI, deployment, and infrastructure policy
description: Current GitHub checks-only workflow and the separation from deployment and Terraform operations.
tags: [ci, github-actions, deployment, terraform, operations]
timestamp: 2026-11-16T03:19:00Z
status: stable
sources:
  - resource: ../../.github/workflows/ci.yml
    id: github-ci
    title: GitHub Actions checks-only workflow
  - resource: ../deploy/staging-cloud.md
    id: staging-plan
    title: Staging deployment template and runbook
  - resource: ../deploy/production-cutover.md
    id: production-plan
    title: Production candidate cutover plan
---
# Current CI behavior

GitHub Actions runs on pushes to `master`, pull requests, and manual dispatches. The pipeline is built around a single `prepare` job:

- `prepare` builds the container image once. On `master`/dispatch it also pushes that image under one SHA tag plus `latest`; on pull requests it builds without pushing. Docker layers are cached with the GitHub Actions cache, so later builds reuse previous layers.
- `frontend` runs unit tests, Firestore migration tests, type checks, and builds the static SPA. The SPA build is uploaded once and reused by E2E and the deploy job.
- `rust` is a two-shard matrix. Each shard reuses the shared Cargo dependency cache, re-links the workspace crate, and runs half the tests on its own runner, so the suite finishes in roughly half the time.
- `migrations`, `e2e`, and `lint` start immediately and run concurrently with the Rust shards. Everything shares one Cargo cache key, so crates are normally downloaded once.
- `e2e` restores the SPA artifact and cached Playwright browsers and runs the isolated local suite.
- `deploy` waits for all checks plus `prepare`, then runs `migrate` from the prepared image and points Cloud Run at the same image. It never recompiles Rust or rebuilds the container image.

Workflow-level permissions are read-only for repository contents. The `prepare` and `deploy` jobs add `id-token: write` for keyless Workload Identity Federation; no long-lived service-account keys are stored. No `secrets.*` values are used.

The legacy Cloud Build webhook was disabled during CI setup to prevent pushes from triggering its old deployment behavior. Verify its actual state in GitHub/Cloud Build before relying on that operational fact. Do not run the Cloud Build trigger and the GitHub Actions deploy at the same time; choose one deployment path so the same image is not built and deployed twice.

# Deployment boundary

The checked-in staging Cloud Run/Firebase files and production-candidate runbook have their own stated status, preconditions, and safety gates. They are not equivalent to a deployed or verified environment. Read each runbook's status header and confirm actual cloud resources and ownership before operating. The GitHub Actions `deploy` job is the only CI path wired to those production resources.

No automatic deployment other than the reviewed `deploy` job is authorized by this workflow. Any change that adds new deployments, cloud credentials, production cutover, or resource cleanup requires separate explicit user approval and review of the exact target and rollback procedure.

# Terraform decision

Terraform is not currently established as the infrastructure source of truth in this repository. For now, keep architecture and operational runbooks as documentation and inventory existing resources and owners before adopting IaC. Terraform may become worthwhile when resources need repeatable creation, multiple operators need consistent changes, or configuration drift/recovery is a recurring problem.

Before Terraform manages existing infrastructure, define a bounded resource scope, import and reconcile existing resources carefully, review every plan, and configure a protected remote state backend with access controls and locking as appropriate. State and plan files may contain sensitive infrastructure values. Do not commit local state, credentials, or saved plans. A Terraform `apply` is a separate operational action and must not be added to checks-only CI without explicit approval.

# Examples

Inspect the workflow locally:

```sh
cat .github/workflows/ci.yml
```

Run the local checks using commands from [developer setup](/setup.md). These local validations do not deploy or contact production services.

# Related concepts

- [Architecture](/architecture.md)
- [Developer setup](/setup.md)
- [Workload and load testing](/load-testing.md)

# Citations

Workflow and repository-specific operational claims are grounded in `sources`. Terraform state/security guidance follows HashiCorp's official documentation.

[1] [Terraform backend configuration and state security](https://developer.hashicorp.com/terraform/language/backend)
[2] [Manage sensitive data in Terraform](https://developer.hashicorp.com/terraform/language/manage-sensitive-data)
