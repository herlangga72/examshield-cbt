import { json } from '@sveltejs/kit';
import { listOpenTeacherAttempts, listTeacherAttempts } from '#lib/server/attempts.js';

/**
 * Teacher-only attempt list for the live monitoring page.
 * @type {import('./$types').RequestHandler}
 */
export async function GET({ locals, url }) {
	if (!locals.teacher) {
		return json({ message: 'Akses guru diperlukan.' }, { status: 401 });
	}

	const status = String(url.searchParams.get('status') ?? '').trim();
	const requestedLimit = Number(url.searchParams.get('limit') ?? 200);
	const limit = Number.isFinite(requestedLimit) ? Math.min(Math.max(requestedLimit, 1), 500) : 200;

	let attempts = status === 'open' ? await listOpenTeacherAttempts() : await listTeacherAttempts();
	if (status && status !== 'open') {
		attempts = attempts.filter((attempt) => attempt.status === status);
	}

	return json({ attempts: attempts.slice(0, limit), serverNow: Date.now() });
}
