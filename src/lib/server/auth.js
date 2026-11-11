import { createHmac, timingSafeEqual } from 'node:crypto';
import {
	EXIT_PIN,
	SESSION_SECRET,
	TEACHER_PASSWORD,
	TEACHER_USERNAME
} from '$app/env/private';

const COOKIE_NAME = 'examshield_teacher';
const SESSION_MAX_AGE = 12 * 60 * 60; // 12 hours

function secret() {
	return SESSION_SECRET || 'examshield-dev-secret-change-me';
}

function teacherUsername() {
	return TEACHER_USERNAME || 'guru';
}

function teacherPassword() {
	return TEACHER_PASSWORD || 'Guru123';
}

export function exitPin() {
	return EXIT_PIN || 'Guru123';
}

/** @param {string} payload */
function sign(payload) {
	return createHmac('sha256', secret()).update(payload).digest('base64url');
}

/**
 * @param {unknown} a
 * @param {unknown} b
 */
function safeEqual(a, b) {
	const bufA = Buffer.from(String(a));
	const bufB = Buffer.from(String(b));
	if (bufA.length !== bufB.length) return false;
	return timingSafeEqual(bufA, bufB);
}

/** @param {string} username */
function createToken(username) {
	const payload = JSON.stringify({ u: username, t: Date.now() });
	const encoded = Buffer.from(payload, 'utf8').toString('base64url');
	return `${encoded}.${sign(encoded)}`;
}

/** @param {string | undefined} token */
function verifyToken(token) {
	if (!token) return false;
	const [encoded, signature] = token.split('.');
	if (!encoded || !signature) return false;
	if (!safeEqual(signature, sign(encoded))) return false;

	try {
		const payload = JSON.parse(Buffer.from(encoded, 'base64url').toString('utf8'));
		if (payload.u !== teacherUsername()) return false;
		if (!Number.isFinite(payload.t)) return false;
		if (Date.now() - payload.t > SESSION_MAX_AGE * 1000) return false;
		return true;
	} catch {
		return false;
	}
}

/**
 * @param {string} username
 * @param {string} password
 */
export function verifyTeacherLogin(username, password) {
	const userOk = safeEqual(String(username).trim().toLowerCase(), teacherUsername().toLowerCase());
	const passOk = safeEqual(password, teacherPassword());
	return userOk && passOk;
}

/** @param {string} pin */
export function verifyExitPin(pin) {
	return safeEqual(pin, exitPin());
}

/** @param {import('@sveltejs/kit').Cookies} cookies */
export function isTeacher(cookies) {
	return verifyToken(cookies.get(COOKIE_NAME));
}

/** @param {import('@sveltejs/kit').Cookies} cookies */
export function setTeacherCookie(cookies) {
	cookies.set(COOKIE_NAME, createToken(teacherUsername()), {
		path: '/',
		httpOnly: true,
		sameSite: 'lax',
		secure: process.env.NODE_ENV === 'production' && process.env.COOKIE_SECURE !== 'false',
		maxAge: SESSION_MAX_AGE
	});
}

/** @param {import('@sveltejs/kit').Cookies} cookies */
export function clearTeacherCookie(cookies) {
	cookies.delete(COOKIE_NAME, { path: '/' });
}
