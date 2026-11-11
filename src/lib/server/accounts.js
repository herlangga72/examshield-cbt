import { randomUUID } from 'node:crypto';
import * as db from './db/index.js';
import { hashPassword } from './password.js';

const USERNAME_PATTERN = /^[a-z0-9][a-z0-9._-]{2,31}$/;
const ROLES = new Set(['teacher', 'superadmin']);

/** @param {string} username */
export function normaliseUsername(username) {
	return String(username || '').trim().toLowerCase();
}

/** @param {string} username */
export function validateUsername(username) {
	if (!USERNAME_PATTERN.test(username)) {
		throw new Error(
			'Username harus 3-32 karakter, hanya huruf kecil, angka, titik, garis bawah, atau strip.'
		);
	}
}

/** @param {string} password */
export function validatePassword(password) {
	if (typeof password !== 'string' || password.length < 8) {
		throw new Error('Password minimal 8 karakter.');
	}
	if (password.length > 200) {
		throw new Error('Password maksimal 200 karakter.');
	}
}

/**
 * @param {{ passwordHash?: string, [key: string]: any }} account
 */
export function toPublicAccount(account) {
	const { passwordHash, ...rest } = account;
	return rest;
}

export async function listAccountsPublic() {
	return (await db.listAccounts()).map(toPublicAccount);
}

/** @param {string} username */
export async function findAccountByUsername(username) {
	return db.findAccountByUsername(normaliseUsername(username));
}

/** @param {string} id */
export async function findAccountById(id) {
	return db.findAccountById(id);
}

/**
 * @param {{
 *   username: string,
 *   password: string,
 *   role?: 'teacher' | 'superadmin',
 *   active?: boolean
 * }} input
 */
export async function createAccount(input) {
	const username = normaliseUsername(input.username);
	validateUsername(username);
	validatePassword(input.password);

	const role = input.role && ROLES.has(input.role) ? input.role : 'teacher';

	const existing = await db.findAccountByUsername(username);
	if (existing) throw new Error('Username sudah dipakai.');

	const now = new Date().toISOString();
	const account = {
		id: randomUUID(),
		username,
		passwordHash: await hashPassword(input.password),
		role,
		active: input.active !== false,
		createdAt: now,
		updatedAt: now
	};

	await db.createAccount(account);
	return toPublicAccount(account);
}

/**
 * @param {string} id
 * @param {{
 *   username?: string,
 *   password?: string,
 *   role?: 'teacher' | 'superadmin',
 *   active?: boolean
 * }} patch
 * @param {string} actorId
 */
export async function updateAccount(id, patch, actorId) {
	const existing = await db.findAccountById(id);
	if (!existing) throw new Error('Akun tidak ditemukan.');

	/** @type {Record<string, any>} */
	const changes = {};

	if (patch.username !== undefined) {
		const username = normaliseUsername(patch.username);
		validateUsername(username);
		if (username !== existing.username) {
			const duplicate = await db.findAccountByUsername(username);
			if (duplicate && duplicate.id !== id) throw new Error('Username sudah dipakai.');
			changes.username = username;
		}
	}

	if (patch.password !== undefined) {
		validatePassword(patch.password);
		changes.passwordHash = await hashPassword(patch.password);
	}

	let nextRole = existing.role;
	if (patch.role !== undefined) {
		if (!ROLES.has(patch.role)) throw new Error('Role tidak valid.');
		nextRole = patch.role;
		changes.role = nextRole;
	}

	let nextActive = existing.active;
	if (patch.active !== undefined) {
		if (typeof patch.active !== 'boolean') throw new Error('Status aktif tidak valid.');
		nextActive = patch.active;
		changes.active = nextActive;
	}

	const demotingOrDisablingSelf =
		id === actorId &&
		((nextRole !== 'superadmin' && existing.role === 'superadmin') || nextActive === false);
	if (demotingOrDisablingSelf) {
		throw new Error('Anda tidak dapat menurunkan atau menonaktifkan akun sendiri.');
	}

	const removingActiveSuperadmin =
		existing.role === 'superadmin' &&
		existing.active &&
		(nextRole !== 'superadmin' || nextActive === false);
	if (removingActiveSuperadmin) {
		const count = await db.countActiveSuperadmins();
		if (count <= 1) {
			throw new Error('Harus tersisa minimal satu superadmin aktif.');
		}
	}

	const updated = await db.updateAccount(id, changes);
	return updated ? toPublicAccount(updated) : null;
}

/**
 * @param {string} id
 * @param {string} actorId
 */
export async function deleteAccount(id, actorId) {
	if (id === actorId) throw new Error('Anda tidak dapat menghapus akun sendiri.');

	const existing = await db.findAccountById(id);
	if (!existing) throw new Error('Akun tidak ditemukan.');

	if (existing.role === 'superadmin' && existing.active) {
		const count = await db.countActiveSuperadmins();
		if (count <= 1) throw new Error('Harus tersedia minimal satu superadmin aktif.');
	}

	const removed = await db.deleteAccount(id);
	if (!removed) throw new Error('Akun tidak ditemukan.');
}
