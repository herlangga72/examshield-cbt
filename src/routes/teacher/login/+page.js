const DEFAULT_NEXT = '/teacher';

/**
 * Accept only local teacher destinations. Reject absolute URLs,
 * protocol-relative paths, traversal segments and control characters so the
 * login flow cannot be used as an open redirect or a header-injection vector.
 * @param {string | null} value
 */
function safeNext(value) {
	if (typeof value !== 'string') return DEFAULT_NEXT;
	if (!/^\/teacher(?:[/?#]|$)/.test(value)) return DEFAULT_NEXT;
	if (value.includes('\\') || /[\u0000-\u001f\u007f]/.test(value)) return DEFAULT_NEXT;

	const path = value.split(/[?#]/, 1)[0];
	if (path.split('/').some((segment) => segment === '.' || segment === '..')) {
		return DEFAULT_NEXT;
	}

	return value;
}

/**
 * Universal load for the teacher login screen. The destination is computed in
 * the browser so this page no longer needs a server load.
 * @type {import('./$types').PageLoad}
 */
export function load({ url }) {
	return { next: safeNext(url.searchParams.get('next')) };
}
