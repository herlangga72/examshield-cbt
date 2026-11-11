import { randomInt } from 'node:crypto';
import { GOOGLE_FORM_URL } from '$app/env/private';
import * as db from './db/index.js';

/** @typedef {{ id:string, subject:string, date:string, startTime:string, endTime:string, duration:number, pin:string, url:string, usesGlobalUrl:boolean }} Exam */
/** @typedef {{ timestamp:string, studentName:string, nisn:string, subject:string, violationType:string, totalViolations:number, createdAt?:string, id?:string }} ViolationLog */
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

export async function listLogs() {
	return db.listLogs();
}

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

/** @param {ViolationLog} log */
export async function addLog(log) {
	return db.createLog(log);
}

export async function databaseInfo() {
	return db.databaseInfo();
}
