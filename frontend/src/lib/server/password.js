/**
 * Prefer Bun's built-in Argon2id implementation so a compiled Bun binary has
 * no native Node addon to carry. Node keeps the argon2 package for local dev
 * and tests.
 */
function bunPassword() {
	const runtime = /** @type {any} */ (globalThis).Bun;
	return runtime?.password ?? null;
}

/** @type {import('argon2').HashOptions & { raw: false }} */
const NODE_OPTIONS = {
	type: 2, // argon2.argon2id
	memoryCost: 19456,
	timeCost: 2,
	parallelism: 1,
	raw: false
};

const BUN_OPTIONS = {
	algorithm: /** @type {const} */ ('argon2id'),
	memoryCost: 19456,
	timeCost: 2
};

/**
 * @param {string} password
 * @returns {Promise<string>}
 */
export async function hashPassword(password) {
	const bun = bunPassword();
	if (bun) return bun.hash(password, BUN_OPTIONS);

	const { default: argon2 } = await import('argon2');
	return argon2.hash(password, NODE_OPTIONS);
}

/**
 * @param {string} hash
 * @param {string} password
 * @returns {Promise<boolean>}
 */
export async function verifyPassword(hash, password) {
	try {
		const bun = bunPassword();
		if (bun) return await bun.verify(password, hash);

		const { default: argon2 } = await import('argon2');
		return await argon2.verify(hash, password);
	} catch {
		return false;
	}
}
