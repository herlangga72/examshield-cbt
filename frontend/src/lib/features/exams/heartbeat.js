/**
 * Student heartbeat request shaping.
 *
 * The page echoes the state it already renders so an unchanged beat can come
 * back as an empty 204. A periodic full resync sends only the device id, which
 * forces a complete status body even if every echoed field happened to match.
 */

/** Beats between forced full resyncs. Bounds how long a stale client state
 * could survive if one side ever drifted, at ~10 percent of the old body cost. */
export const FULL_RESYNC_BEATS = 10;

/**
 * @typedef {object} HeartbeatState
 * @property {string} clientId
 * @property {string} status
 * @property {number} violations
 * @property {number} unlockCount
 * @property {number} extensionCount
 * @property {boolean} locked
 * @property {number} remainingSeconds
 */

/**
 * @param {HeartbeatState} state
 * @param {boolean} [fullSync]
 * @returns {Record<string, unknown>}
 */
export function heartbeatBody(state, fullSync = false) {
	const body = { clientId: state.clientId };
	if (fullSync) return body;
	return {
		...body,
		status: state.status,
		violations: state.violations,
		unlockCount: state.unlockCount,
		extensionCount: state.extensionCount,
		locked: state.locked,
		remainingSeconds: state.remainingSeconds
	};
}
