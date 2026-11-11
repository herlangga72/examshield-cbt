import * as argon2 from 'argon2';

/**
 * Argon2id parameters. These are the OWASP-recommended baseline
 * (19 MiB memory, 2 iterations, 1 lane).
 */
const OPTIONS = /** @type {import('argon2').HashOptions & { raw: false }} */ ({
	type: argon2.argon2id,
	memoryCost: 19456,
	timeCost: 2,
	parallelism: 1,
	raw: false
});

/**
 * @param {string} password
 * @returns {Promise<string>}
 */
export function hashPassword(password) {
	return argon2.hash(password, OPTIONS);
}

/**
 * @param {string} hash
 * @param {string} password
 * @returns {Promise<boolean>}
 */
export async function verifyPassword(hash, password) {
	try {
		return await argon2.verify(hash, password);
	} catch {
		return false;
	}
}
