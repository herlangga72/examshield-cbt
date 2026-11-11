/**
 * Portal calendar helpers. The school operates on Jakarta time, while Cloud
 * Run runs in UTC, so all "today" and schedule comparisons must use WIB.
 */

export const PORTAL_TIME_ZONE = 'Asia/Jakarta';
const PORTAL_OFFSET_HOURS = 7;

/**
 * @param {Date | number} [now]
 * @returns {string} YYYY-MM-DD in the portal time zone.
 */
export function todayISO(now = new Date()) {
	const date = now instanceof Date ? now : new Date(now);
	const parts = new Intl.DateTimeFormat('en-CA', {
		timeZone: PORTAL_TIME_ZONE,
		year: 'numeric',
		month: '2-digit',
		day: '2-digit'
	}).formatToParts(date);

	/** @param {string} type */
	const part = (type) => parts.find((item) => item.type === type)?.value ?? '';
	return `${part('year')}-${part('month')}-${part('day')}`;
}

/**
 * Convert a portal date and time to epoch milliseconds. Jakarta has no DST,
 * so a fixed UTC+7 offset is correct and avoids host-timezone dependence.
 *
 * @param {string} date YYYY-MM-DD
 * @param {string} time HH:mm
 * @returns {number} Epoch milliseconds, or NaN for invalid input.
 */
export function dateTimeInPortal(date, time) {
	const dateMatch = /^(\d{4})-(\d{2})-(\d{2})$/.exec(String(date ?? ''));
	const timeMatch = /^(\d{1,2}):(\d{2})$/.exec(String(time ?? ''));
	if (!dateMatch || !timeMatch) return NaN;

	const year = Number(dateMatch[1]);
	const month = Number(dateMatch[2]);
	const day = Number(dateMatch[3]);
	const hour = Number(timeMatch[1]);
	const minute = Number(timeMatch[2]);

	if (month < 1 || month > 12 || day < 1 || day > 31) return NaN;
	if (hour > 23 || minute > 59) return NaN;

	const utc = Date.UTC(year, month - 1, day, hour - PORTAL_OFFSET_HOURS, minute, 0, 0);
	const check = new Date(utc);

	// Reject impossible dates such as 2026-02-31.
	if (
		check.getUTCFullYear() !== year ||
		check.getUTCMonth() !== month - 1 ||
		check.getUTCDate() !== day
	) {
		return NaN;
	}

	return utc;
}
