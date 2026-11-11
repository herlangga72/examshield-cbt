<script>
	import Modal from './Modal.svelte';

	/**
	 * @type {{
	 *   open: boolean,
	 *   onclose: () => void,
	 *   onsubmit: (credentials: { username: string, password: string }) => Promise<void>
	 * }}
	 */
	let { open, onclose, onsubmit } = $props();

	let username = $state('');
	let password = $state('');
	let error = $state('');
	let loading = $state(false);

	$effect(() => {
		if (open) {
			username = '';
			password = '';
			error = '';
			loading = false;
		}
	});

	/** @param {SubmitEvent} event */
	async function submit(event) {
		event.preventDefault();
		loading = true;
		error = '';
		try {
			await onsubmit({ username: username.trim(), password });
		} catch (err) {
			error = err instanceof Error ? err.message : 'Username atau Password Guru Salah!';
		} finally {
			loading = false;
		}
	}
</script>

<Modal {open} {onclose} label="Autentikasi Guru">
	<div class="p-6">
		<div class="flex justify-between items-center mb-4">
			<h3 class="font-bold text-slate-800 text-lg flex items-center gap-2">
				<i class="fas fa-lock text-indigo-600"></i> Autentikasi Guru
			</h3>
			<button
				onclick={onclose}
				aria-label="Tutup"
				class="w-11 h-11 min-h-11 min-w-11 -mr-2 flex items-center justify-center rounded-lg text-slate-400 hover:text-slate-600 hover:bg-slate-100 text-lg"
			>
				<i class="fas fa-xmark"></i>
			</button>
		</div>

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
				<p class="text-xs text-rose-600 font-medium">{error}</p>
			{/if}
			<button
				type="submit"
				disabled={loading}
				class="w-full bg-indigo-600 hover:bg-indigo-700 text-white font-semibold py-3 min-h-11 rounded-lg text-sm shadow transition disabled:opacity-60"
			>
				{loading ? 'Memeriksa...' : 'Masuk Panel Guru'}
			</button>
		</form>
	</div>
</Modal>
