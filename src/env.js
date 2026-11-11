import { defineEnvVars } from '@sveltejs/kit/env';

/**
 * SvelteKit 3 reads env variables from .env and exposes them through
 * `$app/env/private` (server-only). Nothing here is bundled into client code.
 *
 * See https://svelte.dev/docs/kit/environment-variables
 */
export const variables = defineEnvVars({
	GOOGLE_FORM_URL: {
		description:
			'Google Form URL for the default exam. Never sent to the browser until a student enters the exam PIN.'
	},
	DEFAULT_EXAM_PIN: {
		description: 'PIN for the pre-seeded default exam.',
		schema: (value) => value || '1234'
	},
	TEACHER_USERNAME: {
		description: 'Teacher panel username.',
		schema: (value) => value || 'guru'
	},
	TEACHER_PASSWORD: {
		description: 'Teacher panel password.',
		schema: (value) => value || 'Guru123'
	},
	EXIT_PIN: {
		description: 'Supervisor PIN used to end an exam or release a lockdown.',
		schema: (value) => value || 'Guru123'
	},
	SESSION_SECRET: {
		description: 'HMAC secret used to sign the teacher session cookie.',
		schema: (value) => value || 'examshield-dev-secret-change-me'
	},
	GOOGLE_SHEETS_WEBHOOK_URL: {
		description: 'Optional Google Apps Script webhook for violation logs.',
		schema: (value) => value ?? ''
	},
	DATA_DIR: {
		description: 'Optional directory for the JSON data store. Defaults to ./data',
		schema: (value) => value ?? ''
	}
});
