import { GOOGLE_SHEETS_WEBHOOK_URL } from '$app/env/private';
import { addLog, getSettings } from './store.js';
import { isAllowedWebhookUrl } from './webhook.js';

/** @param {Date} [date] */
export function formatTimestamp(date = new Date()) {
	return date.toLocaleString('id-ID');
}

/**
 * Send a log entry to the configured Google Sheets webhook. Server-side only,
 * so the webhook URL never reaches the browser and CORS does not apply.
 * @param {any} log
 */
export async function deliverWebhook(log) {
	const settings = await getSettings();
	const webhookUrl = settings.webhookUrl || GOOGLE_SHEETS_WEBHOOK_URL;
	if (!webhookUrl) return;
	if (!isAllowedWebhookUrl(webhookUrl)) {
		console.error('[examshield] Webhook ditolak: URL bukan Apps Script yang diizinkan.');
		return;
	}

	try {
		const response = await fetch(webhookUrl, {
			method: 'POST',
			headers: { 'Content-Type': 'application/json' },
			body: JSON.stringify(log),
			// Apps Script replies with a redirect after executing the script.
			// Do not follow it, so a redirect cannot turn this into SSRF.
			redirect: 'manual',
			signal: AbortSignal.timeout(5000)
		});
		if (!response.ok && !(response.status >= 300 && response.status < 400)) {
			console.error('[examshield] Webhook menolak log:', response.status);
		}
	} catch (error) {
		console.error('[examshield] Webhook error:', error);
	}
}

/**
 * Persist an audit log for an attempt and forward it to the webhook.
 *
 * @param {{
 *   attempt: any,
 *   kind: 'violation' | 'unlock' | 'unlock-code' | 'exit' | 'reload' | 'expired' | 'extend',
 *   reason: string,
 *   totalViolations: number
 * }} input
 */
export async function recordAttemptLog({ attempt, kind, reason, totalViolations }) {
	const log = {
		timestamp: formatTimestamp(),
		studentName: attempt.studentName,
		nisn: attempt.nisn,
		subject: attempt.subject,
		violationType: reason,
		totalViolations,
		kind,
		attemptId: attempt.id
	};

	const saved = await addLog(log);
	// The audit log is already persisted. Webhook delivery must not delay
	// violation or unlock responses, so it is best effort in the background.
	void deliverWebhook(saved);
	return saved;
}
