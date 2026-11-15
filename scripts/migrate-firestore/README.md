# Offline Firestore -> Turso migration tooling

This directory contains the offline planner, validator, SQL bundle generator, and
guarded local apply rehearsal. It never connects to Firestore, Turso, Firebase,
Cloud Run, Secret Manager, or `.env`.

Read the full contract:
`docs/contracts/firestore-data-migration.md`.

Quick start:

```sh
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

Remote apply is intentionally not implemented. It requires separate explicit
authorization and a reviewed cutover plan.
