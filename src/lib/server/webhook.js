const ALLOWED_HOST = 'script.google.com';
const ALLOWED_PATH_PREFIX = '/macros/';

/**
 * Only Google Apps Script web apps may be used as webhooks. This prevents the
 * server-side fetch from becoming an SSRF primitive against internal hosts.
 *
 * @param {unknown} value
 * @returns {boolean}
 */
export function isAllowedWebhookUrl(value) {
	try {
		const url = new URL(String(value ?? '').trim());
		return (
			url.protocol === 'https:' &&
			url.hostname === ALLOWED_HOST &&
			url.port === '' &&
			url.pathname.startsWith(ALLOWED_PATH_PREFIX)
		);
	} catch {
		return false;
	}
}
