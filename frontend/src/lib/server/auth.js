import { createHmac, timingSafeEqual } from 'node:crypto';
import { EXIT_PIN, SESSION_SECRET } from '$app/env/private';
import { findAccountById, findAccountByUsername } from './accounts.js';
import { verifyPassword } from './password.js';

// Firebase Hosting only forwards the reserved `__session` cookie to Cloud Run.
// Using any other name makes authenticated GET requests arrive without a session.
const COOKIE_NAME = '__session';
const LEGACY_COOKIE_NAME = 'examshield_session';
const SESSION_MAX_AGE = 12 * 60 * 60; // 12 hours

// A valid Argon2id hash used only to keep unknown/inactive login attempts as
// slow as real ones, preventing username enumeration through response timing.
const DUMMY_PASSWORD_HASH =
	'$argon2id$v=19$m=19456,t=2,p=1$7rz19ae+PmtA/N0XqigRx4/jjahCSgKVFJZ9XdGvGCo$LIqsux74zHpxoelS86z4m6fWZylaXLll6lSXKAi3eog';

function secret() {
	return SESSION_SECRET || 'examshield-dev-secret-change-me';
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

/**
 * @param {{ id:string, username:string, role:string, sessionVersion?:number }} account
 */
function createToken(account) {
	const payload = JSON.stringify({
		i: account.id,
		u: account.username,
		r: account.role,
		sv: Number(account.sessionVersion) || 0,
		t: Date.now()
	});
	const encoded = Buffer.from(payload, 'utf8').toString('base64url');
	return `${encoded}.${sign(encoded)}`;
}

/** @param {string | undefined} token */
function verifyToken(token) {
	if (!token) return null;
	const [encoded, signature] = token.split('.');
	if (!encoded || !signature) return null;
	if (!safeEqual(signature, sign(encoded))) return null;

	try {
		const payload = JSON.parse(Buffer.from(encoded, 'base64url').toString('utf8'));
		if (typeof payload.i !== 'string') return null;
		if (!Number.isFinite(payload.t)) return null;
		if (Date.now() - payload.t > SESSION_MAX_AGE * 1000) return null;
		return payload;
	} catch {
		return null;
	}
}

/**
 * Verify credentials against the Argon2 hash stored in the database.
 * @param {string} username
 * @param {string} password
 */
export async function verifyAccountCredentials(username, password) {
	const account = await findAccountByUsername(username);
	const valid = await verifyPassword(
		account?.active ? account.passwordHash : DUMMY_PASSWORD_HASH,
		String(password ?? '')
	);
	if (!account || !account.active || !valid) return null;

	return account;
}

/**
 * Verify the signed cookie and re-check the account on every request so that
 * disabling or deleting an account takes effect immediately.
 * @param {import('@sveltejs/kit').Cookies} cookies
 */
export async function resolveSession(cookies) {
	const payload = verifyToken(cookies.get(COOKIE_NAME));
	if (!payload) return null;

	const account = await findAccountById(payload.i);
	if (!account || !account.active) return null;
	if ((Number(payload.sv) || 0) !== (Number(account.sessionVersion) || 0)) return null;

	return {
		id: account.id,
		username: account.username,
		role: account.role
	};
}

/**
 * @param {import('@sveltejs/kit').Cookies} cookies
 * @param {{ id:string, username:string, role:string }} account
 */
export function setSessionCookie(cookies, account) {
	cookies.set(COOKIE_NAME, createToken(account), {
		path: '/',
		httpOnly: true,
		sameSite: 'lax',
		secure: process.env.NODE_ENV === 'production' && process.env.COOKIE_SECURE !== 'false',
		maxAge: SESSION_MAX_AGE
	});
}

/** @param {import('@sveltejs/kit').Cookies} cookies */
export function clearSessionCookie(cookies) {
	cookies.delete(COOKIE_NAME, { path: '/' });
	cookies.delete(LEGACY_COOKIE_NAME, { path: '/' });
}

/** @param {string} pin */
export function verifyExitPin(pin) {
	return safeEqual(pin, exitPin());
}

/**
 * Timing-safe comparison for exam PINs.
 * @param {string} pin
 * @param {string} expected
 */
export function verifyPin(pin, expected) {
	return safeEqual(pin, String(expected ?? ''));
}
