import { json } from '@sveltejs/kit';
import { readJson, requireTeacher } from '#lib/server/http.js';
import { getSettings, saveSettings } from '#lib/server/store.js';
import { isAllowedWebhookUrl } from '#lib/server/webhook.js';

/** @type {import('./$types').RequestHandler} */
export async function GET({ locals }) {
	const denied = requireTeacher(locals);
	if (denied) return denied;
	return json({ settings: await getSettings() });
}

/** @type {import('./$types').RequestHandler} */
export async function POST({ request, locals }) {
	const denied = requireTeacher(locals);
	if (denied) return denied;

	/** @type {{ webhookUrl?: unknown }} */
	const body = await readJson(request);
	if (body instanceof Response) return body;

	const webhookUrl = String(body.webhookUrl ?? '').trim();
	if (webhookUrl && !isAllowedWebhookUrl(webhookUrl)) {
		return json(
			{
				message:
					'URL webhook harus berupa https://script.google.com/macros/... dari Apps Script.'
			},
			{ status: 400 }
		);
	}

	const settings = await saveSettings({ webhookUrl });
	return json({ settings });
}
