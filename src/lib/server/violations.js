import { GOOGLE_SHEETS_WEBHOOK_URL } from '$app/env/private';
import { addLog, getSettings } from './store.js';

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
	await deliverWebhook(saved);
	return saved;
}
