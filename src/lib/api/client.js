export class ApiError extends Error {
	/**
	 * @param {string} message
	 * @param {{ status?: number, code?: string }} [options]
	 */
	constructor(message, options = {}) {
		super(message);
		this.name = 'ApiError';
		this.status = options.status ?? 0;
		this.code = options.code ?? '';
	}
}

/**
 * @param {string} url
 * @param {RequestInit} [options]
 */
export async function api(url, options = {}) {
	const response = await fetch(url, options);
	const payload = await response.json().catch(() => ({}));
	if (!response.ok) {
		throw new ApiError(payload.message || 'Terjadi kesalahan pada server.', {
			status: response.status,
			code: payload.code
		});
	}
	return payload;
}
