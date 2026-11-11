import { EXAM_POLICY } from '#lib/exam-policy.js';
import { getSettings } from '#lib/server/store.js';

/** @type {import('./$types').PageServerLoad} */
export async function load() {
	const settings = await getSettings();
	return {
		settings: { webhookUrl: settings.webhookUrl ?? '' },
		policy: EXAM_POLICY
	};
}
