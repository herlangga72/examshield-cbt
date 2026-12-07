import fs from 'node:fs';
import path from 'node:path';
import { applicationDefault, cert, getApps, initializeApp } from 'firebase-admin/app';
import { FieldPath, getFirestore } from 'firebase-admin/firestore';
import { buildSeedAccounts, defaultExam, defaultSettings } from './seed.js';

/**
 * Firestore-backed database. The rest of the app is unaware of the driver.
 *
 * @param {{
 *   serviceAccount?: string,
 *   serviceAccountBase64?: string,
 *   serviceAccountPath?: string,
 *   projectId?: string
 * }} config
 */
/** @param {any} config */
export function createFirestoreDatabase(config) {
	/** @type {any} */
	let db;
	let projectId = config.projectId || '';

	function initFirebase() {
		if (db) return;

		let credential;
		if (config.serviceAccount) {
			credential = cert(JSON.parse(config.serviceAccount));
		} else if (config.serviceAccountBase64) {
			const json = Buffer.from(config.serviceAccountBase64, 'base64').toString('utf8');
			credential = cert(JSON.parse(json));
		} else if (config.serviceAccountPath) {
			const json = fs.readFileSync(path.resolve(config.serviceAccountPath), 'utf8');
			credential = cert(JSON.parse(json));
		} else if (process.env.FIRESTORE_EMULATOR_HOST) {
			// The emulator accepts unauthenticated connections.
			credential = undefined;
		} else {
			credential = applicationDefault();
		}

		const app =
			getApps().find((item) => item.name === 'examshield') ??
			initializeApp(
				{
					...(credential ? { credential } : {}),
					projectId: projectId || (process.env.FIRESTORE_EMULATOR_HOST ? 'demo-examshield' : undefined)
				},
				'examshield'
			);

		projectId = app.options.projectId || projectId;
		db = getFirestore(app);
	}

	/** @param {any} doc */
	function accountFromDoc(doc) {
		const data = doc.data() || {};
		return { id: doc.id, ...data };
	}

	/** @param {any} doc */
	function examFromDoc(doc) {
		const data = doc.data() || {};
		return {
			...data,
			usesGlobalUrl: data.usesGlobalUrl ?? data.usesEnvUrl ?? !data.url
		};
	}

	const ATTEMPT_STATUS_FIELDS = [
		'clientId',
		'status',
		'deadline',
		'violations',
		'strikes',
		'unlockCount',
		'extensionCount',
		'endedAt',
		'exitReason',
		'updatedAt'
	];

	/** @param {any} doc */
	function attemptStatusFromDoc(doc) {
		const data = doc.data() || {};
		return { id: doc.id, ...data };
	}

	async function init() {
		initFirebase();

		const settingsRef = db.doc('settings/portal');
		const settingsSnap = await settingsRef.get();

		if (!settingsSnap.exists) {
			const accounts = await buildSeedAccounts();
			const batch = db.batch();

			for (const account of accounts) {
				batch.set(db.collection('accounts').doc(account.id), account);
			}

			batch.set(db.collection('exams').doc('exam_default'), defaultExam());
			batch.set(settingsRef, defaultSettings());
			await batch.commit();
			return;
		}

		// Never leave the portal without a way to log in.
		const accountSnap = await db.collection('accounts').limit(1).get();
		if (accountSnap.empty) {
			const accounts = await buildSeedAccounts();
			const batch = db.batch();
			for (const account of accounts) {
				batch.set(db.collection('accounts').doc(account.id), account);
			}
			await batch.commit();
		}

		const data = settingsSnap.data() || {};
		const patch = {};
		if (data.googleFormUrl === undefined) patch.googleFormUrl = defaultSettings().googleFormUrl;
		if (data.webhookUrl === undefined) patch.webhookUrl = defaultSettings().webhookUrl;
		if (!data.initialized) patch.initialized = true;
		if (Object.keys(patch).length > 0) {
			await settingsRef.set({ ...patch, updatedAt: new Date().toISOString() }, { merge: true });
		}

	}

	return {
		init,

		async listAccounts() {
			const snapshot = await db.collection('accounts').orderBy('createdAt', 'asc').get();
			return snapshot.docs.map(accountFromDoc);
		},

		/** @param {string} id */
		async findAccountById(id) {
			const snap = await db.collection('accounts').doc(id).get();
			return snap.exists ? accountFromDoc(snap) : null;
		},

		/** @param {string} username */
		async findAccountByUsername(username) {
			const clean = String(username).trim().toLowerCase();
			const snapshot = await db
				.collection('accounts')
				.where('username', '==', clean)
				.limit(1)
				.get();
			const doc = snapshot.docs[0];
			return doc ? accountFromDoc(doc) : null;
		},

		/** @param {any} account */
		async createAccount(account) {
			await db.collection('accounts').doc(account.id).set(account);
			return { ...account };
		},

		/** @param {string} id @param {any} patch */
		async updateAccount(id, patch) {
			const ref = db.collection('accounts').doc(id);
			const snap = await ref.get();
			if (!snap.exists) return null;
			const updatedAt = new Date().toISOString();
			await ref.set({ ...patch, updatedAt }, { merge: true });
			return accountFromDoc(await ref.get());
		},

		/** @param {string} id */
		async deleteAccount(id) {
			const ref = db.collection('accounts').doc(id);
			const snap = await ref.get();
			if (!snap.exists) return false;
			await ref.delete();
			return true;
		},

		async countActiveSuperadmins() {
			const snapshot = await db
				.collection('accounts')
				.where('role', '==', 'superadmin')
				.get();
			return snapshot.docs
				.map(accountFromDoc)
				.filter((/** @type {any} */ account) => account.active).length;
		},

		async listExams() {
			const snapshot = await db.collection('exams').get();
			return snapshot.docs.map(examFromDoc);
		},

		/** @param {string} id */
		async findExam(id) {
			const snap = await db.collection('exams').doc(id).get();
			return snap.exists ? examFromDoc(snap) : null;
		},

		/** @param {any} exam */
		async createExam(exam) {
			await db.collection('exams').doc(exam.id).set(exam);
			return { ...exam };
		},

		/** @param {string} id @param {any} patch */
		async updateExam(id, patch) {
			const ref = db.collection('exams').doc(id);
			const snap = await ref.get();
			if (!snap.exists) return null;
			await ref.set(patch, { merge: true });
			return examFromDoc(await ref.get());
		},

		/** @param {string} id */
		async deleteExam(id) {
			const ref = db.collection('exams').doc(id);
			const snap = await ref.get();
			if (!snap.exists) return false;
			await ref.delete();
			return true;
		},

		/**
		 * @param {number} [limit]
		 */
		async listRecentLogs(limit = 500) {
			const snapshot = await db
				.collection('logs')
				.orderBy('createdAt', 'desc')
				.limit(Math.max(1, limit))
				.get();
			return snapshot.docs.map((/** @type {any} */ doc) => ({
				id: doc.id,
				...(doc.data() || {})
			}));
		},

		/**
		 * @param {string} since
		 * @param {number} [limit]
		 */
		async listLogsSince(since, limit = 1000) {
			const snapshot = await db
				.collection('logs')
				.where('createdAt', '>=', since)
				.orderBy('createdAt', 'desc')
				.limit(Math.max(1, limit))
				.get();
			return snapshot.docs.map((/** @type {any} */ doc) => ({
				id: doc.id,
				...(doc.data() || {})
			}));
		},

		/**
		 * @param {number} [limit]
		 */
		async listAttempts(limit = 500) {
			const snapshot = await db
				.collection('attempts')
				.orderBy('createdAt', 'desc')
				.limit(Math.max(1, limit))
				.get();
			return snapshot.docs.map((/** @type {any} */ doc) => ({
				id: doc.id,
				...(doc.data() || {})
			}));
		},

		/**
		 * Active sessions only. Deliberately no orderBy, so this needs no
		 * composite Firestore index and stays cheap during live monitoring.
		 * @param {number} [limit]
		 */
		async listActiveAttempts(limit = 500) {
			const snapshot = await db
				.collection('attempts')
				.where('status', '==', 'active')
				.limit(Math.max(1, limit))
				.get();
			return snapshot.docs.map((/** @type {any} */ doc) => ({
				id: doc.id,
				...(doc.data() || {})
			}));
		},

		/** @param {string} id */
		async findAttempt(id) {
			const snap = await db.collection('attempts').doc(id).get();
			return snap.exists ? { id: snap.id, ...(snap.data() || {}) } : null;
		},

		/**
		 * Read only the fields the heartbeat needs. Firestore still counts this
		 * as one document read, but the response is smaller.
		 * @param {string} id
		 */
		async findAttemptStatus(id) {
			const snapshot = await db
				.collection('attempts')
				.where(FieldPath.documentId(), '==', id)
				.select(...ATTEMPT_STATUS_FIELDS)
				.limit(1)
				.get();
			const doc = snapshot.docs[0];
			return doc ? attemptStatusFromDoc(doc) : null;
		},

		/**
		 * Changed attempts since an ISO timestamp, oldest first.
		 * @param {string} since
		 * @param {number} [limit]
		 */
		async listAttemptsUpdatedSince(since, limit = 500) {
			const snapshot = await db
				.collection('attempts')
				.where('updatedAt', '>', since)
				.orderBy('updatedAt', 'asc')
				.limit(Math.max(1, limit))
				.get();
			return snapshot.docs.map((/** @type {any} */ doc) => ({
				id: doc.id,
				...(doc.data() || {})
			}));
		},

		/** @param {string} nisn */
		async findAttemptsByNisn(nisn) {
			const snapshot = await db.collection('attempts').where('nisn', '==', nisn).get();
			return snapshot.docs.map((/** @type {any} */ doc) => ({
				id: doc.id,
				...(doc.data() || {})
			}));
		},

		/** @param {any} attempt */
		async createAttempt(attempt) {
			await db.collection('attempts').doc(attempt.id).set(attempt);
			return { ...attempt };
		},

		/**
		 * @param {string} id
		 * @param {(current: any) => any} mutator
		 */
		async mutateAttempt(id, mutator) {
			const ref = db.collection('attempts').doc(id);
			return db.runTransaction(async (/** @type {any} */ tx) => {
				const snap = await tx.get(ref);
				if (!snap.exists) return null;

				const current = { id: snap.id, ...(snap.data() || {}) };
				const patch = mutator(current);
				if (!patch) return current;

				tx.set(ref, patch, { merge: true });
				return { ...current, ...patch };
			});
		},

		/** @param {any} log */
		async createLog(log) {
			const ref = db.collection('logs').doc();
			const entry = { ...log, id: ref.id, createdAt: new Date().toISOString() };
			await ref.set(entry);
			return entry;
		},

		async getSettings() {
			const snap = await db.doc('settings/portal').get();
			return { ...defaultSettings(), ...(snap.data() || {}) };
		},

		/** @param {any} patch */
		async updateSettings(patch) {
			const ref = db.doc('settings/portal');
			await ref.set({ ...patch, updatedAt: new Date().toISOString() }, { merge: true });
			const snap = await ref.get();
			return { ...defaultSettings(), ...(snap.data() || {}) };
		},

		info() {
			return { driver: 'firestore', projectId };
		}
	};
}
