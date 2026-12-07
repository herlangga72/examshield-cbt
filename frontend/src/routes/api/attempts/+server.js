import { json } from '@sveltejs/kit';
import { requireTeacher } from '#lib/server/http.js';
import {
	listOpenTeacherAttempts,
	listTeacherAttempts,
	listTeacherAttemptsSince
} from '#lib/server/attempts.js';

/**
 * Teacher-only attempt list for the live monitoring page.
 * @type {import('./$types').RequestHandler}
 */
export async function GET({ locals, url }) {
	const denied = requireTeacher(locals);
	if (denied) return denied;

	const startedAt = Date.now();
	const status = String(url.searchParams.get('status') ?? '').trim();
	const requestedLimit = Number(url.searchParams.get('limit') ?? 200);
	const limit = Number.isFinite(requestedLimit) ? Math.min(Math.max(requestedLimit, 1), 500) : 200;

	const sinceParam = String(url.searchParams.get('since') ?? '').trim();
	const sinceMs = Date.parse(sinceParam);
	const delta = Number.isFinite(sinceMs) && sinceMs > 0 && sinceMs <= startedAt;

	/** @type {any[]} */
	let attempts;
	if (delta) {
		// Deltas include finished attempts so the client can remove them.
		attempts = await listTeacherAttemptsSince(new Date(sinceMs).toISOString(), Date.now(), limit);
	} else {
		attempts =
			status === 'open'
				? await listOpenTeacherAttempts(Date.now(), limit)
				: await listTeacherAttempts(Date.now(), limit);
	}

	if (status && status !== 'open') {
		attempts = attempts.filter((attempt) => attempt.status === status);
	}

	const serverNow = Date.now();
	// Overlap by two seconds so a write during the query is not lost. Duplicate
	// rows are harmless because the client merges by attempt id.
	const nextSince = new Date(Math.max(0, startedAt - 2000)).toISOString();

	return json(
		{
			attempts: attempts.slice(0, limit),
			serverNow,
			mode: delta ? 'delta' : 'full',
			nextSince
		},
		{ headers: { 'Server-Timing': `attempts;dur=${(serverNow - startedAt).toFixed(1)}` } }
	);
}
