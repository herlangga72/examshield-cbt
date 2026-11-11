import { randomUUID } from 'node:crypto';
import { EXAM_POLICY } from '../exam-policy.js';
import {
	createAttempt,
	findAttempt,
	findAttemptStatus,
	listAttempts,
	listAttemptsUpdatedSince,
	mutateAttempt
} from './store.js';
import { recordAttemptLog } from './violations.js';

export class AttemptError extends Error {
	/**
	 * @param {string} message
	 * @param {number} [status]
	 * @param {string} [code]
	 */
	constructor(message, status = 400, code = 'attempt-error') {
		super(message);
		this.name = 'AttemptError';
		this.status = status;
		this.code = code;
	}
}

/** @param {number} now */
function iso(now) {
	return new Date(now).toISOString();
}

/**
 * @param {any} attempt
 * @param {number} [now]
 */
export function effectiveStatus(attempt, now = Date.now()) {
	if (!attempt) return null;
	if (attempt.status === 'active' && Number(attempt.deadline) <= now) return 'expired';
	return attempt.status;
}

/**
 * @param {any} attempt
 * @param {number} [now]
 */
export function remainingSeconds(attempt, now = Date.now()) {
	return Math.max(0, Math.ceil((Number(attempt.deadline) - now) / 1000));
}

/**
 * Shape sent to the student browser. The attempt id is the bearer token.
 * @param {any} attempt
 * @param {number} [now]
 */
export function toClientAttempt(attempt, now = Date.now()) {
	return {
		id: attempt.id,
		examId: attempt.examId,
		subject: attempt.subject,
		studentName: attempt.studentName,
		nisn: attempt.nisn,
		status: effectiveStatus(attempt, now),
		deadline: attempt.deadline,
		remainingSeconds: remainingSeconds(attempt, now),
		violations: Number(attempt.violations) || 0,
		strikes: Number(attempt.strikes) || 0,
		unlockCount: Number(attempt.unlockCount) || 0,
		extensionCount: Number(attempt.extensionCount) || 0,
		endedAt: attempt.endedAt ?? null,
		exitReason: attempt.exitReason ?? null
	};
}

/**
 * Minimal shape for the 5-second heartbeat. The open exam page only needs
 * lifecycle and counter fields, so it does not download the full attempt.
 * @param {any} attempt
 * @param {number} [now]
 */
export function toClientStatus(attempt, now = Date.now()) {
	return {
		id: attempt.id,
		status: effectiveStatus(attempt, now),
		deadline: attempt.deadline,
		remainingSeconds: remainingSeconds(attempt, now),
		violations: Number(attempt.violations) || 0,
		strikes: Number(attempt.strikes) || 0,
		unlockCount: Number(attempt.unlockCount) || 0,
		extensionCount: Number(attempt.extensionCount) || 0,
		endedAt: attempt.endedAt ?? null,
		exitReason: attempt.exitReason ?? null
	};
}

/**
 * Shape used by the teacher workspace.
 * @param {any} attempt
 * @param {number} [now]
 */
export function toTeacherAttempt(attempt, now = Date.now()) {
	return {
		...toClientAttempt(attempt, now),
		startedAt: attempt.startedAt,
		createdAt: attempt.createdAt,
		updatedAt: attempt.updatedAt,
		endedAt: attempt.endedAt ?? null,
		exitReason: attempt.exitReason ?? null,
		resumeCount: Number(attempt.resumeCount) || 0,
		extensionCount: Number(attempt.extensionCount) || 0,
		extendedMs: Number(attempt.extendedMs) || 0,
		lastExtendedAt: attempt.lastExtendedAt ?? null,
		lastExtensionReason: attempt.lastExtensionReason ?? null,
		lastViolationAt: attempt.lastViolationAt ?? null,
		lastViolationReason: attempt.lastViolationReason ?? null
	};
}

/**
 * Create or resume a student exam attempt after the exam PIN was verified.
 * A student cannot run two exams at once, and cannot take over an attempt
 * that is active on a different device.
 *
 * @param {{
 *   exam: any,
 *   studentName: string,
 *   nisn: string,
 *   clientId: string,
 *   now?: number
 * }} input
 */
export async function startAttempt({ exam, studentName, nisn, clientId, now = Date.now() }) {
	const attempts = await listAttempts();
	let existing = attempts.find((attempt) => attempt.nisn === nisn && attempt.status !== 'finished') ?? null;

	// A stale attempt whose deadline already passed must not block a different
	// exam, and it must not be resumable for the same exam.
	if (existing && effectiveStatus(existing, now) === 'expired') {
		let justExpired = false;
		const updated = await mutateAttempt(existing.id, (current) => {
			if (current.status !== 'active') return null;
			justExpired = true;
			return {
				status: 'expired',
				endedAt: iso(now),
				exitReason: 'Waktu ujian habis',
				updatedAt: iso(now)
			};
		});

		if (justExpired && updated) {
			await recordAttemptLog({
				attempt: updated,
				kind: 'expired',
				reason: 'Waktu ujian habis',
				totalViolations: updated.violations
			});
		}

		if (existing.examId === exam.id) {
			throw new AttemptError(
				'Waktu ujian untuk mata pelajaran ini sudah habis.',
				409,
				'expired'
			);
		}

		existing = null;
	}

	if (existing) {
		if (existing.examId !== exam.id) {
			throw new AttemptError(
				'Siswa ini masih memiliki sesi ujian aktif pada mata pelajaran lain. Minta guru mengakhiri sesi lama terlebih dahulu.',
				409,
				'other-exam'
			);
		}

		if (existing.clientId !== clientId) {
			const updated = await mutateAttempt(existing.id, (current) => {
				const violations = (Number(current.violations) || 0) + 1;
				return {
					violations,
					strikes: (Number(current.strikes) || 0) + 1,
					lastViolationAt: iso(now),
					lastViolationReason: 'Membuka ujian dari perangkat lain',
					updatedAt: iso(now)
				};
			});

			if (updated) {
				await recordAttemptLog({
					attempt: updated,
					kind: 'violation',
					reason: 'Membuka ujian dari perangkat lain',
					totalViolations: updated.violations
				});
			}

			throw new AttemptError(
				'Sesi ujian ini sedang aktif di perangkat lain. Minta guru mengakhiri sesi lama sebelum mencoba lagi.',
				409,
				'other-device'
			);
		}

		return resumeAttempt(existing.id, clientId, now);
	}

	/** @type {import('./store.js').Attempt} */
	const attempt = {
		id: randomUUID(),
		examId: exam.id,
		subject: exam.subject,
		studentName,
		nisn,
		clientId,
		status: 'active',
		startedAt: iso(now),
		deadline: now + Math.max(1, Number(exam.duration) || 1) * 60 * 1000,
		violations: 0,
		strikes: 0,
		unlockCount: 0,
		resumeCount: 0,
		extensionCount: 0,
		extendedMs: 0,
		lastExtendedAt: null,
		lastExtensionReason: null,
		lastResumeAt: iso(now),
		lastViolationAt: null,
		lastViolationReason: null,
		createdAt: iso(now),
		updatedAt: iso(now)
	};

	await createAttempt(attempt);
	return { attempt, resumed: false };
}

/**
 * Resume an attempt after a page reload. The server deadline is authoritative,
 * so reloading does not grant extra time. After the grace window a reload is
 * also recorded as a violation and a strike.
 *
 * @param {string} id
 * @param {string} clientId
 * @param {number} [now]
 */
export async function resumeAttempt(id, clientId, now = Date.now()) {
	const attempt = await findAttempt(id);
	if (!attempt) throw new AttemptError('Sesi ujian tidak ditemukan.', 404, 'not-found');
	if (attempt.clientId !== clientId) {
		throw new AttemptError('Sesi ujian ini bukan milik perangkat Anda.', 403, 'wrong-device');
	}
	if (effectiveStatus(attempt, now) === 'finished') {
		throw new AttemptError('Sesi ujian sudah berakhir.', 409, 'finished');
	}
	if (effectiveStatus(attempt, now) === 'expired') {
		let justExpired = false;
		if (attempt.status === 'active') {
			const updated = await mutateAttempt(id, (current) => {
				if (current.status !== 'active') return null;
				justExpired = true;
				return {
					status: 'expired',
					endedAt: iso(now),
					exitReason: 'Waktu ujian habis',
					updatedAt: iso(now)
				};
			});

			if (justExpired && updated) {
				await recordAttemptLog({
					attempt: updated,
					kind: 'expired',
					reason: 'Waktu ujian habis',
					totalViolations: updated.violations
				});
			}
		}
		throw new AttemptError('Waktu ujian sudah habis.', 409, 'expired');
	}

	let reloadCounted = false;

	const updated = await mutateAttempt(id, (current) => {
		if (current.status === 'finished') return null;

		const lastResume = Date.parse(current.lastResumeAt || current.startedAt || '') || 0;
		const afterExtension = Boolean(current.resumeAfterExtension);
		/** @type {Partial<import('./store.js').Attempt>} */
		const patch = {
			resumeCount: (Number(current.resumeCount) || 0) + 1,
			lastResumeAt: iso(now),
			updatedAt: iso(now)
		};

		if (afterExtension) {
			patch.resumeAfterExtension = false;
		}

		if (
			!afterExtension &&
			current.status === 'active' &&
			now - lastResume > EXAM_POLICY.attemptResumeGraceMs
		) {
			patch.violations = (Number(current.violations) || 0) + 1;
			patch.strikes = (Number(current.strikes) || 0) + 1;
			patch.lastViolationAt = iso(now);
			patch.lastViolationReason = 'Memuat ulang halaman ujian';
			reloadCounted = true;
		}

		return patch;
	});

	if (!updated) throw new AttemptError('Sesi ujian tidak ditemukan.', 404, 'not-found');

	if (reloadCounted) {
		await recordAttemptLog({
			attempt: updated,
			kind: 'reload',
			reason: 'Memuat ulang halaman ujian',
			totalViolations: updated.violations
		});
	}

	return { attempt: updated, resumed: true };
}

/**
 * Lightweight status check used by the open exam page. It lets the server end
 * a session when the teacher presses "Akhiri Sesi" or when the deadline has
 * passed, even if the student never reloads the page.
 *
 * @param {string} id
 * @param {string} clientId
 * @param {number} [now]
 */
export async function heartbeatAttempt(id, clientId, now = Date.now()) {
	const attempt = await findAttemptStatus(id);
	if (!attempt) throw new AttemptError('Sesi ujian tidak ditemukan.', 404, 'not-found');
	if (attempt.clientId !== clientId) {
		throw new AttemptError('Sesi ujian ini bukan milik perangkat Anda.', 403, 'wrong-device');
	}

	let current = attempt;

	if (attempt.status === 'active' && now >= Number(attempt.deadline)) {
		let justExpired = false;
		const updated = await mutateAttempt(id, (latest) => {
			if (latest.status !== 'active' || now < Number(latest.deadline)) return null;
			justExpired = true;
			return {
				status: 'expired',
				endedAt: iso(now),
				exitReason: 'Waktu ujian habis',
				updatedAt: iso(now)
			};
		});

		if (updated) current = updated;
		if (justExpired && updated) {
			await recordAttemptLog({
				attempt: updated,
				kind: 'expired',
				reason: 'Waktu ujian habis',
				totalViolations: updated.violations
			});
		}
	}

	return toClientStatus(current, now);
}

/**
 * Teacher adds time to a session. A reason is mandatory so every extension is
 * auditable. An expired attempt becomes active again with the new deadline.
 *
 * @param {string} id
 * @param {{ minutes: number, reason: string, now?: number }} options
 */
export async function extendAttempt(id, { minutes, reason, now = Date.now() }) {
	const existing = await findAttempt(id);
	if (!existing) throw new AttemptError('Sesi ujian tidak ditemukan.', 404, 'not-found');
	if (existing.status === 'finished') {
		throw new AttemptError('Sesi ujian sudah diakhiri dan tidak bisa ditambah waktu.', 409, 'finished');
	}

	const amount = Number(minutes);
	if (!Number.isInteger(amount) || amount < 1 || amount > 120) {
		throw new AttemptError('Tambahan waktu harus antara 1 dan 120 menit.', 400, 'invalid-minutes');
	}

	const cleanReason = String(reason ?? '').trim().slice(0, EXAM_POLICY.maxViolationReasonLength);
	if (cleanReason.length < 5) {
		throw new AttemptError('Alasan penambahan waktu wajib diisi minimal 5 karakter.', 400, 'reason-required');
	}

	const addMs = amount * 60 * 1000;
	const updated = await mutateAttempt(id, (current) => {
		if (current.status === 'finished') return null;
		const base = Math.max(now, Number(current.deadline) || 0);
		const wasExpired = current.status === 'expired';
		/** @type {Partial<import('./store.js').Attempt>} */
		const patch = {
			status: 'active',
			deadline: base + addMs,
			endedAt: null,
			exitReason: null,
			extensionCount: (Number(current.extensionCount) || 0) + 1,
			extendedMs: (Number(current.extendedMs) || 0) + addMs,
			lastExtendedAt: iso(now),
			lastExtensionReason: cleanReason,
			updatedAt: iso(now)
		};
		if (wasExpired) patch.resumeAfterExtension = true;
		return patch;
	});

	if (!updated) {
		throw new AttemptError('Sesi ujian sudah diakhiri dan tidak bisa ditambah waktu.', 409, 'finished');
	}

	await recordAttemptLog({
		attempt: updated,
		kind: 'extend',
		reason: `Tambah waktu ${amount} menit: ${cleanReason}`,
		totalViolations: updated.violations
	});

	return updated;
}

/**
 * Record a proctoring violation for an active attempt. The server owns the
 * total count and the strike count, so clearing browser state cannot reset it.
 *
 * @param {string} id
 * @param {string} clientId
 * @param {string} reason
 * @param {number} [now]
 */
export async function recordViolation(id, clientId, reason, now = Date.now()) {
	const cleanReason = String(reason ?? '').trim().slice(0, EXAM_POLICY.maxViolationReasonLength);
	if (!cleanReason) throw new AttemptError('Jenis pelanggaran tidak valid.', 400, 'invalid-reason');

	const existing = await findAttempt(id);
	if (!existing) throw new AttemptError('Sesi ujian tidak ditemukan.', 404, 'not-found');
	if (existing.clientId !== clientId) {
		throw new AttemptError('Sesi ujian ini bukan milik perangkat Anda.', 403, 'wrong-device');
	}
	if (effectiveStatus(existing, now) !== 'active') {
		throw new AttemptError('Sesi ujian sudah berakhir.', 409, 'expired');
	}

	/** @type {string} */
	let outcome = 'deduped';

	const updated = await mutateAttempt(id, (current) => {
		if (current.status !== 'active' || now >= Number(current.deadline)) {
			outcome = 'expired';
			return current.status === 'active' ? { status: 'expired', updatedAt: iso(now) } : null;
		}

		const lastAt = Date.parse(current.lastViolationAt || '') || 0;
		if (
			current.lastViolationReason === cleanReason &&
			now - lastAt < EXAM_POLICY.violationDedupeMs
		) {
			outcome = 'deduped';
			return null;
		}

		outcome = 'incremented';
		const violations = (Number(current.violations) || 0) + 1;
		return {
			violations,
			strikes: (Number(current.strikes) || 0) + 1,
			lastViolationAt: iso(now),
			lastViolationReason: cleanReason,
			updatedAt: iso(now)
		};
	});

	if (!updated) throw new AttemptError('Sesi ujian tidak ditemukan.', 404, 'not-found');
	if (outcome === 'expired') throw new AttemptError('Sesi ujian sudah berakhir.', 409, 'expired');

	if (outcome === 'incremented') {
		await recordAttemptLog({
			attempt: updated,
			kind: 'violation',
			reason: cleanReason,
			totalViolations: updated.violations
		});
	}

	return {
		attempt: updated,
		violations: updated.violations,
		strikes: updated.strikes,
		shouldLock: updated.strikes >= EXAM_POLICY.strikesBeforeLockdown
	};
}

/**
 * Reset strikes after a supervisor unlocks the screen, keeping the total
 * violation count for the audit trail.
 *
 * @param {string} id
 * @param {string} clientId
 * @param {number} [now]
 */
export async function unlockAttempt(id, clientId, now = Date.now()) {
	const existing = await findAttempt(id);
	if (!existing) throw new AttemptError('Sesi ujian tidak ditemukan.', 404, 'not-found');
	if (existing.clientId !== clientId) {
		throw new AttemptError('Sesi ujian ini bukan milik perangkat Anda.', 403, 'wrong-device');
	}
	if (effectiveStatus(existing, now) !== 'active') {
		throw new AttemptError('Sesi ujian sudah berakhir.', 409, 'expired');
	}

	const updated = await mutateAttempt(id, (current) => ({
		strikes: 0,
		unlockCount: (Number(current.unlockCount) || 0) + 1,
		lastUnlockAt: iso(now),
		updatedAt: iso(now)
	}));

	if (!updated) throw new AttemptError('Sesi ujian tidak ditemukan.', 404, 'not-found');

	await recordAttemptLog({
		attempt: updated,
		kind: 'unlock',
		reason: 'Layar ujian dibuka dengan PIN guru',
		totalViolations: updated.violations
	});

	return updated;
}

/**
 * @param {string} id
 * @param {{ clientId?: string, reason: string, now?: number }} options
 */
export async function endAttempt(id, { clientId, reason, now = Date.now() }) {
	const existing = await findAttempt(id);
	if (!existing) throw new AttemptError('Sesi ujian tidak ditemukan.', 404, 'not-found');
	if (clientId && existing.clientId !== clientId) {
		throw new AttemptError('Sesi ujian ini bukan milik perangkat Anda.', 403, 'wrong-device');
	}
	if (existing.status === 'finished') return existing;

	const cleanReason = String(reason ?? 'Selesai').slice(0, EXAM_POLICY.maxViolationReasonLength);
	const updated = await mutateAttempt(id, (current) => ({
		status: 'finished',
		endedAt: iso(now),
		exitReason: cleanReason,
		updatedAt: iso(now)
	}));

	if (!updated) throw new AttemptError('Sesi ujian tidak ditemukan.', 404, 'not-found');

	await recordAttemptLog({
		attempt: updated,
		kind: 'exit',
		reason: cleanReason,
		totalViolations: updated.violations
	});

	return updated;
}

/**
 * @param {number} [now]
 */
export async function listTeacherAttempts(now = Date.now()) {
	return (await listAttempts()).map((attempt) => toTeacherAttempt(attempt, now));
}

/**
 * Teacher delta polling: only attempts changed after `since`, oldest first.
 * Includes finished attempts so the client can remove them from the live list.
 *
 * @param {string} since
 * @param {number} [now]
 */
export async function listTeacherAttemptsSince(since, now = Date.now()) {
	return (await listAttemptsUpdatedSince(since)).map((attempt) =>
		toTeacherAttempt(attempt, now)
	);
}

/**
 * @param {number} [now]
 */
export async function listActiveTeacherAttempts(now = Date.now()) {
	return (await listTeacherAttempts(now)).filter((attempt) => attempt.status === 'active');
}

/**
 * Active sessions plus expired sessions that a teacher may still extend.
 * @param {number} [now]
 */
export async function listOpenTeacherAttempts(now = Date.now()) {
	const cutoff = now - 12 * 60 * 60 * 1000;
	return (await listTeacherAttempts(now)).filter((attempt) => {
		if (attempt.status === 'active') return true;
		if (attempt.status !== 'expired') return false;
		const endedAt = Date.parse(attempt.endedAt || '') || Number(attempt.deadline) || 0;
		return endedAt >= cutoff;
	});
}
