/**
 * Shared exam policy. Client and server must agree on these values so a page
 * reload cannot reset strike escalation.
 */
export const EXAM_POLICY = {
	/** App switches or Back presses allowed before lockdown. */
	strikesBeforeLockdown: 3,
	/** Visibility blips shorter than this are ignored. */
	awayIgnoreMs: 1200,
	/** A single absence at least this long locks immediately. */
	awayLockMs: 6000,
	/** Violation reason length accepted by the server. */
	maxViolationReasonLength: 200,
	/** Resume requests inside this grace window are not counted as reloads. */
	attemptResumeGraceMs: 1500,
	/** Identical violation reasons inside this window are deduplicated. */
	violationDedupeMs: 3000
};
