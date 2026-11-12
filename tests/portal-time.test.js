import assert from 'node:assert/strict';
import test from 'node:test';
import { dateTimeInPortal, startOfPortalDayISO, todayISO } from '../src/lib/portal-time.js';

test('todayISO uses the Jakarta calendar day', () => {
	// 18:00 UTC on 1 January is 01:00 WIB on 2 January.
	assert.equal(todayISO(Date.UTC(2026, 0, 1, 18, 0)), '2026-01-02');
	assert.equal(todayISO(Date.UTC(2026, 0, 1, 16, 59)), '2026-01-01');
});

test('dateTimeInPortal converts a Jakarta date and time to epoch milliseconds', () => {
	assert.equal(
		new Date(dateTimeInPortal('2026-01-02', '07:00')).toISOString(),
		'2026-01-02T00:00:00.000Z'
	);
	assert.equal(
		new Date(dateTimeInPortal('2026-01-02', '16:30')).toISOString(),
		'2026-01-02T09:30:00.000Z'
	);
	assert.equal(
		new Date(dateTimeInPortal('2026-01-02', '06:30')).toISOString(),
		'2026-01-01T23:30:00.000Z'
	);
	assert.equal(
		new Date(dateTimeInPortal('2026-01-02', '00:00')).toISOString(),
		'2026-01-01T17:00:00.000Z'
	);
});

test('dateTimeInPortal rejects malformed input', () => {
	assert.ok(Number.isNaN(dateTimeInPortal('2026-01-02', 'jam')));
	assert.ok(Number.isNaN(dateTimeInPortal('bukan-tanggal', '07:00')));
});

test('startOfPortalDayISO returns midnight WIB as UTC', () => {
	assert.equal(
		startOfPortalDayISO(Date.UTC(2026, 0, 1, 18, 0)),
		'2026-01-01T17:00:00.000Z'
	);
});
