<script>
	import { goto } from '$app/navigation';
	import { api } from '#lib/features/monitoring/teacher-api.js';
	import AuthLayout from '#lib/features/auth/AuthLayout.svelte';
	import LoginPanel from '#lib/features/auth/LoginPanel.svelte';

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

<AuthLayout activeRole="teacher" subtitle="Ruang kerja guru dan pengawas">
	<LoginPanel
		title="Masuk Mode Guru"
		subtitle="Gunakan akun guru atau superadmin untuk mengelola ujian dan memantau siswa."
		icon="fa-user-tie"
	>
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
						class="w-full px-4 py-2.5 rounded-lg border border-slate-300 focus:ring-2 focus:ring-indigo-500 outline-none text-base sm:text-sm"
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
						class="w-full px-4 py-2.5 rounded-lg border border-slate-300 focus:ring-2 focus:ring-indigo-500 outline-none text-base sm:text-sm"
					/>
				</div>

				<div class="min-h-5" aria-live="polite">
					{#if error}
						<p class="text-xs text-rose-600 font-medium" role="alert">{error}</p>
					{/if}
				</div>

				<button
					type="submit"
					disabled={loading}
					class="w-full min-h-11 bg-indigo-600 hover:bg-indigo-700 text-white font-semibold py-3 rounded-lg text-sm shadow transition disabled:opacity-60 flex items-center justify-center gap-2"
				>
					{#if loading}<i class="fas fa-circle-notch fa-spin"></i>{/if}
					{loading ? 'Memeriksa...' : 'Masuk Panel Guru'}
				</button>
			</form>

	</LoginPanel>
</AuthLayout>
