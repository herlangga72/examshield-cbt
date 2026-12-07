import { clearSessionCookie, resolveSession } from '#lib/server/auth.js';
import { building, dev } from '$app/env';

const CONTENT_SECURITY_POLICY = [
	"default-src 'self' blob:",
	"script-src 'self' 'unsafe-inline'",
	"style-src 'self' 'unsafe-inline' https://cdnjs.cloudflare.com",
	"font-src 'self' data: https://cdnjs.cloudflare.com",
	"img-src 'self' data: blob:",
	'frame-src https://docs.google.com https://forms.gle',
	"connect-src 'self'",
	"object-src 'none'",
	"base-uri 'self'",
	"form-action 'self'",
	"frame-ancestors 'none'",
	'upgrade-insecure-requests'
].join('; ');

let configChecked = false;

function assertProductionConfig() {
	if (configChecked) return;
	// The static build only generates the SPA fallback shell. Runtime secrets
	// live in the Rust service, so there is no production config to check here.
	if (!dev && !building) {
		const missing = [];
		if (!process.env.SESSION_SECRET) missing.push('SESSION_SECRET');
		if (!process.env.EXIT_PIN) missing.push('EXIT_PIN');
		if (missing.length > 0) {
			throw new Error(`Konfigurasi produksi tidak lengkap: ${missing.join(', ')}`);
		}
	}
	configChecked = true;
}

/**
 * @param {Response} response
 * @param {URL} url
 */
function applySecurityHeaders(response, url) {
	const headers = new Headers(response.headers);
	headers.set('x-content-type-options', 'nosniff');
	headers.set('referrer-policy', 'strict-origin-when-cross-origin');
	headers.set(
		'permissions-policy',
		'camera=(), microphone=(), geolocation=(), payment=(), usb=()'
	);
	headers.set('x-frame-options', 'DENY');

	if (!dev) {
		headers.set('strict-transport-security', 'max-age=31536000; includeSubDomains');
		headers.set('content-security-policy', CONTENT_SECURITY_POLICY);
	}

	// Authenticated API responses must never be cached by the Firebase Hosting CDN.
	if (url.pathname.startsWith('/api/')) headers.set('cache-control', 'no-store');

	return new Response(response.body, {
		status: response.status,
		statusText: response.statusText,
		headers
	});
}

/** @type {import('@sveltejs/kit/hooks').Handle} */
export async function handle({ event, resolve }) {
	assertProductionConfig();

	event.locals.user = null;
	event.locals.teacher = false;
	event.locals.superadmin = false;

	try {
		const user = await resolveSession(event.cookies);
		if (user) {
			event.locals.user = user;
			event.locals.teacher = user.role === 'teacher' || user.role === 'superadmin';
			event.locals.superadmin = user.role === 'superadmin';
		} else if (event.cookies.get('examshield_session')) {
			clearSessionCookie(event.cookies);
		}
	} catch (error) {
		console.error('[examshield] Gagal memvalidasi sesi:', error);
	}

	const response = await resolve(event);
	return applySecurityHeaders(response, event.url);
}
