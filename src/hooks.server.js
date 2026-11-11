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

	return resolve(event);
}
