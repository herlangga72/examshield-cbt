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
			'Initial global Google Form URL. Can later be changed from the superadmin dashboard.',
		schema: (value) => value ?? ''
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
		description: 'Initial password for the seeded teacher account.',
		schema: (value) => value || 'Guru123'
	},
	SUPERADMIN_USERNAME: {
		description: 'Initial superadmin username (used only when the database is first seeded).',
		schema: (value) => value || 'superadmin'
	},
	SUPERADMIN_PASSWORD: {
		description: 'Initial superadmin password (used only when the database is first seeded).',
		schema: (value) => value || 'SuperAdmin123'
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
	},
	DATA_DRIVER: {
		description: 'Database driver: firestore or file. Auto-detected when empty.',
		schema: (value) => value ?? ''
	},
	FIREBASE_PROJECT_ID: {
		description: 'Firebase project id.',
		schema: (value) => value ?? ''
	},
	FIREBASE_SERVICE_ACCOUNT: {
		description: 'Firebase service account JSON (single line).',
		schema: (value) => value ?? ''
	},
	FIREBASE_SERVICE_ACCOUNT_BASE64: {
		description: 'Base64-encoded Firebase service account JSON.',
		schema: (value) => value ?? ''
	},
	FIREBASE_SERVICE_ACCOUNT_PATH: {
		description: 'Path to a Firebase service account JSON file.',
		schema: (value) => value ?? ''
	}
});
