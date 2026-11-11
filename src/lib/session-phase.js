/**
 * Explicit exam-session phases. The page must move through these phases in
 * order, so states like "ended while running" or "locked after logout" cannot
 * be represented accidentally.
 *
 * @typedef {'login' | 'select' | 'running' | 'locked' | 'ended'} SessionPhase
 */

export const SESSION_PHASE = Object.freeze({
	LOGIN: 'login',
	SELECT: 'select',
	RUNNING: 'running',
	LOCKED: 'locked',
	ENDED: 'ended'
});

/** @type {Record<SessionPhase, SessionPhase[]>} */
const TRANSITIONS = {
	login: ['select', 'running'],
	select: ['login', 'running'],
	running: ['locked', 'ended', 'select'],
	locked: ['running', 'ended', 'select'],
	ended: ['select']
};

/** @param {SessionPhase} phase @returns {'login' | 'select' | 'exam'} */
export function stepForPhase(phase) {
	if (phase === SESSION_PHASE.LOGIN) return 'login';
	if (phase === SESSION_PHASE.SELECT) return 'select';
	return 'exam';
}

/** @param {SessionPhase} phase */
export function isActivePhase(phase) {
	return phase === SESSION_PHASE.RUNNING || phase === SESSION_PHASE.LOCKED;
}

/** @param {SessionPhase} phase */
export function isLockedPhase(phase) {
	return phase === SESSION_PHASE.LOCKED;
}

/** @param {SessionPhase} phase */
export function isEndedPhase(phase) {
	return phase === SESSION_PHASE.ENDED;
}

/** @param {SessionPhase} from @param {SessionPhase} to */
export function canTransition(from, to) {
	return TRANSITIONS[from]?.includes(to) ?? false;
}
