import { redirect } from '@sveltejs/kit';

const TEACHER_ROLES = new Set(['teacher', 'superadmin']);

/**
 * Build the only user fields the teacher shell may render. The session
 * endpoint is same-origin but is still treated as an untrusted boundary so a
 * future response change cannot leak password hashes or session versions into
 * the page payload.
 * @param {unknown} value
 * @returns {{ id:string, username:string, role:string } | null}
 */
function toSessionUser(value) {
	if (!value || typeof value !== 'object') return null;
	const candidate = /** @type {Record<string, unknown>} */ (value);
	if (typeof candidate.id !== 'string' || candidate.id === '') return null;
	if (typeof candidate.username !== 'string' || candidate.username === '') return null;
	if (typeof candidate.role !== 'string' || !TEACHER_ROLES.has(candidate.role)) return null;
	return { id: candidate.id, username: candidate.username, role: candidate.role };
}

/**
 * Legacy compatibility: the pre-Rust backend does not implement
 * `GET /api/session` yet. The old server load used `locals.teacher`, which a
 * browser cannot read, so probe a teacher-only read endpoint to preserve the
 * authenticated/unauthenticated split instead of looping teachers back to the
 * login screen. The legacy backend cannot expose the account identity through
 * the cookie, so the shell shows a compatibility placeholder until the Rust
 * session endpoint ships. Remove this fallback once it is no longer needed.
 * @param {typeof fetch} fetch
 * @returns {Promise<{ id:string, username:string, role:string } | null>}
 */
async function legacyTeacherSession(fetch) {
	try {
		const response = await fetch('/api/settings', {
			method: 'GET',
			headers: { accept: 'application/json' }
		});
		if (response.ok) return { id: 'legacy', username: 'guru', role: 'teacher' };
	} catch {
		console.warn('[examshield] Sesi guru tidak dapat diperiksa pada backend lama (jaringan).');
	}
	return null;
}

/**
 * Resolve the current teacher session from the same-origin API. Network and
 * non-auth failures are treated as anonymous so the guard fails closed.
 * @param {typeof fetch} fetch
 * @returns {Promise<{ id:string, username:string, role:string } | null>}
 */
async function fetchSession(fetch) {
	try {
		const response = await fetch('/api/session', {
			method: 'GET',
			headers: { accept: 'application/json' }
		});

		if (response.ok) {
			const payload = await response.json().catch(() => null);
			return toSessionUser(payload?.user);
		}

		if (response.status === 404) return legacyTeacherSession(fetch);

		console.warn(`[examshield] Sesi guru tidak dapat dimuat (HTTP ${response.status}).`);
		return null;
	} catch {
		// Never forward the network error: it may contain internal addresses.
		console.warn('[examshield] Sesi guru tidak dapat dimuat (jaringan).');
		return null;
	}
}

/**
 * Universal load for the teacher shell. Runs in the browser during CSR and
 * uses the same-origin session API instead of server-only locals.
 * @type {import('./$types').LayoutLoad}
 */
export async function load({ fetch, url }) {
	const user = await fetchSession(fetch);

	if (url.pathname === '/teacher/login') {
		if (user) redirect(303, '/teacher');
		return { user: null, loginScreen: true, pathname: url.pathname };
	}

	if (!user) {
		const next = `${url.pathname}${url.search}`;
		redirect(303, `/teacher/login?next=${encodeURIComponent(next)}`);
	}

	return {
		user,
		loginScreen: false,
		pathname: url.pathname
	};
}
