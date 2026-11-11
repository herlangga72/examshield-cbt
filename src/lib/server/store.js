import fs from 'node:fs';
import path from 'node:path';
import {
	DATA_DIR,
	DEFAULT_EXAM_PIN,
	GOOGLE_FORM_URL,
	GOOGLE_SHEETS_WEBHOOK_URL
} from '$app/env/private';

const dataDirectory = DATA_DIR
	? path.resolve(DATA_DIR)
	: path.resolve(process.cwd(), 'data');
const STORE_FILE = path.join(dataDirectory, 'store.json');

/** @typedef {{ id:string, subject:string, date:string, startTime:string, endTime:string, duration:number, pin:string, url:string, usesEnvUrl:boolean }} Exam */
/** @typedef {{ timestamp:string, studentName:string, nisn:string, subject:string, violationType:string, totalViolations:number }} ViolationLog */
/** @typedef {{ exams:Exam[], logs:ViolationLog[], settings:{ webhookUrl:string } }} Store */

/** @type {Store | null} */
let cache = null;

function todayISO() {
	return new Date().toISOString().slice(0, 10);
}

/** @returns {Store} */
function defaultState() {
	return {
		exams: [
			{
				id: 'exam_default',
				subject: 'Informatika & Komputer',
				date: todayISO(),
				startTime: '07:00',
				endTime: '16:00',
				duration: 60,
				pin: DEFAULT_EXAM_PIN || '1234',
				// The Google Form URL is intentionally NOT stored here. It lives only
				// in .env (server-only) and is resolved when a student unlocks the exam.
				url: '',
				usesEnvUrl: true
			}
		],
		logs: [],
		settings: { webhookUrl: GOOGLE_SHEETS_WEBHOOK_URL || '' }
	};
}

/**
 * @param {Partial<Store>} raw
 * @returns {Store}
 */
function normalise(raw) {
	const base = defaultState();
	return {
		exams: Array.isArray(raw.exams) ? raw.exams : base.exams,
		logs: Array.isArray(raw.logs) ? raw.logs : base.logs,
		settings: { ...base.settings, ...(raw.settings || {}) }
	};
}

/** @returns {Store} */
export function readStore() {
	if (cache) return cache;

	try {
		if (fs.existsSync(STORE_FILE)) {
			const parsed = JSON.parse(fs.readFileSync(STORE_FILE, 'utf8'));
			cache = normalise(parsed);
			return cache;
		}
	} catch (error) {
		console.error('[examshield] Failed to read data store, starting fresh:', error);
	}

	cache = defaultState();
	persist(cache);
	return cache;
}

/** @param {Store} state */
function persist(state) {
	try {
		fs.mkdirSync(dataDirectory, { recursive: true });
		const tempFile = `${STORE_FILE}.tmp`;
		fs.writeFileSync(tempFile, JSON.stringify(state, null, 2), 'utf8');
		fs.renameSync(tempFile, STORE_FILE);
	} catch (error) {
		console.error('[examshield] Failed to write data store:', error);
	}
}

/** @param {Store} state */
export function writeStore(state) {
	cache = normalise(state);
	persist(cache);
	return cache;
}

/** @param {Store} state */
export function commit(state) {
	cache = state;
	persist(cache);
}

/** @param {Exam} exam */
export function examUrl(exam) {
	if (exam.url) return exam.url;
	if (exam.usesEnvUrl) return GOOGLE_FORM_URL || '';
	return '';
}

/** @param {Exam} exam */
export function toPublicExam(exam) {
	return {
		id: exam.id,
		subject: exam.subject,
		date: exam.date,
		startTime: exam.startTime,
		endTime: exam.endTime,
		duration: exam.duration,
		hasForm: Boolean(examUrl(exam))
	};
}

/** @param {Exam} exam */
export function toTeacherExam(exam) {
	return { ...toPublicExam(exam), pin: exam.pin, url: exam.url, usesEnvUrl: exam.usesEnvUrl };
}

export function listPublicExams() {
	return readStore().exams.map(toPublicExam);
}

export function listTeacherExams() {
	return readStore().exams.map(toTeacherExam);
}

/** @param {string} id */
export function findExam(id) {
	return readStore().exams.find((exam) => exam.id === id) || null;
}

/** @returns {ViolationLog[]} */
export function listLogs() {
	return readStore().logs;
}

export function getSettings() {
	return readStore().settings;
}

/** @param {{ webhookUrl?: string }} settings */
export function saveSettings(settings) {
	const store = readStore();
	store.settings = { ...store.settings, ...settings };
	commit(store);
	return store.settings;
}

/** @param {Exam} exam */
export function addExam(exam) {
	const store = readStore();
	store.exams.push(exam);
	commit(store);
	return exam;
}

/** @param {string} id */
export function deleteExam(id) {
	const store = readStore();
	const index = store.exams.findIndex((exam) => exam.id === id);
	if (index === -1) return false;
	store.exams.splice(index, 1);
	commit(store);
	return true;
}

/** @param {ViolationLog} log */
export function addLog(log) {
	const store = readStore();
	store.logs.push(log);
	commit(store);
	return log;
}
