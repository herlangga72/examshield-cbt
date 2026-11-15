/**
 * Error types shared by the offline Firestore -> Turso migration tool.
 *
 * The tool never connects to Firestore, Turso, Firebase, or Cloud Run. It reads
 * an operator-supplied local snapshot, validates it, and can rehearse an apply
 * against a *new* local SQLite file.
 */

export class MigrationError extends Error {
	/**
	 * @param {string} code stable machine-readable identifier
	 * @param {string} message human-readable, must not contain field values or secrets
	 * @param {{ cause?: unknown, details?: Record<string, unknown> }} [options]
	 */
	constructor(code, message, options = {}) {
		super(message, options.cause ? { cause: options.cause } : undefined);
		this.name = 'MigrationError';
		this.code = code;
		this.details = options.details ?? {};
	}
}

/** @param {unknown} error */
export function errorMessage(error) {
	if (error instanceof Error) return error.message;
	return String(error);
}

/** @param {unknown} error */
export function isMigrationError(error) {
	return error instanceof MigrationError;
}
