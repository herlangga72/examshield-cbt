# Offline Firestore -> Turso migration tooling

This directory contains the offline planner, validator, SQL bundle generator, and
guarded local apply rehearsal. It never connects to Firestore, Turso, Firebase,
Cloud Run, Secret Manager, or `.env`.

Read the full contract:
`docs/contracts/firestore-data-migration.md`.

Quick start:

```sh
# Authorized read-only export (explicit project/database + write freeze).
node scripts/migrate-firestore/export.mjs \
  --project <project-id> \
  --database <database-id> \
  --access-token-file /path/to/export-token \
  --confirm-freeze WRITES_FROZEN \
  --out ./snapshot.json

# Point-in-time read-only rehearsal (no write freeze; explicit readTime).
node scripts/migrate-firestore/export.mjs \
  --project <project-id> \
  --database <database-id> \
  --access-token-file /path/to/export-token \
  --rehearsal \
  --read-time 2026-11-16T05:00:00.000000Z \
  --out ./rehearsal-snapshot.json

# Dry run (default; no database writes).
node scripts/migrate-firestore/migrate.mjs --input ./snapshot.json

# Reviewed SQL bundle + redacted report in a new directory.
node scripts/migrate-firestore/migrate.mjs --input ./snapshot.json --sql-out ./review

# Guarded local SQLite rehearsal (new file only).
node scripts/migrate-firestore/migrate.mjs \
  --input ./snapshot.json \
  --apply --target ./rehearsal.db --confirm APPLY_OFFLINE_REHEARSAL

# Offline tests, synthetic fixtures only.
node --test tests/migrate-firestore/
```

Key safety properties:

- dry-run is the default;
- validation errors block SQL generation and apply;
- unknown fields/collections, collisions, credential-like material, invalid
  timestamps, invalid roles/statuses, URL policy conflicts, and unsupported
  password hashes fail closed;
- password hashes are preserved, never rewritten;
- generated `data.sql` contains password hashes, is written `0600`, and must
  never be committed;
- local apply refuses URLs, existing files, symlinks, `.env` paths, and missing
  confirmation, and removes only the file it created on failure.
- the exporter pages only documented collections, aborts on unknown root
  collections or any subcollection, preserves REST typed values, requires an
  explicit write-freeze attestation for cutover mode, and writes a new
  owner-only file atomically.
- rehearsal mode requires an explicit microsecond-precision `--read-time`, sends
  that exact value to every listing and subcollection audit request, rejects
  missing/future/expired timestamps, and records `writeFreezeConfirmed: false`
  so a rehearsal snapshot can never be mistaken for a cutover snapshot.

Remote apply is intentionally not implemented. It requires separate explicit
authorization and a reviewed cutover plan.

Read the export contract:
`docs/contracts/firestore-export.md`.
