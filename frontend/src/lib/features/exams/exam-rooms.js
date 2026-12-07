/**
 * Exam room normalization and per-room monitoring dashboard helpers.
 */

export const DEFAULT_EXAM_ROOMS = ['1', '2', '3', '4', '5', '6'];
export const ROOM_FILTER_ALL = 'all';
export const ROOM_FILTER_UNASSIGNED = 'unassigned';

/**
 * Keeps ASCII digits only and strips redundant leading zeros ("01" -> "1").
 * Returns an empty string when no digits are present.
 *
 * @param {unknown} value
 * @returns {string}
 */
export function normalizeExamRoom(value) {
	const digits = String(value ?? '').replace(/\D+/g, '').slice(0, 10);
	if (!digits) return '';
	return digits.replace(/^0+(?=\d)/, '');
}

/**
 * Parses the `?room=` query parameter into a valid monitoring room filter.
 *
 * @param {string | null | undefined} raw
 * @returns {string}
 */
export function parseRoomQueryParam(raw) {
	const value = String(raw ?? '').trim().toLowerCase();
	if (!value || value === ROOM_FILTER_ALL) return ROOM_FILTER_ALL;
	if (value === ROOM_FILTER_UNASSIGNED) return ROOM_FILTER_UNASSIGNED;
	const room = normalizeExamRoom(value);
	return room || ROOM_FILTER_ALL;
}

/**
 * Returns the ordered list of numeric room tabs: always Ruang 1..6 plus any
 * additional room numbers present in current attempts, sorted numerically.
 *
 * @param {Array<{ examRoom?: string }>} attempts
 * @returns {string[]}
 */
export function listMonitoringRooms(attempts) {
	const set = new Set(DEFAULT_EXAM_ROOMS);
	for (const attempt of attempts || []) {
		const room = normalizeExamRoom(attempt?.examRoom);
		if (room) set.add(room);
	}
	return [...set].sort((a, b) => Number(a) - Number(b));
}

/**
 * Filters attempts for the selected monitoring room dashboard.
 *
 * @template {{ examRoom?: string }} T
 * @param {T[]} attempts
 * @param {string} selectedRoom
 * @returns {T[]}
 */
export function filterAttemptsByRoom(attempts, selectedRoom) {
	if (!selectedRoom || selectedRoom === ROOM_FILTER_ALL) {
		return attempts;
	}
	if (selectedRoom === ROOM_FILTER_UNASSIGNED) {
		return attempts.filter((attempt) => !normalizeExamRoom(attempt?.examRoom));
	}
	const target = normalizeExamRoom(selectedRoom);
	return attempts.filter((attempt) => normalizeExamRoom(attempt?.examRoom) === target);
}

/**
 * Counts attempts per room key (normalized room number, or `unassigned`).
 *
 * @param {Array<{ examRoom?: string }>} attempts
 * @returns {Record<string, number>}
 */
export function countAttemptsByRoom(attempts) {
	/** @type {Record<string, number>} */
	const counts = {};
	for (const attempt of attempts || []) {
		const key = normalizeExamRoom(attempt?.examRoom) || ROOM_FILTER_UNASSIGNED;
		counts[key] = (counts[key] || 0) + 1;
	}
	return counts;
}

/**
 * Human-readable Indonesian label for a room filter value.
 *
 * @param {string} room
 * @returns {string}
 */
export function roomLabel(room) {
	if (!room || room === ROOM_FILTER_ALL) return 'Semua Ruang';
	if (room === ROOM_FILTER_UNASSIGNED) return 'Tanpa Ruang';
	return `Ruang ${room}`;
}
