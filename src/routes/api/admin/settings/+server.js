import { json } from '@sveltejs/kit';
import { getSettings, saveSettings } from '#lib/server/store.js';

/** @type {import('./$types').RequestHandler} */
export async function GET({ locals }) {
	if (!locals.superadmin) {
		return json({ message: 'Akses superadmin diperlukan.' }, { status: 403 });
	}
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
	if (!locals.superadmin) {
		return json({ message: 'Akses superadmin diperlukan.' }, { status: 403 });
	}

	/** @type {{ googleFormUrl?: unknown }} */
	let body;
	try {
		body = await request.json();
	} catch {
		return json({ message: 'Format permintaan tidak valid.' }, { status: 400 });
	}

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
