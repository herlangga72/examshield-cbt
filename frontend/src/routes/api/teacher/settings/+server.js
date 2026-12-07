import { json } from '@sveltejs/kit';
import { EXAM_POLICY } from '#lib/features/exams/exam-policy.js';
import { requireTeacher } from '#lib/server/http.js';
import { getSettings } from '#lib/server/store.js';

const NO_STORE = { 'cache-control': 'no-store' };

/**
 * Legacy-compatible read for the `/teacher/settings` page load. Only the
 * webhook URL is exposed to teachers, exactly like the former server load;
 * the global form URL stays on the superadmin surface.
 * @type {import('./$types').RequestHandler}
 */
export async function GET({ locals }) {
	const denied = requireTeacher(locals);
	if (denied) return denied;

	const settings = await getSettings();
	return json(
		{
			settings: { webhookUrl: settings.webhookUrl ?? '' },
			policy: EXAM_POLICY
		},
		{ headers: NO_STORE }
	);
}
