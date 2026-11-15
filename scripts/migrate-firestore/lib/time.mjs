/**
 * Timestamp parsing and formatting for the offline migration.
 *
 * The target schema stores UTC ISO-8601 strings with millisecond precision and
 * integer Unix milliseconds for deadlines. This module accepts the shapes a
 * Firestore JSON export can produce (ISO strings, Firestore Timestamp objects,
 * Unix milliseconds) and never guesses a timezone for a naked local string.
 */

const ISO_PATTERN =
	/^(\d{4})-(\d{2})-(\d{2})[Tt ](\d{2}):(\d{2}):(\d{2})(?:\.(\d{1,9}))?([Zz]|[+-]\d{2}:\d{2})$/;

/** @param {number} value */
export function formatIso(value) {
	const date = new Date(value);
	if (!Number.isFinite(date.getTime())) {
		throw new RangeError('timestamp is outside the supported Date range');
	}
	return date.toISOString();
}

/**
 * @typedef {{ iso: string, changed: boolean, precisionLoss: boolean, source: string }} TimestampResult
 */

/**
 * Parse one timestamp value.
 *
 * @param {unknown} value
 * @returns {TimestampResult | null} null means "not a recognised timestamp"
 */
export function parseTimestamp(value) {
	if (value === null || value === undefined) return null;

	if (typeof value === 'string') {
		const match = ISO_PATTERN.exec(value);
		if (!match) return null;
		const [, year, month, day, hour, minute, second, fraction, zone] = match;
		const monthNumber = Number(month);
		const dayNumber = Number(day);
		const hourNumber = Number(hour);
		const minuteNumber = Number(minute);
		const secondNumber = Number(second);
		if (
			monthNumber < 1 ||
			monthNumber > 12 ||
			dayNumber < 1 ||
			dayNumber > 31 ||
			hourNumber > 23 ||
			minuteNumber > 59 ||
			secondNumber > 59
		) {
			return null;
		}
		const calendar = new Date(Date.UTC(year, monthNumber - 1, dayNumber));
		if (
			calendar.getUTCFullYear() !== Number(year) ||
			calendar.getUTCMonth() !== monthNumber - 1 ||
			calendar.getUTCDate() !== dayNumber
		) {
			return null;
		}

		const millis = fraction ? Number(fraction.padEnd(9, '0').slice(0, 3)) : 0;
		const epoch = Date.parse(
			`${year}-${month}-${day}T${hour}:${minute}:${second}.${String(millis).padStart(3, '0')}${zone.toUpperCase()}`
		);
		if (!Number.isFinite(epoch)) return null;

		// Reject impossible calendar dates such as 2026-02-31. Date.parse rolls
		// over in some engines, so compare the rendered UTC components.
		const rendered = new Date(epoch);
		const expected = Date.parse(
			`${year}-${month}-${day}T${hour}:${minute}:${second}.${String(millis).padStart(3, '0')}Z`
		);
		const offsetMatch = /^([+-])(\d{2}):(\d{2})$/.exec(zone.toUpperCase());
		let offsetMinutes = 0;
		if (offsetMatch) {
			const sign = offsetMatch[1] === '-' ? -1 : 1;
			offsetMinutes = sign * (Number(offsetMatch[2]) * 60 + Number(offsetMatch[3]));
		}
		// The local wall-clock components were parsed as if UTC; subtract the
		// declared offset to recover the same instant without relying on the
		// host timezone.
		const normalized = new Date(expected - offsetMinutes * 60_000);
		if (
			rendered.getUTCFullYear() !== normalized.getUTCFullYear() ||
			rendered.getUTCMonth() !== normalized.getUTCMonth() ||
			rendered.getUTCDate() !== normalized.getUTCDate() ||
			rendered.getUTCHours() !== normalized.getUTCHours() ||
			rendered.getUTCMinutes() !== normalized.getUTCMinutes() ||
			rendered.getUTCSeconds() !== normalized.getUTCSeconds()
		) {
			return null;
		}

		const iso = formatIso(epoch);
		const fractionDigits = fraction ? fraction.length : 0;
		return {
			iso,
			changed: iso !== value,
			precisionLoss: fractionDigits > 3,
			source: 'iso'
		};
	}

	if (typeof value === 'number') {
		if (!Number.isSafeInteger(value) || value < 0) return null;
		return { iso: formatIso(value), changed: true, precisionLoss: false, source: 'millis' };
	}

	if (typeof value === 'object' && !Array.isArray(value)) {
		const seconds = readNumericField(value, ['_seconds', 'seconds']);
		const nanos = readNumericField(value, ['_nanoseconds', 'nanoseconds']);
		if (seconds === null || nanos === null) return null;
		if (!Number.isSafeInteger(seconds) || seconds < 0) return null;
		if (!Number.isInteger(nanos) || nanos < 0 || nanos > 999_999_999) return null;
		const epoch = seconds * 1000 + Math.floor(nanos / 1_000_000);
		return {
			iso: formatIso(epoch),
			changed: true,
			precisionLoss: nanos % 1_000_000 !== 0,
			source: 'firestore-timestamp'
		};
	}

	return null;
}

/**
 * @param {Record<string, unknown>} value
 * @param {string[]} names
 * @returns {number | null}
 */
function readNumericField(value, names) {
	for (const name of names) {
		const candidate = value[name];
		if (typeof candidate === 'number') return candidate;
		if (typeof candidate === 'string' && /^\d+$/.test(candidate)) return Number(candidate);
	}
	return null;
}

/**
 * Parse a required timestamp field into the canonical target shape.
 *
 * @param {unknown} value
 * @returns {TimestampResult | null}
 */
export function parseRequiredTimestamp(value) {
	return parseTimestamp(value);
}

/**
 * Render Unix milliseconds from a canonical ISO string, if needed by callers.
 * @param {string} iso
 * @returns {number | null}
 */
export function isoToMillis(iso) {
	const parsed = Date.parse(iso);
	return Number.isFinite(parsed) ? parsed : null;
}
