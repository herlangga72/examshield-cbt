<script>
	import { invalidateAll } from '$app/navigation';
	import { api } from '#lib/features/monitoring/teacher-api.js';

	let { data } = $props();

	// svelte-ignore state_referenced_locally
	let webhook = $state(data.settings.webhookUrl ?? '');
	let saving = $state(false);
	let error = $state('');
	let notice = $state('');

	/** @param {SubmitEvent} event */
	async function save(event) {
		event.preventDefault();
		saving = true;
		error = '';
		notice = '';

		try {
			await api('/api/settings', {
				method: 'POST',
				headers: { 'Content-Type': 'application/json' },
				body: JSON.stringify({ webhookUrl: webhook.trim() })
			});
			notice = 'Pengaturan berhasil disimpan.';
			await invalidateAll();
		} catch (err) {
			error = err instanceof Error ? err.message : 'Gagal menyimpan pengaturan.';
		} finally {
			saving = false;
		}
	}
</script>

<svelte:head>
	<title>Pengaturan - ExamShield Teacher</title>
</svelte:head>

<div class="space-y-5 max-w-3xl">
	<div>
		<h1 class="text-xl sm:text-2xl font-bold text-slate-800">Pengaturan</h1>
		<p class="text-sm text-slate-500">
			Konfigurasi integrasi dan lihat kebijakan pengawasan yang berlaku.
		</p>
	</div>

	{#if error}
		<div class="rounded-lg bg-rose-50 border border-rose-200 text-rose-700 text-sm font-medium p-3">
			{error}
		</div>
	{/if}
	{#if notice}
		<div class="rounded-lg bg-emerald-50 border border-emerald-200 text-emerald-700 text-sm font-medium p-3">
			{notice}
		</div>
	{/if}

	<form onsubmit={save} class="bg-white rounded-xl border border-slate-200 p-4 sm:p-5 shadow-sm space-y-3">
		<h2 class="font-bold text-slate-800 text-sm flex items-center gap-2">
			<i class="fas fa-webhook text-indigo-600"></i> Webhook Google Sheets
		</h2>
		<p class="text-xs text-slate-500">
			Setiap pelanggaran dikirim ke URL Apps Script ini. Kosongkan untuk menonaktifkan.
		</p>

		<div>
			<label for="webhookUrl" class="block text-xs font-semibold text-slate-600 mb-1">
				URL Webhook
			</label>
			<input
				type="url"
				id="webhookUrl"
				bind:value={webhook}
				placeholder="https://script.google.com/macros/s/.../exec"
				class="w-full px-3 py-2.5 rounded-lg border border-slate-300 text-base sm:text-sm outline-none focus:ring-2 focus:ring-indigo-500"
			/>
		</div>

		<button
			type="submit"
			disabled={saving}
			class="min-h-11 px-4 py-2 rounded-lg bg-indigo-600 hover:bg-indigo-700 text-white text-sm font-semibold disabled:opacity-60"
		>
			<i class="fas fa-save me-1"></i> {saving ? 'Menyimpan...' : 'Simpan Pengaturan'}
		</button>
	</form>

	<section class="bg-white rounded-xl border border-slate-200 p-4 sm:p-5 shadow-sm">
		<h2 class="font-bold text-slate-800 text-sm flex items-center gap-2 mb-1">
			<i class="fas fa-shield-halved text-emerald-600"></i> Kebijakan Pengawasan
		</h2>
		<p class="text-xs text-slate-500 mb-3">
			Nilai ini dipakai bersama oleh aplikasi siswa dan server. Ubah melalui
			<code class="font-mono text-[11px] bg-slate-100 px-1 rounded">src/lib/features/exams/exam-policy.js</code>.
		</p>

		<dl class="grid grid-cols-1 sm:grid-cols-2 gap-2 text-sm">
			<div class="bg-slate-50 rounded-lg p-3">
				<dt class="text-xs text-slate-500">Strike sebelum terkunci</dt>
				<dd class="font-bold text-slate-800">{data.policy.strikesBeforeLockdown}x</dd>
			</div>
			<div class="bg-slate-50 rounded-lg p-3">
				<dt class="text-xs text-slate-500">Keluar singkat diabaikan</dt>
				<dd class="font-bold text-slate-800">{data.policy.awayIgnoreMs / 1000} detik</dd>
			</div>
			<div class="bg-slate-50 rounded-lg p-3">
				<dt class="text-xs text-slate-500">Keluar lama langsung terkunci</dt>
				<dd class="font-bold text-slate-800">{data.policy.awayLockMs / 1000} detik</dd>
			</div>
			<div class="bg-slate-50 rounded-lg p-3">
				<dt class="text-xs text-slate-500">Duplikat pelanggaran diabaikan</dt>
				<dd class="font-bold text-slate-800">{data.policy.violationDedupeMs / 1000} detik</dd>
			</div>
		</dl>
	</section>

	<section class="bg-white rounded-xl border border-slate-200 p-4 sm:p-5 shadow-sm">
		<h2 class="font-bold text-slate-800 text-sm flex items-center gap-2 mb-2">
			<i class="fas fa-key text-amber-600"></i> Keamanan
		</h2>
		<ul class="text-xs text-slate-600 space-y-1.5 list-disc ps-5">
			<li>Sesi ujian dikunci di server: satu siswa hanya bisa aktif di satu perangkat.</li>
			<li>Batas waktu ujian dihitung dari jam server, bukan jam perangkat siswa.</li>
			<li>PIN keluar diatur lewat variabel lingkungan <code class="font-mono">EXIT_PIN</code>.</li>
			<li>Percobaan login dibatasi untuk mencegah tebak PIN atau password.</li>
		</ul>
	</section>
</div>
