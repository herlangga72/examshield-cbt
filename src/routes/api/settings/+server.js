import { json } from '@sveltejs/kit';
import { getSettings, saveSettings } from '#lib/server/store.js';

/** @type {import('./$types').RequestHandler} */
export async function GET({ locals }) {
	if (!locals.teacher) {
		return json({ message: 'Akses guru diperlukan.' }, { status: 401 });
	}
	return json({ settings: await getSettings() });
}

/** @type {import('./$types').RequestHandler} */
export async function POST({ request, locals }) {
	if (!locals.teacher) {
		return json({ message: 'Akses guru diperlukan.' }, { status: 401 });
	}

	/** @type {{ webhookUrl?: unknown }} */
	let body;
	try {
		body = await request.json();
	} catch {
		return json({ message: 'Format permintaan tidak valid.' }, { status: 400 });
	}

	const webhookUrl = String(body.webhookUrl ?? '').trim();
	if (webhookUrl) {
		try {
			const parsed = new URL(webhookUrl);
			if (!['http:', 'https:'].includes(parsed.protocol)) throw new Error('protocol');
		} catch {
			return json({ message: 'URL webhook tidak valid.' }, { status: 400 });
		}
	}

	const settings = await saveSettings({ webhookUrl });
	return json({ settings });
}
