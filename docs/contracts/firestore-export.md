# Firestore read-only export contract

Date: 2026-11-16
Status: implemented, not yet run against production. This contract authorizes a
read-only REST snapshot **only** when a separate, explicit production-export
window has been approved.

This document covers `scripts/migrate-firestore/export.mjs`,
`tests/migrate-firestore/export.test.mjs`, and the snapshot contract consumed by
`scripts/migrate-firestore/migrate.mjs`. See
[`firestore-data-migration.md`](./firestore-data-migration.md) for the offline
transform, validation, SQL bundle, and guarded local rehearsal.

## 1. Scope and non-goals

The exporter:

- reads exactly the documented Firestore collections over the Firestore REST
  v1 API;
- pages document listings and collection-id listings;
- can pin every listing and subcollection audit to the same explicit
  microsecond-precision Firestore `readTime` for a read-only rehearsal that
  needs no production write freeze;
- audits the root collection list and every exported document for
  subcollections;
- preserves Firestore REST typed values and timestamp strings verbatim;
- writes one new JSON snapshot atomically with owner-only permissions;
- prints only aggregate counts, the project, the database, the output path, and
  a SHA-256 digest.

The exporter does **not**:

- write, update, delete, or listen to Firestore documents;
- read `.env`, ambient application default credentials, service-account JSON
  files, or Secret Manager;
- refresh OAuth tokens or accept long-lived credentials;
- export subcollections or undocumented root collections;
- parse a native Firestore LevelDB export;
- provide a cross-collection transaction or write fence;
- make a rehearsal snapshot a cutover artifact: rehearsal metadata explicitly
  records that no write freeze was confirmed;
- apply data to Turso, SQLite, or any other target;
- delete or modify the source Firestore data.

The CLI has no endpoint override, URL redirect handling, or proxy flag that
could send the bearer token elsewhere. Only a synthetic `fetch` injection used
by tests may change the transport.

## 2. Authorization and least privilege

Use a dedicated service account with the read-only role:

```text
roles/datastore.viewer
```

Do not use an owner/editor account, a Firebase Admin credential, or a role with
`datastore.entities.create`, `update`, `delete`, or `import` permissions. The
exporter calls only:

- `GET  /v1/{parent}/documents` (`documents.list`);
- `POST /v1/{parent}:listCollectionIds`.

Provide a short-lived OAuth access token through an owner-only file:

```sh
# Operator-run, after the export window is approved.
gcloud auth print-access-token \
  --impersonate-service-account=firestore-exporter@PROJECT_ID.iam.gserviceaccount.com \
  > /path/to/export-token
chmod 600 /path/to/export-token
```

The token file must be a regular file (not a symlink), mode `0600` or `0400`,
not named like `.env`, and contain exactly one printable token. The value is
never printed, persisted in the snapshot, or included in errors. Revoke or let
the token expire immediately after the export.

## 3. Exact invocation

### Final cutover export (write freeze required)

```sh
node scripts/migrate-firestore/export.mjs \
  --project <project-id> \
  --database <database-id> \
  --access-token-file /path/to/export-token \
  --confirm-freeze WRITES_FROZEN \
  --out /path/to/new/snapshot.json
```

### Read-only point-in-time rehearsal (no write freeze)

```sh
node scripts/migrate-firestore/export.mjs \
  --project <project-id> \
  --database <database-id> \
  --access-token-file /path/to/export-token \
  --rehearsal \
  --read-time 2026-11-16T05:00:00.000000Z \
  --out /path/to/new/rehearsal-snapshot.json
```

- `--project` and `--database` are mandatory and explicit. `--database` accepts
  `(default)` or a named database id.
- `--confirm-freeze WRITES_FROZEN` is an operator attestation that application
  writes are frozen for the whole export window. There is no bypass flag. It is
  required for the final cutover export and is rejected together with
  `--rehearsal`.
- `--rehearsal` selects a read-only point-in-time snapshot and requires
  `--read-time`. It deliberately does **not** accept or imply a write freeze.
- `--read-time` is an explicit UTC RFC 3339 timestamp with a trailing `Z` and at
  most six fractional digits, for example `2026-11-16T05:00:00.000000Z`.
  `--read-time` without `--rehearsal` is rejected.
- `--out` must not exist. Parent directories must already exist.
- `--json` emits a redacted aggregate summary; `--quiet` prints only the output
  path.

Exit codes:

| Code | Meaning |
|---|---|
| `0` | Export committed atomically. |
| `1` | Unknown collection, subcollection, HTTP/auth failure, invalid response, duplicate document, or other integrity blocker. No output is written. |
| `2` | Usage error, invalid/expired/future `--read-time`, or a rehearsal/freeze mode conflict. |
| `3` | Output or unexpected I/O failure. |

Recommended follow-up, still offline:

```sh
node scripts/migrate-firestore/migrate.mjs --input /path/to/new/snapshot.json
```

## 4. Snapshot consistency, write-freeze, and point-in-time rehearsal

### 4.1 Final cutover requires a write freeze

Firestore list queries are individually consistent, but listing several
collections and auditing subcollections is **not one transaction**. A write
during the export can therefore appear in one collection and not another.

Before starting:

1. Stop all application and administrative writes to Firestore for the whole
   export window, including webhook/retry workers and manual console edits.
2. Record the freeze start time and the operating change/incident reference.
3. Run the exporter with `--confirm-freeze WRITES_FROZEN`.
4. Keep writes frozen until the command exits and the resulting snapshot has
   been copied to approved storage.
5. Record the exporter's `metadata.startedAt` and `metadata.completedAt`.
6. Run the offline migration dry run before resuming writes.
7. If any write slipped through, discard the snapshot and export again during a
   clean freeze. Do not merge partial snapshots.

The snapshot records:

```json
{
  "metadata": {
    "writeFreezeConfirmed": true,
    "consistency": "collection-queries-not-transactional",
    "collectionsPresent": ["accounts", "attempts", "exams", "logs", "settings"],
    "subcollectionAudit": "complete",
    "startedAt": "…",
    "completedAt": "…",
    "counts": { "accounts": 0, "exams": 0, "attempts": 0, "logs": 0, "settings": 0 },
    "totalDocuments": 0
  }
}
```

If a write-freeze window cannot be obtained for cutover, the rehearsal mode is
useful only to validate data shape and migration behavior. For the cutover
itself, use a managed point-in-time Firestore export and a separately reviewed
converter; do not claim write-freeze consistency from a rehearsal snapshot.

### 4.2 Rehearsal uses one explicit Firestore `readTime`

For a safe rehearsal that does not require a production write freeze, the
exporter can ask Firestore to evaluate both documented read APIs at a fixed
instant. Google's Firestore documentation states that `documents.list` accepts a
`readTime` query parameter and `listCollectionIds` accepts a `readTime` request
field, and that the selected timestamp may be a microsecond-precision time in
the past hour.

The exporter:

1. canonicalises the operator-provided `--read-time` to exactly six fractional
   digits in UTC;
2. passes that **byte-identical** value as:
   - the `readTime` query parameter on every `documents.list` request,
     including every pagination request;
   - the `readTime` field on every `listCollectionIds` request, including root
     collection audits, pagination requests, and every per-document
     subcollection audit;
3. rejects a timestamp in the future;
4. rejects a timestamp older than the conservative 45-minute boundary
   (`REHEARSAL_READ_TIME_MAX_AGE_MS`), even though Firestore documents a
   one-hour window, so the export finishes comfortably inside the supported
   window;
5. fails closed before any network request when `--read-time` is missing,
   malformed, expired, future, or combined with `--confirm-freeze`.

All reads therefore observe the same Firestore snapshot instant. This is a
point-in-time read of the two listing APIs, not a write freeze, not a
transaction across collections, and not an authorization to cut over.

Rehearsal snapshots record:

```json
{
  "metadata": {
    "snapshotMode": "rehearsal-point-in-time",
    "writeFreezeConfirmed": false,
    "consistency": "point-in-time-readTime",
    "readTime": "2026-11-16T05:00:00.000000Z",
    "readTimeAgeMs": 1234567
  }
}
```

Final cutover snapshots continue to record `snapshotMode: "write-freeze"`,
`writeFreezeConfirmed: true`, `consistency:
"collection-queries-not-transactional"`, and `readTime: null`. A consumer or
reviewer can therefore never mistake a rehearsal snapshot for a freeze-window
cutover snapshot.

## 5. Collections, pagination, and loss prevention

The only accepted collections are:

| Collection | Purpose |
|---|---|
| `accounts` | Teacher/superadmin accounts, including preserved Argon2id hashes. |
| `exams` | Exam definitions. |
| `attempts` | Attempt lifecycle and counters. |
| `logs` | Append-only audit history. |
| `settings` | Singleton `portal` settings document. |

Order is deterministic. Every collection is read even when the root collection
list omits it (empty collections may not appear in that listing).

Document listings use `pageSize=300` and follow `nextPageToken` until absent.
Collection-id listings are paged the same way. Repeated page tokens and
malformed page responses abort the export.

Before reading documents, the exporter lists root collection ids and aborts if
any collection is not in the table above. After reading the documents, it calls
`listCollectionIds` on **every document** and aborts if any document has a
subcollection. This is deliberately strict: Firestore document listings do not
include subcollections, so skipping the audit would silently lose data.

The settings collection must contain only the singleton document id `portal`.
Any other settings document aborts the export.

A duplicate document name, a malformed document path, a wrong project/database
path, or an unexpected nested path aborts the export.

## 6. Output format and typed values

The snapshot has one canonical shape:

```json
{
  "formatVersion": 1,
  "exportedAt": "2026-11-16T00:00:00.000Z",
  "projectId": "synthetic-project",
  "metadata": {
    "exporter": "examshield-firestore-readonly-exporter",
    "exporterVersion": "1.1.0",
    "migrationToolVersion": "1.0.0",
    "source": "firestore-rest-v1",
    "databaseId": "(default)",
    "snapshotMode": "write-freeze",
    "writeFreezeConfirmed": true,
    "consistency": "collection-queries-not-transactional",
    "readTime": null,
    "readTimeAgeMs": null,
    "subcollectionAudit": "complete",
    "startedAt": "2026-11-16T00:00:00.000Z",
    "completedAt": "2026-11-16T00:00:00.000Z",
    "collectionsPresent": ["accounts", "exams", "attempts", "logs", "settings"],
    "collectionsExported": ["accounts", "exams", "attempts", "logs", "settings"],
    "counts": { "accounts": 0, "exams": 0, "attempts": 0, "logs": 0, "settings": 0 },
    "totalDocuments": 0
  },
  "collections": {
    "accounts": [
      {
        "name": "projects/synthetic-project/databases/(default)/documents/accounts/DOCUMENT_ID",
        "fields": {
          "role": { "stringValue": "teacher" },
          "sessionVersion": { "integerValue": "0" },
          "createdAt": { "timestampValue": "2026-11-10T00:00:00.000Z" }
        },
        "createTime": "2026-11-10T00:00:00.000000Z",
        "updateTime": "2026-11-10T00:00:00.000000Z"
      }
    ],
    "exams": [],
    "attempts": [],
    "logs": [],
    "settings": []
  }
}
```

Documents are emitted in the Firestore REST document shape. `fields` is copied
byte-for-byte from the REST response, so `timestampValue`, `integerValue`
(including values beyond JavaScript's safe integer range),
`doubleValue`, `booleanValue`, `nullValue`, `mapValue`, `arrayValue`,
`referenceValue`, and `bytesValue` are preserved. `createTime` and `updateTime`
are preserved when present.

The existing snapshot parser decodes these typed values into the application
shape used by the migration planner. The exporter does not flatten, round, or
re-serialize document fields into JavaScript numbers.

`settings` is emitted under `collections.settings`, matching the migration
tooling's accepted input. It is not duplicated as a top-level key.

## 7. Atomic output and restrictive permissions

The exporter:

1. refuses an existing output path before any network request;
2. writes a temp file beside the destination with `O_EXCL` and mode `0600`;
3. `fsync`s the temp file;
4. commits with `link(2)`, which fails with `EEXIST` instead of overwriting;
5. removes the temp file on success or failure.

The final file is mode `0600`. It contains password hashes and student data
(PII). Never commit it, upload it to a public bucket, attach it to a ticket, or
print it. Store it only in an approved, access-controlled location and delete it
according to the migration retention plan.

## 8. Redaction and audit behavior

Operator output includes only:

- the explicit project and database ids;
- aggregate per-collection counts;
- the output path and SHA-256 digest of the written file;
- HTTP status codes and stable error codes.

Operator output never includes:

- the access token or any header value;
- document ids;
- field names/values from documents;
- response bodies;
- the raw request URL.

Subcollection failures identify the collection and a truncated SHA-256 of the
document path, not the document id. HTTP error bodies are drained and discarded
without inspection.

## 9. Validation and tests

The suite uses synthetic in-process `fetch` mocks. It performs no remote access,
starts no local server, and reads no `.env` or real credential.

```sh
node --test tests/migrate-firestore/export.test.mjs
node --test tests/migrate-firestore/
```

Coverage includes:

- root and document pagination, including `pageSize` and `pageToken`;
- preservation of typed values, `createTime`, and `updateTime`;
- compatibility with `loadSnapshot` and `transformSnapshot`;
- unknown root collections rejecting before document reads;
- subcollection rejection without logging document ids;
- unknown settings documents;
- write-freeze attestation;
- rehearsal `readTime` propagation across root listings, document listings,
  pagination, retries, and every subcollection audit;
- rehearsal metadata marking `writeFreezeConfirmed: false` and
  `consistency: point-in-time-readTime`;
- required, malformed, future, and expired `readTime` values failing before any
  network request;
- rejection of `--rehearsal` plus `--confirm-freeze`, and of `--read-time`
  without `--rehearsal`;
- no-overwrite behavior with no network request;
- transient retry and permanent HTTP failure handling;
- token-file mode, `.env`, symlink, and multiline rejection;
- redaction of tokens, document ids, field values, and response bodies;
- owner-only output mode and temp-file cleanup;
- endpoint and CLI argument guards.

## 10. Known limitations and follow-ups

1. **No cross-collection transaction.** A final cutover export still requires a
   write freeze. Rehearsal `readTime` pins both listing APIs to one instant but
   does not create a transaction, write fence, or managed native export.
2. **One `listCollectionIds` call per document.** Subcollection safety costs
   one additional read request per exported document. Large datasets take
   longer and incur more read operations.
3. **Unknown collections block.** A new legitimate collection requires a
   reviewed migration contract change. The exporter will not drop it silently.
4. **Subcollections are unsupported.** Any subcollection aborts the export.
   Supporting one requires an explicit target schema and migration mapping.
5. **The settings collection is singleton-only.** Any document other than
   `portal` aborts the export.
6. **Access tokens are operator-supplied.** The exporter does not refresh
   tokens. A token expiring mid-export fails the run, and no partial output is
   committed.
7. **The whole snapshot is held in memory.** This is intended for the current
   dataset size, not unbounded archives.
8. **No resume.** A failed export must be restarted from a clean freeze.
9. **No post-export source verification.** Counts are reported, but the
   operator should compare them with an approved independent count before
   cutover.
10. **No emulator support in the CLI.** The production endpoint is fixed. Tests
    inject the transport directly.
11. **Field-level validation is downstream.** The exporter preserves data; the
    migration planner decides whether every field is safe to migrate.
12. **Deletes after the snapshot are not captured.** Treat a freeze snapshot as
    valid only for the freeze window and a rehearsal snapshot only for its
    `readTime`; do not merge either with later exports.
13. **Rehearsal has a bounded window.** `--read-time` older than 45 minutes is
    rejected so the run completes inside Firestore's documented one-hour
    `readTime` support window. A long export should be restarted with a more
    recent timestamp rather than merged with an older snapshot.
