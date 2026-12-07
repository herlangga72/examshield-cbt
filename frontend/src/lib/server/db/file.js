import fs from 'node:fs';
import path from 'node:path';
import { randomUUID } from 'node:crypto';
import { buildSeedAccounts, defaultExam, defaultSettings } from './seed.js';

/**
 * @param {string} dataDir
 */
export function createFileDatabase(dataDir) {
	const storeFile = path.join(dataDir, 'store.json');

	/** @type {{ accounts:any[], exams:any[], logs:any[], attempts:any[], settings:any } | null} */
	let state = null;
	/** @type {Map<any, any>} */
	const attemptsById = new Map();

	function indexAttempts() {
		attemptsById.clear();
		for (const attempt of state?.attempts ?? []) {
			// Match Array.find's first-match behavior if legacy data has duplicates.
			if (!attemptsById.has(attempt.id)) attemptsById.set(attempt.id, attempt);
		}
	}

	/** @param {any} attempt */
	function attemptStatus(attempt) {
		return {
			id: attempt.id,
			clientId: attempt.clientId,
			status: attempt.status,
			deadline: attempt.deadline,
			violations: attempt.violations,
			strikes: attempt.strikes,
			unlockCount: attempt.unlockCount,
			extensionCount: attempt.extensionCount,
			endedAt: attempt.endedAt ?? null,
			exitReason: attempt.exitReason ?? null,
			updatedAt: attempt.updatedAt
		};
	}

	/** @param {any} raw */
	function normalise(raw) {
		const base = {
			accounts: [],
			exams: [],
			logs: [],
			attempts: [],
			settings: defaultSettings()
		};

		if (!raw || typeof raw !== 'object') return base;

		const exams = Array.isArray(raw.exams)
			? raw.exams.map((/** @type {any} */ exam) => ({
					...exam,
					usesGlobalUrl: exam.usesGlobalUrl ?? exam.usesEnvUrl ?? !exam.url
				}))
			: [];

		return {
			accounts: Array.isArray(raw.accounts) ? raw.accounts : base.accounts,
			exams,
			logs: Array.isArray(raw.logs) ? raw.logs : base.logs,
			attempts: Array.isArray(raw.attempts) ? raw.attempts : base.attempts,
			settings: {
				...base.settings,
				...(raw.settings || {}),
				googleFormUrl: raw.settings?.googleFormUrl ?? base.settings.googleFormUrl,
				webhookUrl: raw.settings?.webhookUrl ?? base.settings.webhookUrl
			}
		};
	}

	function persist() {
		if (!state) return;
		fs.mkdirSync(dataDir, { recursive: true });
		const temp = `${storeFile}.tmp`;
		fs.writeFileSync(temp, JSON.stringify(state, null, 2), 'utf8');
		fs.renameSync(temp, storeFile);
	}

	async function init() {
		if (state) return;

		try {
			if (fs.existsSync(storeFile)) {
				state = normalise(JSON.parse(fs.readFileSync(storeFile, 'utf8')));
			}
		} catch (error) {
			console.error('[examshield] Gagal membaca data store lokal:', error);
		}

		if (!state) {
			const [accounts] = await Promise.all([buildSeedAccounts()]);
			state = {
				accounts,
				exams: [defaultExam()],
				logs: [],
				attempts: [],
				settings: defaultSettings()
			};
			indexAttempts();
			persist();
			return;
		}

		indexAttempts();
		let changed = false;
		if (state.accounts.length === 0) {
			state.accounts = await buildSeedAccounts();
			changed = true;
		}
		if (state.exams.length === 0 && !state.settings.initialized) {
			state.exams = [defaultExam()];
			changed = true;
		}
		if (!state.settings.initialized) {
			state.settings.initialized = true;
			state.settings.updatedAt = new Date().toISOString();
			changed = true;
		}
		if (changed) persist();
	}

	return {
		init,

		async listAccounts() {
			return state?.accounts.map((account) => ({ ...account })) ?? [];
		},

		/** @param {string} id */
		async findAccountById(id) {
			const account = state?.accounts.find((item) => item.id === id);
			return account ? { ...account } : null;
		},

		/** @param {string} username */
		async findAccountByUsername(username) {
			const clean = String(username).trim().toLowerCase();
			const account = state?.accounts.find((item) => item.username === clean);
			return account ? { ...account } : null;
		},

		/** @param {any} account */
		async createAccount(account) {
			if (!state) throw new Error('Database belum siap.');
			state.accounts.push({ ...account });
			persist();
			return { ...account };
		},

		/** @param {string} id @param {any} patch */
		async updateAccount(id, patch) {
			if (!state) throw new Error('Database belum siap.');
			const account = state.accounts.find((item) => item.id === id);
			if (!account) return null;
			Object.assign(account, patch, { updatedAt: new Date().toISOString() });
			persist();
			return { ...account };
		},

		/** @param {string} id */
		async deleteAccount(id) {
			if (!state) throw new Error('Database belum siap.');
			const index = state.accounts.findIndex((item) => item.id === id);
			if (index === -1) return false;
			state.accounts.splice(index, 1);
			persist();
			return true;
		},

		async countActiveSuperadmins() {
			return (state?.accounts ?? []).filter(
				(account) => account.role === 'superadmin' && account.active
			).length;
		},

		async listExams() {
			return state?.exams.map((exam) => ({ ...exam })) ?? [];
		},

		/** @param {string} id */
		async findExam(id) {
			const exam = state?.exams.find((item) => item.id === id);
			return exam ? { ...exam } : null;
		},

		/** @param {any} exam */
		async createExam(exam) {
			if (!state) throw new Error('Database belum siap.');
			state.exams.push({ ...exam });
			persist();
			return { ...exam };
		},

		/** @param {string} id @param {any} patch */
		async updateExam(id, patch) {
			if (!state) throw new Error('Database belum siap.');
			const exam = state.exams.find((item) => item.id === id);
			if (!exam) return null;
			Object.assign(exam, patch);
			persist();
			return { ...exam };
		},

		/** @param {string} id */
		async deleteExam(id) {
			if (!state) throw new Error('Database belum siap.');
			const index = state.exams.findIndex((item) => item.id === id);
			if (index === -1) return false;
			state.exams.splice(index, 1);
			persist();
			return true;
		},

		/**
		 * Newest logs only. The violation page and dashboard never need the
		 * entire audit history in one response.
		 * @param {number} [limit]
		 */
		async listRecentLogs(limit = 500) {
			return (
				state?.logs
					.slice()
					.sort((a, b) => String(b.createdAt || '').localeCompare(String(a.createdAt || '')))
					.slice(0, Math.max(1, limit))
					.map((log) => ({ ...log })) ?? []
			);
		},

		/**
		 * Logs created at or after an ISO timestamp, newest first.
		 * @param {string} since
		 * @param {number} [limit]
		 */
		async listLogsSince(since, limit = 1000) {
			return (
				state?.logs
					.filter((log) => String(log.createdAt || '') >= since)
					.slice()
					.sort((a, b) => String(b.createdAt || '').localeCompare(String(a.createdAt || '')))
					.slice(0, Math.max(1, limit))
					.map((log) => ({ ...log })) ?? []
			);
		},

		/**
		 * @param {number} [limit]
		 */
		async listAttempts(limit = 500) {
			return (
				state?.attempts
					.slice()
					.sort((a, b) => String(b.createdAt).localeCompare(String(a.createdAt)))
					.slice(0, Math.max(1, limit))
					.map((attempt) => ({ ...attempt })) ?? []
			);
		},

		/**
		 * Active sessions only, without loading finished history.
		 * @param {number} [limit]
		 */
		async listActiveAttempts(limit = 500) {
			return (
				state?.attempts
					.filter((attempt) => attempt.status === 'active')
					.slice(0, Math.max(1, limit))
					.map((attempt) => ({ ...attempt })) ?? []
			);
		},

		/** @param {string} id */
		async findAttempt(id) {
			const attempt = state?.attempts.find((item) => item.id === id);
			return attempt ? { ...attempt } : null;
		},

		/**
		 * Heartbeat only needs the lifecycle fields, not the full attempt.
		 * @param {string} id
		 */
		async findAttemptStatus(id) {
			const attempt = attemptsById.get(id);
			return attempt ? attemptStatus(attempt) : null;
		},

		/**
		 * Changed attempts since an ISO timestamp, oldest first.
		 * @param {string} since
		 * @param {number} [limit]
		 */
		async listAttemptsUpdatedSince(since, limit = 500) {
			return (
				state?.attempts
					.filter((attempt) => String(attempt.updatedAt || '') > since)
					.slice()
					.sort((a, b) => String(a.updatedAt || '').localeCompare(String(b.updatedAt || '')))
					.slice(0, Math.max(1, limit))
					.map((attempt) => ({ ...attempt })) ?? []
			);
		},

		/** @param {string} nisn */
		async findAttemptsByNisn(nisn) {
			return (
				state?.attempts.filter((attempt) => attempt.nisn === nisn).map((attempt) => ({ ...attempt })) ??
				[]
			);
		},

		/** @param {any} attempt */
		async createAttempt(attempt) {
			if (!state) throw new Error('Database belum siap.');
			const entry = { ...attempt };
			state.attempts.push(entry);
			if (!attemptsById.has(entry.id)) attemptsById.set(entry.id, entry);
			persist();
			return { ...attempt };
		},

		/**
		 * Atomically read-modify-write an attempt. The mutator returns a patch or
		 * null when no change is needed.
		 * @param {string} id
		 * @param {(current: any) => any} mutator
		 */
		async mutateAttempt(id, mutator) {
			if (!state) throw new Error('Database belum siap.');
			const attempt = state.attempts.find((item) => item.id === id);
			if (!attempt) return null;

			const patch = mutator({ ...attempt });
			if (!patch) return { ...attempt };

			Object.assign(attempt, patch);
			if (Object.prototype.hasOwnProperty.call(patch, 'id')) indexAttempts();
			persist();
			return { ...attempt };
		},

		/** @param {any} log */
		async createLog(log) {
			if (!state) throw new Error('Database belum siap.');
			const entry = { ...log, id: randomUUID(), createdAt: new Date().toISOString() };
			state.logs.push(entry);
			persist();
			return entry;
		},

		async getSettings() {
			return { ...(state?.settings ?? defaultSettings()) };
		},

		/** @param {any} patch */
		async updateSettings(patch) {
			if (!state) throw new Error('Database belum siap.');
			state.settings = {
				...state.settings,
				...patch,
				updatedAt: new Date().toISOString()
			};
			persist();
			return { ...state.settings };
		},

		info() {
			return { driver: 'file', dataDir };
		}
	};
}
