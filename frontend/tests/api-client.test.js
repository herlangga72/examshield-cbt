import assert from 'node:assert/strict';
import test from 'node:test';
import { ApiError, api } from '../src/lib/shared/api/client.js';

test('api mengembalikan payload sukses', async () => {
	const original = globalThis.fetch;
	globalThis.fetch = async () => new Response(JSON.stringify({ ok: true }), { status: 200 });
	try {
		assert.deepEqual(await api('/api/contoh'), { ok: true });
	} finally {
		globalThis.fetch = original;
	}
});

test('api melempar ApiError dengan status dan code', async () => {
	const original = globalThis.fetch;
	globalThis.fetch = async () =>
		new Response(JSON.stringify({ message: 'PIN salah', code: 'pin-invalid' }), { status: 403 });
	try {
		await assert.rejects(
			() => api('/api/contoh'),
			(error) =>
				error instanceof ApiError &&
				error.status === 403 &&
				error.code === 'pin-invalid' &&
				error.message === 'PIN salah'
		);
	} finally {
		globalThis.fetch = original;
	}
});

test('api mengembalikan null untuk 204 tanpa isi', async () => {
	const original = globalThis.fetch;
	globalThis.fetch = async () => new Response(null, { status: 204 });
	try {
		// Heartbeat yang tidak berubah memakai 204; tidak ada JSON untuk dibaca.
		assert.equal(await api('/api/contoh'), null);
	} finally {
		globalThis.fetch = original;
	}
});
