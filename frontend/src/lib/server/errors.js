export class AppError extends Error {
	/**
	 * @param {string} message
	 * @param {{ status?: number, code?: string }} [options]
	 */
	constructor(message, options = {}) {
		super(message);
		this.name = 'AppError';
		this.status = options.status ?? 400;
		this.code = options.code ?? 'bad-request';
	}
}

export class AttemptError extends AppError {
	/**
	 * @param {string} message
	 * @param {number} [status]
	 * @param {string} [code]
	 */
	constructor(message, status = 400, code = 'attempt-error') {
		super(message, { status, code });
		this.name = 'AttemptError';
	}
}
