import { isTeacher } from '#lib/server/auth.js';

/** @type {import('@sveltejs/kit/hooks').Handle} */
export async function handle({ event, resolve }) {
	event.locals.teacher = isTeacher(event.cookies);
	return resolve(event);
}
