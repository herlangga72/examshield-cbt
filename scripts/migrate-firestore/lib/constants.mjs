/** Tool and schema constants for the offline migration. */

export const TOOL_VERSION = '1.0.0';

/** Collections owned by the legacy Firestore driver. */
export const DOCUMENT_COLLECTIONS = ['accounts', 'exams', 'attempts', 'logs'];

/** Singleton settings document path used by the legacy driver. */
export const SETTINGS_DOCUMENT_ID = 'portal';
export const SETTINGS_COLLECTION = 'settings';

/** Accepted attempt lifecycle statuses. */
export const ATTEMPT_STATUSES = new Set(['active', 'finished', 'expired']);

/** Accepted append-only audit kinds. */
export const LOG_KINDS = new Set([
	'violation',
	'unlock',
	'unlock-code',
	'exit',
	'reload',
	'expired',
	'extend'
]);

/** Accepted account roles. */
export const ACCOUNT_ROLES = new Set(['teacher', 'superadmin']);

/** Exact PHC Argon2id shape emitted by both the legacy Node/Bun and Rust code. */
export const ARGON2ID_PHC =
	/^\$argon2id\$v=19\$m=19456,t=2,p=1\$[A-Za-z0-9+/]+\$[A-Za-z0-9+/]+$/;

/** Required confirmation phrase for the local apply rehearsal. */
export const APPLY_CONFIRMATION = 'APPLY_OFFLINE_REHEARSAL';

/** Highest reviewed target migration file. */
export const TARGET_MIGRATIONS = [
	'0001_initial.sql',
	'0002_rate_limits.sql',
	'0003_monitoring_revision.sql',
	'0004_nullable_legacy_logs.sql'
];

/** Known top-level snapshot keys. */
export const TOP_LEVEL_KEYS = new Set([
	'formatVersion',
	'exportedAt',
	'projectId',
	'metadata',
	'_metadata',
	'collections',
	'settings',
	...DOCUMENT_COLLECTIONS
]);

/** Keys that must never appear in a snapshot; they indicate credential material. */
export const FORBIDDEN_KEY_PATTERN =
	/^(?:private_?key|client_?email|service_?account|service_?account_?base64|auth_?token|access_?token|refresh_?token|api_?key|secret|password|passwd|session_?secret)$/i;

/** Value fragments that indicate credential material. */
export const FORBIDDEN_VALUE_PATTERN =
	/-----BEGIN (?:RSA |EC |OPENSSH )?PRIVATE KEY-----|TURSO_AUTH_TOKEN\s*=|FIREBASE_SERVICE_ACCOUNT\s*=|GOOGLE_APPLICATION_CREDENTIALS\s*=/;
