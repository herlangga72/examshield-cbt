import { randomInt } from 'node:crypto';
import { GOOGLE_FORM_URL } from '$app/env/private';
import * as db from './db/index.js';

/** @typedef {{ id:string, subject:string, date:string, startTime:string, endTime:string, duration:number, pin:string, url:string, usesGlobalUrl:boolean }} Exam */
/** @typedef {{ timestamp:string, studentName:string, nisn:string, subject:string, violationType:string, totalViolations:number, createdAt?:string, id?:string, kind?:string, attemptId?:string, detail?:string }} ViolationLog */
/** @typedef {{ id:string, examId:string, subject:string, studentName:string, nisn:string, clientId:string, status:'active'|'finished'|'expired', startedAt:string, deadline:number, violations:number, strikes:number, unlockCount:number, unlockCode?:string, unlockCodeUpdatedAt?:string, lastUnlockAt?:string, resumeCount:number, lastResumeAt:string, lastViolationAt?:string|null, lastViolationReason?:string|null, endedAt?:string|null, exitReason?:string|null, extensionCount?:number, extendedMs?:number, lastExtendedAt?:string|null, lastExtensionReason?:string|null, resumeAfterExtension?:boolean, createdAt:string, updatedAt:string }} Attempt */
/** @typedef {{ googleFormUrl:string, webhookUrl:string, initialized?:boolean, updatedAt?:string }} Settings */

/**
 * Resolve the form URL for an exam. A per-exam URL wins; otherwise the global
 * URL from the superadmin dashboard / .env is used.
 * @param {Exam} exam
 * @param {Settings} settings
 */
export function resolveExamUrl(exam, settings) {
	if (exam.url) return exam.url;
	if (exam.usesGlobalUrl !== false) {
		return settings.googleFormUrl || GOOGLE_FORM_URL || '';
	}
	return '';
}

/**
 * @param {Exam} exam
 * @param {Settings} settings
 */
export function toPublicExam(exam, settings) {
	return {
		id: exam.id,
		subject: exam.subject,
		date: exam.date,
		startTime: exam.startTime,
		endTime: exam.endTime,
		duration: exam.duration,
		hasForm: Boolean(resolveExamUrl(exam, settings))
	};
}

/**
 * @param {Exam} exam
 * @param {Settings} settings
 */
export function toTeacherExam(exam, settings) {
	return {
		...toPublicExam(exam, settings),
		pin: exam.pin,
		url: exam.url,
		usesGlobalUrl: exam.usesGlobalUrl !== false
	};
}

export async function listPublicExams() {
	const [exams, settings] = await Promise.all([db.listExams(), db.getSettings()]);
	return exams.map((/** @type {Exam} */ exam) => toPublicExam(exam, settings));
}

export async function listTeacherExams() {
	const [exams, settings] = await Promise.all([db.listExams(), db.getSettings()]);
	return exams.map((/** @type {Exam} */ exam) => toTeacherExam(exam, settings));
}

/** @param {string} id */
export async function findExam(id) {
	return db.findExam(id);
}

/** @param {Exam} exam */
export async function examUrl(exam) {
	const settings = await db.getSettings();
	return resolveExamUrl(exam, settings);
}

/** @param {number} [limit] @returns {Promise<ViolationLog[]>} */
export async function listRecentLogs(limit = 500) {
	return db.listRecentLogs(limit);
}

/** @param {string} since @param {number} [limit] @returns {Promise<ViolationLog[]>} */
export async function listLogsSince(since, limit = 1000) {
	return db.listLogsSince(since, limit);
}

/** @param {number} [limit] @returns {Promise<Attempt[]>} */
export async function listAttempts(limit = 500) {
	return db.listAttempts(limit);
}

/** @param {number} [limit] @returns {Promise<Attempt[]>} */
export async function listActiveAttempts(limit = 500) {
	return db.listActiveAttempts(limit);
}

/** @param {string} id @returns {Promise<Attempt|null>} */
export async function findAttempt(id) {
	return db.findAttempt(id);
}

/** @param {string} id */
export async function findAttemptStatus(id) {
	return db.findAttemptStatus(id);
}

/** @param {string} since @param {number} [limit] @returns {Promise<Attempt[]>} */
export async function listAttemptsUpdatedSince(since, limit = 500) {
	return db.listAttemptsUpdatedSince(since, limit);
}

/** @param {string} nisn @returns {Promise<Attempt[]>} */
export async function findAttemptsByNisn(nisn) {
	return db.findAttemptsByNisn(nisn);
}

/** @param {Attempt} attempt @returns {Promise<Attempt>} */
export async function createAttempt(attempt) {
	return db.createAttempt(attempt);
}

/** @param {string} id @param {(current:Attempt) => Partial<Attempt>|null} mutator @returns {Promise<Attempt|null>} */
export async function mutateAttempt(id, mutator) {
	return db.mutateAttempt(id, mutator);
}

/** @returns {Promise<Settings>} */
export async function getSettings() {
	return db.getSettings();
}

/** @param {Partial<Settings>} patch */
export async function saveSettings(patch) {
	return db.updateSettings(patch);
}

/** @param {Exam} exam */
export async function addExam(exam) {
	return db.createExam(exam);
}

/** @param {string} id */
export async function deleteExam(id) {
	return db.deleteExam(id);
}

/** @param {string} id */
export async function shuffleExamPin(id) {
	const exam = await db.findExam(id);
	if (!exam) return null;

	const currentLength = String(exam.pin ?? '').length;
	const length = currentLength >= 4 && currentLength <= 6 ? currentLength : 4;
	const pin = String(randomInt(0, 10 ** length)).padStart(length, '0');

	return db.updateExam(id, { pin });
}

/** @param {ViolationLog} log @returns {Promise<ViolationLog>} */
export async function addLog(log) {
	return db.createLog(log);
}

export async function databaseInfo() {
	return db.databaseInfo();
}
