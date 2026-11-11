<script>
	import { goto } from '$app/navigation';
	import { api } from '#lib/teacher-api.js';

	let { data } = $props();

	let username = $state('');
	let password = $state('');
	let error = $state('');
	let loading = $state(false);

	/** @param {SubmitEvent} event */
	async function submit(event) {
		event.preventDefault();
		loading = true;
		error = '';

		try {
			await api('/api/login', {
				method: 'POST',
				headers: { 'Content-Type': 'application/json' },
				body: JSON.stringify({ username, password })
			});
			await goto(data.next || '/teacher');
		} catch (err) {
			error = err instanceof Error ? err.message : 'Gagal masuk. Coba lagi.';
		} finally {
			loading = false;
		}
	}
</script>

<svelte:head>
	<title>Masuk Guru - ExamShield</title>
</svelte:head>

<div class="min-h-[100dvh] bg-slate-100 flex items-center justify-center p-4">
	<div class="w-full max-w-md">
		<div class="text-center mb-5">
			<a href="/" class="inline-flex items-center gap-2 text-indigo-900 font-bold text-xl">
				<i class="fas fa-shield-halved text-emerald-500"></i>
				ExamShield
			</a>
			<p class="text-sm text-slate-500 mt-1">Ruang kerja guru dan pengawas</p>
		</div>

		<div class="bg-white rounded-2xl shadow-lg border border-slate-200 p-5 sm:p-6">
			<h1 class="font-bold text-lg text-slate-800 mb-1">Masuk Mode Guru</h1>
			<p class="text-xs text-slate-500 mb-5">
				Gunakan akun guru atau superadmin untuk mengelola ujian dan memantau siswa.
			</p>

			<form onsubmit={submit} class="space-y-4">
				<div>
					<label for="teacherUser" class="block text-xs font-semibold text-slate-600 uppercase mb-1"
						>Username</label
					>
					<input
						type="text"
						id="teacherUser"
						bind:value={username}
						required
						autocomplete="username"
						placeholder="Masukkan Username Guru"
						class="w-full px-3 py-2.5 rounded-lg border border-slate-300 focus:ring-2 focus:ring-indigo-500 outline-none text-base sm:text-sm"
					/>
				</div>

				<div>
					<label for="teacherPass" class="block text-xs font-semibold text-slate-600 uppercase mb-1"
						>Password</label
					>
					<input
						type="password"
						id="teacherPass"
						bind:value={password}
						required
						autocomplete="current-password"
						placeholder="Masukkan Password"
						class="w-full px-3 py-2.5 rounded-lg border border-slate-300 focus:ring-2 focus:ring-indigo-500 outline-none text-base sm:text-sm"
					/>
				</div>

				{#if error}
					<p class="text-xs text-rose-600 font-medium" role="alert">{error}</p>
				{/if}

				<button
					type="submit"
					disabled={loading}
					class="w-full bg-indigo-600 hover:bg-indigo-700 text-white font-semibold py-3 min-h-11 rounded-lg text-sm shadow transition disabled:opacity-60"
				>
					{loading ? 'Memeriksa...' : 'Masuk Panel Guru'}
				</button>
			</form>

			<a
				href="/"
				class="mt-4 min-h-11 flex items-center justify-center gap-1.5 text-xs font-semibold text-slate-500 hover:text-indigo-700"
			>
				<i class="fas fa-arrow-left"></i> Kembali ke portal siswa
			</a>
		</div>
	</div>
</div>
