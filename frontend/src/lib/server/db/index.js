import path from 'node:path';
import {
	DATA_DIR,
	DATA_DRIVER,
	FIREBASE_PROJECT_ID,
	FIREBASE_SERVICE_ACCOUNT,
	FIREBASE_SERVICE_ACCOUNT_BASE64,
	FIREBASE_SERVICE_ACCOUNT_PATH
} from '$app/env/private';
import { createFileDatabase } from './file.js';

/** @type {Promise<any> | null} */
let databasePromise = null;
/** @type {string | null} */
let driverOverride = null;

function hasFirebaseCredentials() {
	return Boolean(
		FIREBASE_SERVICE_ACCOUNT ||
			FIREBASE_SERVICE_ACCOUNT_BASE64 ||
			FIREBASE_SERVICE_ACCOUNT_PATH ||
			FIREBASE_PROJECT_ID ||
			process.env.GOOGLE_APPLICATION_CREDENTIALS ||
			process.env.FIRESTORE_EMULATOR_HOST
	);
}

function chooseDriver() {
	const requested = String(DATA_DRIVER || '').trim().toLowerCase();
	if (requested === 'firestore' || requested === 'file') {
		driverOverride = requested;
		return requested;
	}
	driverOverride = null;
	return hasFirebaseCredentials() ? 'firestore' : 'file';
}

async function getDatabase() {
	if (!databasePromise) {
		const driver = chooseDriver();

		databasePromise = (async () => {
			if (driver === 'firestore') {
				const { createFirestoreDatabase } = await import('./firestore.js');
				const database = createFirestoreDatabase({
					serviceAccount: FIREBASE_SERVICE_ACCOUNT,
					serviceAccountBase64: FIREBASE_SERVICE_ACCOUNT_BASE64,
					serviceAccountPath: FIREBASE_SERVICE_ACCOUNT_PATH,
					projectId: FIREBASE_PROJECT_ID
				});
				await database.init();
				console.log('[examshield] Database driver: Firestore');
				return database;
			}

			const dataDir = DATA_DIR ? path.resolve(DATA_DIR) : path.resolve(process.cwd(), 'data');
			const database = createFileDatabase(dataDir);
			await database.init();
			console.log(`[examshield] Database driver: file (${dataDir})`);
			return database;
		})();
	}

	return databasePromise;
}

export async function listAccounts() {
	return (await getDatabase()).listAccounts();
}

/** @param {string} id */
export async function findAccountById(id) {
	return (await getDatabase()).findAccountById(id);
}

/** @param {string} username */
export async function findAccountByUsername(username) {
	return (await getDatabase()).findAccountByUsername(username);
}

/** @param {any} account */
export async function createAccount(account) {
	return (await getDatabase()).createAccount(account);
}

/** @param {string} id @param {any} patch */
export async function updateAccount(id, patch) {
	return (await getDatabase()).updateAccount(id, patch);
}

/** @param {string} id */
export async function deleteAccount(id) {
	return (await getDatabase()).deleteAccount(id);
}

export async function countActiveSuperadmins() {
	return (await getDatabase()).countActiveSuperadmins();
}

export async function listExams() {
	return (await getDatabase()).listExams();
}

/** @param {string} id */
export async function findExam(id) {
	return (await getDatabase()).findExam(id);
}

/** @param {any} exam */
export async function createExam(exam) {
	return (await getDatabase()).createExam(exam);
}

/** @param {string} id @param {any} patch */
export async function updateExam(id, patch) {
	return (await getDatabase()).updateExam(id, patch);
}

/** @param {string} id */
export async function deleteExam(id) {
	return (await getDatabase()).deleteExam(id);
}

/** @param {number} [limit] */
export async function listRecentLogs(limit = 500) {
	return (await getDatabase()).listRecentLogs(limit);
}

/** @param {string} since @param {number} [limit] */
export async function listLogsSince(since, limit = 1000) {
	return (await getDatabase()).listLogsSince(since, limit);
}

/** @param {number} [limit] */
export async function listAttempts(limit = 500) {
	return (await getDatabase()).listAttempts(limit);
}

/** @param {number} [limit] */
export async function listActiveAttempts(limit = 500) {
	return (await getDatabase()).listActiveAttempts(limit);
}

/** @param {string} id */
export async function findAttempt(id) {
	return (await getDatabase()).findAttempt(id);
}

/** @param {string} id */
export async function findAttemptStatus(id) {
	return (await getDatabase()).findAttemptStatus(id);
}

/** @param {string} since @param {number} [limit] @returns {Promise<any[]>} */
export async function listAttemptsUpdatedSince(since, limit = 500) {
	return (await getDatabase()).listAttemptsUpdatedSince(since, limit);
}

/** @param {string} nisn */
export async function findAttemptsByNisn(nisn) {
	return (await getDatabase()).findAttemptsByNisn(nisn);
}

/** @param {any} attempt */
export async function createAttempt(attempt) {
	return (await getDatabase()).createAttempt(attempt);
}

/** @param {string} id @param {(current:any) => any} mutator */
export async function mutateAttempt(id, mutator) {
	return (await getDatabase()).mutateAttempt(id, mutator);
}

/** @param {any} log */
export async function createLog(log) {
	return (await getDatabase()).createLog(log);
}

export async function getSettings() {
	return (await getDatabase()).getSettings();
}

/** @param {any} patch */
export async function updateSettings(patch) {
	return (await getDatabase()).updateSettings(patch);
}

export async function databaseInfo() {
	const database = await getDatabase();
	return {
		...database.info(),
		driverOverride,
		firebaseConfigured: hasFirebaseCredentials()
	};
}
