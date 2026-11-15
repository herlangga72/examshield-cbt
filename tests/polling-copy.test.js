import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

const MONITORING_PAGE = new URL(
	'../src/routes/teacher/monitoring/+page.svelte',
	import.meta.url
);

const source = readFileSync(MONITORING_PAGE, 'utf8');

test('teacher monitoring page derives its polling copy from POLLING_POLICY', () => {
	assert.match(source, /POLLING_POLICY\.teacherActiveMs\s*\/\s*1000/);
	assert.match(source, /\{POLLING_POLICY\.teacherActiveMs\s*\/\s*1000\}\s*detik/);
});

test('teacher monitoring page does not hardcode a stale polling interval', () => {
	assert.doesNotMatch(source, /otomatis,\s*\d+\s*detik/);
});
