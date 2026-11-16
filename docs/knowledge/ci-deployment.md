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

GitHub Actions runs on pushes to `master` and pull requests. It validates frontend tests/type checks/build, migration schemas/tests, Rust formatting/lint/tests, and local Playwright E2E. Workflow permissions are read-only for repository contents. It does not publish an image, deploy a service, provision cloud resources, or require deployment credentials.

The legacy deployment webhook was disabled during CI setup to prevent pushes from triggering its old deployment behavior. Verify its actual state in GitHub before relying on that operational fact; do not re-enable it until its behavior is safely replaced and separately approved.

# Deployment boundary

The checked-in staging Cloud Run/Firebase files and production-candidate runbook have their own stated status, preconditions, and safety gates. They are not equivalent to a deployed or verified environment. Read each runbook's status header and confirm actual cloud resources and ownership before operating. No CI workflow currently invokes them.

No automatic deployment is authorized by the checks-only workflow. Any change that adds deployments, cloud credentials, production cutover, or resource cleanup requires separate explicit user approval and review of the exact target and rollback procedure.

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
