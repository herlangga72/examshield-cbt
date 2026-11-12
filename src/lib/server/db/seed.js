import { randomUUID } from 'node:crypto';
import { hashPassword } from '../password.js';

const DEFAULT_EXAM_PIN = process.env.DEFAULT_EXAM_PIN || '1234';
const GOOGLE_FORM_URL = process.env.GOOGLE_FORM_URL || '';
const GOOGLE_SHEETS_WEBHOOK_URL = process.env.GOOGLE_SHEETS_WEBHOOK_URL || '';
const SUPERADMIN_PASSWORD = process.env.SUPERADMIN_PASSWORD || 'SuperAdmin123';
const SUPERADMIN_USERNAME = process.env.SUPERADMIN_USERNAME || 'superadmin';
const TEACHER_PASSWORD = process.env.TEACHER_PASSWORD || 'Guru123';
const TEACHER_USERNAME = process.env.TEACHER_USERNAME || 'guru';

/** @typedef {{ id:string, username:string, passwordHash:string, role:'teacher'|'superadmin', active:boolean, sessionVersion:number, createdAt:string, updatedAt:string }} Account */
/** @typedef {{ id:string, subject:string, date:string, startTime:string, endTime:string, duration:number, pin:string, url:string, usesGlobalUrl:boolean }} Exam */
/** @typedef {{ googleFormUrl:string, webhookUrl:string, initialized:boolean, updatedAt:string }} Settings */

export function todayISO() {
	return new Date().toISOString().slice(0, 10);
}

/** @returns {Exam} */
export function defaultExam() {
	return {
		id: 'exam_default',
		subject: 'Informatika & Komputer',
		date: todayISO(),
		startTime: '07:00',
		endTime: '16:00',
		duration: 60,
		pin: DEFAULT_EXAM_PIN || '1234',
		// Custom URL for the exam. Empty means "use the global Google Form URL".
		url: '',
		usesGlobalUrl: true
	};
}

/** @returns {Promise<Account[]>} */
export async function buildSeedAccounts() {
	const now = new Date().toISOString();
	/** @type {Account[]} */
	const accounts = [];
	const seen = new Set();

	/** @param {string} username @param {string} password @param {'superadmin'|'teacher'} role */
	const push = async (username, password, role) => {
		const clean = String(username || '').trim().toLowerCase();
		if (!clean || seen.has(clean)) return;
		seen.add(clean);
		accounts.push({
			id: randomUUID(),
			username: clean,
			passwordHash: await hashPassword(password),
			role,
			active: true,
			sessionVersion: 0,
			createdAt: now,
			updatedAt: now
		});
	};

	await push(SUPERADMIN_USERNAME || 'superadmin', SUPERADMIN_PASSWORD || 'SuperAdmin123', 'superadmin');
	await push(TEACHER_USERNAME || 'guru', TEACHER_PASSWORD || 'Guru123', 'teacher');

	return accounts;
}

/** @returns {Settings} */
export function defaultSettings() {
	return {
		googleFormUrl: GOOGLE_FORM_URL || '',
		webhookUrl: GOOGLE_SHEETS_WEBHOOK_URL || '',
		initialized: true,
		updatedAt: new Date().toISOString()
	};
}
