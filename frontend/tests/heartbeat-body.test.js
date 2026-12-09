import assert from 'node:assert/strict';
import test from 'node:test';
import { FULL_RESYNC_BEATS, heartbeatBody } from '../src/lib/features/exams/heartbeat.js';

const state = {
	clientId: 'client-12345678',
	status: 'active',
	violations: 1,
	unlockCount: 2,
	extensionCount: 0,
	locked: false,
	remainingSeconds: 3599
};

test('heartbeat biasa mengirim seluruh state yang dirender', () => {
	assert.deepEqual(heartbeatBody(state), {
		clientId: 'client-12345678',
		status: 'active',
		violations: 1,
		unlockCount: 2,
		extensionCount: 0,
		locked: false,
		remainingSeconds: 3599
	});
});

test('full resync hanya mengirim identitas perangkat', () => {
	// Tanpa field state, server tidak punya bukti apa pun untuk menjawab 204,
	// sehingga body status lengkap selalu dikirim.
	assert.deepEqual(heartbeatBody(state, true), { clientId: 'client-12345678' });
});

test('full resync tiap sepuluh beat membatasi state basi', () => {
	assert.equal(FULL_RESYNC_BEATS, 10);
	let sinceSync = 0;
	const fullSyncs = [];
	for (let beat = 1; beat <= 25; beat += 1) {
		sinceSync += 1;
		const fullSync = sinceSync >= FULL_RESYNC_BEATS;
		if (fullSync) sinceSync = 0;
		if (fullSync) fullSyncs.push(beat);
	}
	assert.deepEqual(fullSyncs, [10, 20]);
});
