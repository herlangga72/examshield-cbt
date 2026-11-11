import { json } from '@sveltejs/kit';
import { GOOGLE_SHEETS_WEBHOOK_URL } from '$app/env/private';
import { addLog, getSettings, listLogs } from '#lib/server/store.js';

/**
 * @param {unknown} value
 * @param {number} max
 */
function clip(value, max) {
	return String(value ?? '').trim().slice(0, max);
}

/** @type {import('./$types').RequestHandler} */
export async function GET({ locals }) {
	if (!locals.teacher) {
		return json({ message: 'Akses guru diperlukan.' }, { status: 401 });
	}
	return json({ logs: await listLogs() });
}

/** @type {import('./$types').RequestHandler} */
export async function POST({ request }) {
	/** @type {Record<string, unknown>} */
	let body;
	try {
		body = await request.json();
	} catch {
		return json({ message: 'Format permintaan tidak valid.' }, { status: 400 });
	}

	const studentName = clip(body.studentName, 120);
	const nisn = clip(body.nisn, 40);
	const subject = clip(body.subject, 120) || '-';
	const violationType = clip(body.violationType, 200);
	const totalViolations = Number(body.totalViolations) || 0;

	if (!studentName || !nisn || !violationType) {
		return json({ message: 'Data pelanggaran tidak lengkap.' }, { status: 400 });
	}

	const log = {
		timestamp: new Date().toLocaleString('id-ID'),
		studentName,
		nisn,
		subject,
		violationType,
		totalViolations
	};

	await addLog(log);

	const settings = await getSettings();
	const webhookUrl = settings.webhookUrl || GOOGLE_SHEETS_WEBHOOK_URL;
	if (webhookUrl) {
		try {
			await fetch(webhookUrl, {
				method: 'POST',
				headers: { 'Content-Type': 'application/json' },
				body: JSON.stringify(log),
				signal: AbortSignal.timeout(5000)
			});
		} catch (error) {
			console.error('[examshield] Webhook error:', error);
		}
	}

	return json({ ok: true, log });
}
