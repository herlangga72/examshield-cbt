/**
 * Shared, test-only environment defaults for the local Rust E2E stack.
 *
 * These credentials exist only in an isolated temporary database created by
 * `server-process.mjs`. They are not production defaults and must never be
 * used outside local tests. Any value can be overridden through the same
 * environment variable used by the Rust harness.
 */

const DEFAULTS = Object.freeze({
	teacherUsername: 'e2e_teacher',
	teacherPassword: 'E2E-Teacher-2026!',
	superadminUsername: 'e2e_admin',
	superadminPassword: 'E2E-Admin-2026!'
});

export const DEFAULT_E2E_PORT = 5199;

/** @param {NodeJS.ProcessEnv} [env] */
export function readE2eConfig(env = process.env) {
	const port = Number(env.E2E_PORT || DEFAULT_E2E_PORT);
	if (!Number.isInteger(port) || port < 1 || port > 65535) {
		throw new Error('E2E_PORT must be an integer from 1 to 65535');
	}
	return {
		port,
		baseURL: env.E2E_BASE_URL || `http://127.0.0.1:${port}`,
		staticDir: env.E2E_STATIC_DIR || 'build',
		teacherUsername: env.E2E_TEACHER_USERNAME || DEFAULTS.teacherUsername,
		teacherPassword: env.E2E_TEACHER_PASSWORD || DEFAULTS.teacherPassword,
		superadminUsername: env.E2E_SUPERADMIN_USERNAME || DEFAULTS.superadminUsername,
		superadminPassword: env.E2E_SUPERADMIN_PASSWORD || DEFAULTS.superadminPassword
	};
}
