import { clearSessionCookie, resolveSession } from '#lib/server/auth.js';

/** @type {import('@sveltejs/kit/hooks').Handle} */
export async function handle({ event, resolve }) {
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

	// Authenticated API responses must never be cached by the Firebase Hosting CDN.
	if (event.url.pathname.startsWith('/api/')) {
		const headers = new Headers(response.headers);
		headers.set('cache-control', 'no-store');
		return new Response(response.body, {
			status: response.status,
			statusText: response.statusText,
			headers
		});
	}

	return response;
}
