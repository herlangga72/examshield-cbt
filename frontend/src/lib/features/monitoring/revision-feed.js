/**
 * Client-side consumption of the monitoring revision feed.
 *
 * The legacy attempt delta keys on the application supplied `updatedAt` wall
 * clock, so a write whose clock equals or moves backwards relative to the
 * watermark is invisible. The Rust service exposes an additive revision feed:
 *
 *   GET /api/attempts?revisionFull=1  -> fresh snapshot, paged by nextCursor
 *   GET /api/attempts?revision=<n>    -> changes after revision n
 *
 * A response only carries `nextRevision` after every page inside the captured
 * snapshot bound has been drained. Callers must persist that watermark only
 * then, otherwise a truncated page would silently skip rows. `nextCursor`
 * continuation requests carry their own page size and listing, so they must
 * not repeat `revisionFull`, `revision` or `limit`.
 *
 * This module keeps the page working against a server that predates the
 * revision API: when a completed response has no `nextRevision`, the caller
 * receives a legacy full snapshot and `revision: null`, which makes the next
 * poll take another full snapshot instead of a delta.
 */
import { mergeAttemptDelta } from './polling.js';

/** Matches the backend page cap. */
export const REVISION_PAGE_LIMIT = 500;
/** Defensive bound for a corrupted or looping cursor chain. */
export const MAX_REVISION_PAGES = 100;

export class RevisionFeedError extends Error {
	/**
	 * @param {string} message
	 * @param {{ reason?: string }} [options]
	 */
	constructor(message, options = {}) {
		super(message);
		this.name = 'RevisionFeedError';
		this.reason = options.reason ?? 'contract';
	}
}

/** @param {unknown} value */
function normaliseLimit(value) {
	const limit = Number(value);
	if (!Number.isFinite(limit)) return REVISION_PAGE_LIMIT;
	return Math.min(REVISION_PAGE_LIMIT, Math.max(1, Math.trunc(limit)));
}

/** @param {unknown} value */
function attemptList(value) {
	if (!Array.isArray(value)) return [];
	return value.filter(
		(attempt) =>
			attempt &&
			typeof attempt === 'object' &&
			typeof (/** @type {{ id?: unknown }} */ (attempt).id) === 'string' &&
			/** @type {{ id: string }} */ (attempt).id !== ''
	);
}

/** @param {any[]} attempts */
function sortAttempts(attempts) {
	return [...attempts].sort((a, b) =>
		String(b.createdAt || '').localeCompare(String(a.createdAt || ''))
	);
}

/**
 * Build one revision-feed request. No `status=open` filter is sent: revision
 * mode rejects that legacy deadline-ordered selector, and the client needs
 * terminal rows in a delta so it can remove them.
 *
 * @param {{
 *   revision?: number | null,
 *   full?: boolean,
 *   cursor?: string | null,
 *   limit?: number
 * }} [options]
 */
export function revisionAttemptsQuery({
	revision = null,
	full = false,
	cursor = null,
	limit = REVISION_PAGE_LIMIT
} = {}) {
	const params = new URLSearchParams();
	if (typeof cursor === 'string' && cursor !== '') {
		// The opaque cursor already carries listing, bound and page size.
		params.set('cursor', cursor);
	} else if (full || revision === null || revision === undefined) {
		params.set('revisionFull', '1');
		params.set('limit', String(normaliseLimit(limit)));
	} else {
		params.set('revision', String(revision));
		params.set('limit', String(normaliseLimit(limit)));
	}
	return `/api/attempts?${params.toString()}`;
}

/**
 * Drain every page of one snapshot or delta.
 *
 * The returned `nextRevision` is `null` whenever the drain is incomplete, a
 * gap was reported, or the server did not expose a revision watermark. It is
 * safe to persist only when `gap === null` and it is a number.
 *
 * @param {{
 *   request: (url: string) => Promise<any>,
 *   revision?: number | null,
 *   full?: boolean,
 *   limit?: number,
 *   maxPages?: number
 * }} options
 */
export async function fetchRevisionChanges({
	request,
	revision = null,
	full = false,
	limit = REVISION_PAGE_LIMIT,
	maxPages = MAX_REVISION_PAGES
}) {
	if (typeof request !== 'function') {
		throw new RevisionFeedError('A revision request callback is required.', { reason: 'request' });
	}

	const wantFull = full || revision === null || revision === undefined;
	/** @type {any[]} */
	const attempts = [];
	/** @type {Set<string>} */
	const seenCursors = new Set();
	/** @type {string | null} */
	let cursor = null;
	let pages = 0;
	let serverNow = 0;
	let mode = wantFull ? 'full' : 'delta';

	while (true) {
		const query = revisionAttemptsQuery({
			revision: wantFull ? null : revision,
			full: wantFull,
			cursor,
			limit
		});
		const payload = await request(query);
		pages += 1;

		if (!payload || typeof payload !== 'object') {
			throw new RevisionFeedError('The revision response was not an object.', { reason: 'shape' });
		}

		serverNow = Number.isFinite(payload.serverNow) ? payload.serverNow : serverNow;
		if (typeof payload.mode === 'string' && payload.mode !== '') mode = payload.mode;
		attempts.push(...attemptList(payload.attempts));

		if (payload.gap) {
			return { attempts, serverNow, mode, nextRevision: null, gap: payload.gap, pages, legacy: false };
		}

		const nextCursor =
			typeof payload.nextCursor === 'string' && payload.nextCursor !== '' ? payload.nextCursor : null;
		if (nextCursor !== null) {
			if (seenCursors.has(nextCursor)) {
				throw new RevisionFeedError('The revision cursor repeated.', { reason: 'cursor-loop' });
			}
			if (pages >= maxPages) {
				throw new RevisionFeedError('Revision pagination exceeded its bound.', { reason: 'page-limit' });
			}
			seenCursors.add(nextCursor);
			cursor = nextCursor;
			continue;
		}

		const nextRevision =
			Number.isSafeInteger(payload.nextRevision) && payload.nextRevision >= 0
				? payload.nextRevision
				: null;
		return {
			attempts,
			serverNow,
			mode,
			nextRevision,
			gap: null,
			pages,
			legacy: nextRevision === null
		};
	}
}

/**
 * Poll one complete revision cycle and return the next client state.
 *
 * `keep(attempt, serverNow)` filters the result: returning false removes the
 * attempt from the live monitor, which is how a finished or stale attempt
 * disappears after a delta. A truncated drain never advances `revision`, a
 * delta that reports a gap retries once as a full snapshot, and a watermark
 * that moves backwards (for example a reset database) also triggers a full
 * snapshot instead of a delta.
 *
 * @param {{
 *   request: (url: string) => Promise<any>,
 *   current?: any[],
 *   revision?: number | null,
 *   full?: boolean,
 *   keep?: (attempt: any, serverNow: number) => boolean,
 *   limit?: number,
 *   maxPages?: number
 * }} options
 */
export async function pollRevisionFeed({
	request,
	current = [],
	revision = null,
	full = false,
	keep = () => true,
	limit = REVISION_PAGE_LIMIT,
	maxPages = MAX_REVISION_PAGES
}) {
	const wantFull = full || revision === null || revision === undefined;
	const feed = await fetchRevisionChanges({
		request,
		revision,
		full: wantFull,
		limit,
		maxPages
	});

	if (feed.gap) {
		if (!wantFull) {
			return pollRevisionFeed({
				request,
				current: [],
				revision: null,
				full: true,
				keep,
				limit,
				maxPages
			});
		}
		throw new RevisionFeedError('The server reported a consistency gap.', { reason: 'gap' });
	}

	if (feed.legacy) {
		const attempts = sortAttempts(feed.attempts.filter((attempt) => keep(attempt, feed.serverNow)));
		return {
			attempts,
			revision: null,
			serverNow: feed.serverNow,
			mode: feed.mode,
			legacy: true,
			pages: feed.pages
		};
	}

	if (feed.nextRevision === null) {
		throw new RevisionFeedError('The revision response ended without a watermark.', {
			reason: 'no-watermark'
		});
	}

	if (!wantFull && feed.nextRevision < /** @type {number} */ (revision)) {
		// The monotonic counter moved backwards. A new database may have rows
		// below the old watermark, so a delta is unsafe.
		return pollRevisionFeed({
			request,
			current: [],
			revision: null,
			full: true,
			keep,
			limit,
			maxPages
		});
	}

	/** @param {any} attempt */
	const retain = (attempt) => keep(attempt, feed.serverNow);
	const attempts = wantFull
		? sortAttempts(feed.attempts.filter(retain))
		: mergeAttemptDelta(current, feed.attempts, retain);

	return {
		attempts,
		revision: feed.nextRevision,
		serverNow: feed.serverNow,
		mode: feed.mode,
		legacy: false,
		pages: feed.pages
	};
}
