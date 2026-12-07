import { json } from '@sveltejs/kit';
import { readJson, requireSuperadmin } from '#lib/server/http.js';
import { getSettings, saveSettings } from '#lib/server/store.js';

/** @type {import('./$types').RequestHandler} */
export async function GET({ locals }) {
	const denied = requireSuperadmin(locals);
	if (denied) return denied;
	const settings = await getSettings();
	return json({
		settings: {
			googleFormUrl: settings.googleFormUrl || '',
			webhookUrl: settings.webhookUrl || ''
		}
	});
}

/** @type {import('./$types').RequestHandler} */
export async function POST({ request, locals }) {
	const denied = requireSuperadmin(locals);
	if (denied) return denied;

	/** @type {{ googleFormUrl?: unknown }} */
	const body = await readJson(request);
	if (body instanceof Response) return body;

	const googleFormUrl = String(body.googleFormUrl ?? '').trim();
	if (googleFormUrl) {
		try {
			const parsed = new URL(googleFormUrl);
			if (!['http:', 'https:'].includes(parsed.protocol)) throw new Error('protocol');
		} catch {
			return json({ message: 'URL Google Form tidak valid.' }, { status: 400 });
		}
	}

	const settings = await saveSettings({ googleFormUrl });
	return json({ settings: { googleFormUrl: settings.googleFormUrl || '' } });
}
