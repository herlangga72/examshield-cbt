<script>
	import AuthLayout from '#lib/components/AuthLayout.svelte';
	import LoginPanel from '#lib/components/LoginPanel.svelte';

	/** @type {{ user: { id:string, username:string, role:string } | null }} */
	let { user } = $props();

	let username = $state('');
	let password = $state('');
	let error = $state('');
	let loading = $state(false);
	let logoutLoading = $state(false);

	/**
	 * @param {string} url
	 * @param {RequestInit} [options]
	 */
	async function api(url, options = {}) {
		const response = await fetch(url, options);
		const payload = await response.json().catch(() => ({}));
		if (!response.ok) {
			throw new Error(payload.message || 'Terjadi kesalahan pada server.');
		}
		return payload;
	}

	/** @param {SubmitEvent} event */
	async function login(event) {
		event.preventDefault();
		loading = true;
		error = '';
		try {
			await api('/api/login', {
				method: 'POST',
				headers: { 'Content-Type': 'application/json' },
				body: JSON.stringify({ username, password })
			});
			window.location.reload();
		} catch (err) {
			error = err instanceof Error ? err.message : 'Login gagal.';
		} finally {
			loading = false;
		}
	}

	async function logoutCurrent() {
		logoutLoading = true;
		try {
			await api('/api/logout', {
				method: 'POST',
				headers: { 'Content-Type': 'application/json' },
				body: '{}'
			});
			window.location.href = '/';
		} finally {
			logoutLoading = false;
		}
	}
</script>

<AuthLayout activeRole="admin" subtitle="Ruang kerja superadmin">
	<LoginPanel
		title="Login Superadmin"
		subtitle="Panel ini hanya dapat diakses oleh akun dengan role superadmin."
		icon="fa-user-shield"
	>
		{#if user && user.role !== 'superadmin'}
			<div class="bg-amber-50 border border-amber-200 text-amber-900 rounded-lg p-3 text-xs mb-4">
				Anda sedang masuk sebagai <strong>{user.username}</strong> ({user.role}). Silakan logout lalu
				masuk dengan akun superadmin.
			</div>
			<button
				onclick={logoutCurrent}
				disabled={logoutLoading}
				class="w-full mb-4 bg-slate-200 hover:bg-slate-300 text-slate-700 font-semibold py-2 rounded-lg text-xs disabled:opacity-60"
			>
				{logoutLoading ? 'Keluar...' : 'Logout Akun Saat Ini'}
			</button>
		{/if}

		<form onsubmit={login} class="space-y-4">
			<div>
				<label for="adminUser" class="block text-xs font-semibold text-slate-600 uppercase mb-1"
					>Username</label
				>
				<input
					id="adminUser"
					type="text"
					bind:value={username}
					required
					autocomplete="username"
					class="w-full px-4 py-2.5 rounded-lg border border-slate-300 focus:ring-2 focus:ring-indigo-500 outline-none text-base sm:text-sm"
				/>
			</div>
			<div>
				<label for="adminPass" class="block text-xs font-semibold text-slate-600 uppercase mb-1"
					>Password</label
				>
				<input
					id="adminPass"
					type="password"
					bind:value={password}
					required
					autocomplete="current-password"
					class="w-full px-4 py-2.5 rounded-lg border border-slate-300 focus:ring-2 focus:ring-indigo-500 outline-none text-base sm:text-sm"
				/>
			</div>
			<div class="min-h-5" aria-live="polite">
				{#if error}
					<p class="text-xs text-rose-600 font-medium">{error}</p>
				{/if}
			</div>
			<button
				type="submit"
				disabled={loading}
				class="w-full min-h-11 bg-indigo-600 hover:bg-indigo-700 text-white font-semibold py-3 rounded-lg text-sm shadow disabled:opacity-60 flex items-center justify-center gap-2"
			>
				{#if loading}<i class="fas fa-circle-notch fa-spin"></i>{/if}
				{loading ? 'Memeriksa...' : 'Masuk Dashboard'}
			</button>
		</form>
	</LoginPanel>
</AuthLayout>
