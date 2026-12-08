<script>
	import Modal from '#lib/shared/ui/Modal.svelte';
	import BrandLogo from '#lib/shared/ui/BrandLogo.svelte';
	import AdminLogin from './AdminLogin.svelte';
	import { api } from '#lib/shared/api/client.js';
	import { DEFAULT_EXAM_ROOMS, normalizeExamRoom } from '#lib/features/exams/exam-rooms.js';

	let { data } = $props();

	/** @type {any[]} */
	// svelte-ignore state_referenced_locally
	let accounts = $state(data.accounts ?? []);
	// svelte-ignore state_referenced_locally
	let googleFormUrl = $state(data.settings?.googleFormUrl ?? '');

	let urlSaving = $state(false);
	let urlError = $state('');
	let urlNotice = $state('');

	let newUsername = $state('');
	let newPassword = $state('');
	let newRole = $state('teacher');
	let newAssignedRoom = $state('');
	let creating = $state(false);
	let createError = $state('');
	let createNotice = $state('');

	/** @type {any | null} */
	let resetTarget = $state(null);
	let resetPassword = $state('');
	let resetting = $state(false);
	let resetError = $state('');

	let pageError = $state('');
	let pageNotice = $state('');
	let logoutLoading = $state(false);

	let totalAccounts = $derived(accounts.length);
	let activeAccounts = $derived(accounts.filter((account) => account.active).length);
	let superadminCount = $derived(
		accounts.filter((account) => account.role === 'superadmin' && account.active).length
	);

	function clearMessages() {
		pageError = '';
		pageNotice = '';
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

	/** @param {SubmitEvent} event */
	async function saveGoogleFormUrl(event) {
		event.preventDefault();
		urlSaving = true;
		urlError = '';
		urlNotice = '';
		try {
			const payload = await api('/api/admin/settings', {
				method: 'POST',
				headers: { 'Content-Type': 'application/json' },
				body: JSON.stringify({ googleFormUrl })
			});
			googleFormUrl = payload.settings.googleFormUrl;
			urlNotice = 'URL Google Form global berhasil disimpan.';
		} catch (error) {
			urlError = error instanceof Error ? error.message : 'Gagal menyimpan URL.';
		} finally {
			urlSaving = false;
		}
	}

	/** @param {SubmitEvent} event */
	async function createNewAccount(event) {
		event.preventDefault();
		creating = true;
		createError = '';
		createNotice = '';
		clearMessages();
		try {
			const payload = await api('/api/admin/accounts', {
				method: 'POST',
				headers: { 'Content-Type': 'application/json' },
				body: JSON.stringify({
					username: newUsername,
					password: newPassword,
					role: newRole,
					assignedRoom: newRole === 'teacher' ? normalizeExamRoom(newAssignedRoom) : ''
				})
			});
			accounts = [...accounts, payload.account];
			createNotice = `Akun ${payload.account.username} berhasil dibuat.`;
			newUsername = '';
			newPassword = '';
			newRole = 'teacher';
			newAssignedRoom = '';
		} catch (error) {
			createError = error instanceof Error ? error.message : 'Gagal membuat akun.';
		} finally {
			creating = false;
		}
	}

	/** @param {any} account */
	function openResetPassword(account) {
		resetTarget = account;
		resetPassword = '';
		resetError = '';
	}

	/** @param {SubmitEvent} event */
	async function submitResetPassword(event) {
		event.preventDefault();
		if (!resetTarget) return;
		resetting = true;
		resetError = '';
		try {
			const payload = await api(`/api/admin/accounts/${encodeURIComponent(resetTarget.id)}`, {
				method: 'PATCH',
				headers: { 'Content-Type': 'application/json' },
				body: JSON.stringify({ password: resetPassword })
			});
			accounts = accounts.map((account) =>
				account.id === payload.account.id ? payload.account : account
			);
			pageNotice = `Password untuk ${resetTarget.username} berhasil diubah.`;
			resetTarget = null;
			resetPassword = '';
		} catch (error) {
			resetError = error instanceof Error ? error.message : 'Gagal mengubah password.';
		} finally {
			resetting = false;
		}
	}

	/**
	 * @param {any} account
	 * @param {{ active?: boolean, role?: string, assignedRoom?: string }} patch
	 */
	async function patchAccount(account, patch) {
		clearMessages();
		try {
			const payload = await api(`/api/admin/accounts/${encodeURIComponent(account.id)}`, {
				method: 'PATCH',
				headers: { 'Content-Type': 'application/json' },
				body: JSON.stringify(patch)
			});
			accounts = accounts.map((item) =>
				item.id === payload.account.id ? payload.account : item
			);
		} catch (error) {
			pageError = error instanceof Error ? error.message : 'Gagal memperbarui akun.';
		}
	}

	/** @param {any} account */
	async function toggleActive(account) {
		await patchAccount(account, { active: !account.active });
	}

	/**
	 * @param {any} account
	 * @param {Event} event
	 */
	async function changeRole(account, event) {
		const target = /** @type {HTMLSelectElement} */ (event.currentTarget);
		const role = target.value;
		if (role === account.role) return;
		await patchAccount(account, { role });
	}

	/**
	 * @param {any} account
	 * @param {Event} event
	 */
	async function changeAssignedRoom(account, event) {
		const target = /** @type {HTMLSelectElement} */ (event.currentTarget);
		const assignedRoom = normalizeExamRoom(target.value);
		if (assignedRoom === (account.assignedRoom || '')) return;
		await patchAccount(account, { assignedRoom });
		pageNotice = assignedRoom
			? `Akun ${account.username} ditugaskan ke Ruang ${assignedRoom}.`
			: `Akun ${account.username} kini dapat memantau semua ruang.`;
	}

	/** @param {string} current */
	function roomOptionsFor(current) {
		const normalized = normalizeExamRoom(current);
		if (normalized && !DEFAULT_EXAM_ROOMS.includes(normalized)) {
			return [...DEFAULT_EXAM_ROOMS, normalized].sort((a, b) => Number(a) - Number(b));
		}
		return DEFAULT_EXAM_ROOMS;
	}

	/** @param {any} account */
	async function removeAccount(account) {
		if (!confirm(`Hapus akun ${account.username}? Tindakan ini tidak dapat dibatalkan.`)) return;
		clearMessages();
		try {
			await api(`/api/admin/accounts/${encodeURIComponent(account.id)}`, {
				method: 'DELETE',
				headers: { 'Content-Type': 'application/json' }
			});
			accounts = accounts.filter((item) => item.id !== account.id);
			pageNotice = `Akun ${account.username} dihapus.`;
		} catch (error) {
			pageError = error instanceof Error ? error.message : 'Gagal menghapus akun.';
		}
	}

	/** @param {string} value */
	function shortDate(value) {
		return typeof value === 'string' ? value.slice(0, 10) : '-';
	}
</script>

<svelte:head>
	<title>Superadmin - ExamShield CBT</title>
</svelte:head>

{#if !data.database}
	<AdminLogin user={data.user} />
{:else}
	<div class="min-h-screen bg-slate-100 text-slate-800 font-sans">
		<header class="bg-indigo-950 text-white shadow-md py-3 px-6 flex justify-between items-center">
			<div class="flex items-center space-x-3">
				<BrandLogo size="md" />
				<div>
					<h1 class="font-bold text-lg leading-tight">ExamShield Superadmin</h1>
					<p class="text-xs text-indigo-200">Manajemen akun guru dan konfigurasi portal</p>
				</div>
			</div>
			<div class="flex items-center gap-3">
				{#if data.user}
					<span class="hidden sm:inline text-xs text-indigo-200">
						<i class="fas fa-user me-1"></i>{data.user.username}
					</span>
				{/if}
				<a
					href="/teacher/settings"
					class="text-xs bg-indigo-800 hover:bg-indigo-700 px-3 py-1.5 rounded-lg border border-indigo-700"
				>
					<i class="fas fa-shield-halved me-1"></i> Kebijakan Pengawasan
				</a>
				<a
					href="/"
					class="text-xs bg-indigo-800 hover:bg-indigo-700 px-3 py-1.5 rounded-lg border border-indigo-700"
				>
					<i class="fas fa-arrow-left me-1"></i> Portal
				</a>
			</div>
		</header>

		<main class="max-w-6xl mx-auto w-full p-4 md:p-6 space-y-6">
			{#if pageError}
				<div class="bg-rose-50 border border-rose-200 text-rose-700 rounded-lg p-3 text-sm">
					{pageError}
				</div>
			{/if}
			{#if pageNotice}
				<div
					class="bg-emerald-50 border border-emerald-200 text-emerald-700 rounded-lg p-3 text-sm"
				>
					{pageNotice}
				</div>
			{/if}

			<div class="grid grid-cols-2 md:grid-cols-4 gap-3">
				<div class="bg-white rounded-xl border border-slate-200 p-4">
					<p class="text-xs text-slate-500 uppercase font-semibold">Total Akun</p>
					<p class="text-2xl font-bold text-slate-800">{totalAccounts}</p>
				</div>
				<div class="bg-white rounded-xl border border-slate-200 p-4">
					<p class="text-xs text-slate-500 uppercase font-semibold">Akun Aktif</p>
					<p class="text-2xl font-bold text-emerald-600">{activeAccounts}</p>
				</div>
				<div class="bg-white rounded-xl border border-slate-200 p-4">
					<p class="text-xs text-slate-500 uppercase font-semibold">Superadmin</p>
					<p class="text-2xl font-bold text-indigo-600">{superadminCount}</p>
				</div>
				<div class="bg-white rounded-xl border border-slate-200 p-4">
					<p class="text-xs text-slate-500 uppercase font-semibold">Database</p>
					<p class="text-sm font-bold text-slate-800 mt-1 uppercase">
						{data.database.driver}
					</p>
					{#if data.database.projectId}
						<p class="text-[10px] text-slate-400 truncate">{data.database.projectId}</p>
					{/if}
				</div>
			</div>

			<div class="grid lg:grid-cols-2 gap-6">
				<section class="bg-white rounded-xl border border-slate-200 p-5 space-y-4">
					<div>
						<h2 class="font-bold text-slate-800 flex items-center gap-2">
							<i class="fas fa-link text-indigo-600"></i> Google Form Global
						</h2>
						<p class="text-xs text-slate-500 mt-1">
							URL ini dipakai untuk semua ujian yang tidak memiliki URL khusus. Nilainya
							disimpan di database dan tidak dikirim ke browser sebelum PIN ujian benar.
						</p>
					</div>

					<form onsubmit={saveGoogleFormUrl} class="space-y-3">
						<input
							type="url"
							bind:value={googleFormUrl}
							placeholder="https://docs.google.com/forms/d/e/.../viewform"
							class="w-full px-3 py-2 border border-slate-300 rounded-lg text-sm outline-none focus:ring-2 focus:ring-indigo-500"
						/>
						<p class="text-[11px] text-slate-400">
							Kosongkan untuk memakai fallback <code>GOOGLE_FORM_URL</code> dari .env. Pastikan
							form tidak mewajibkan login Google (matikan <em>Limit to 1 response</em> dan
							pembatasan organisasi) agar bisa dimuat di iframe ujian.
						</p>
						{#if urlError}
							<p class="text-xs text-rose-600 font-medium">{urlError}</p>
						{/if}
						{#if urlNotice}
							<p class="text-xs text-emerald-600 font-medium">{urlNotice}</p>
						{/if}
						<button
							type="submit"
							disabled={urlSaving}
							class="bg-indigo-600 hover:bg-indigo-700 text-white px-4 py-2 rounded-lg text-xs font-semibold disabled:opacity-60"
						>
							{urlSaving ? 'Menyimpan...' : 'Simpan URL Google Form'}
						</button>
					</form>
				</section>

				<section class="bg-white rounded-xl border border-slate-200 p-5 space-y-4">
					<div>
						<h2 class="font-bold text-slate-800 flex items-center gap-2">
							<i class="fas fa-user-plus text-emerald-600"></i> Tambah Akun
						</h2>
						<p class="text-xs text-slate-500 mt-1">
							Password di-hash dengan Argon2id sebelum disimpan.
						</p>
					</div>

					<form onsubmit={createNewAccount} class="space-y-3">
						<div class="grid sm:grid-cols-2 gap-3">
							<div>
								<label for="newUsername" class="block text-xs font-semibold text-slate-600 mb-1"
									>Username</label
								>
								<input
									id="newUsername"
									type="text"
									bind:value={newUsername}
									required
									minlength="3"
									maxlength="32"
									autocomplete="off"
									placeholder="guru_matematika"
									class="w-full px-3 py-2 border border-slate-300 rounded-lg text-sm outline-none focus:ring-2 focus:ring-indigo-500"
								/>
							</div>
							<div>
								<label for="newRole" class="block text-xs font-semibold text-slate-600 mb-1"
									>Role</label
								>
								<select
									id="newRole"
									bind:value={newRole}
									class="w-full px-3 py-2 border border-slate-300 rounded-lg text-sm outline-none focus:ring-2 focus:ring-indigo-500"
								>
									<option value="teacher">Teacher</option>
									<option value="superadmin">Superadmin</option>
								</select>
							</div>
						</div>
						{#if newRole === 'teacher'}
							<div>
								<label for="newAssignedRoom" class="block text-xs font-semibold text-slate-600 mb-1"
									>Ruang Tugas Pengawas</label
								>
								<select
									id="newAssignedRoom"
									bind:value={newAssignedRoom}
									class="w-full px-3 py-2 border border-slate-300 rounded-lg text-sm outline-none focus:ring-2 focus:ring-indigo-500"
								>
									<option value="">Semua Ruang</option>
									{#each DEFAULT_EXAM_ROOMS as room (room)}
										<option value={room}>Ruang {room}</option>
									{/each}
								</select>
								<p class="text-[11px] text-slate-400 mt-1">
									Jika dipilih, akun pengawas ini hanya dapat melihat &amp; mengelola siswa di ruang tersebut.
								</p>
							</div>
						{/if}
						<div>
							<label for="newPassword" class="block text-xs font-semibold text-slate-600 mb-1"
								>Password (minimal 8 karakter)</label
							>
							<input
								id="newPassword"
								type="password"
								bind:value={newPassword}
								required
								minlength="8"
								autocomplete="new-password"
								class="w-full px-3 py-2 border border-slate-300 rounded-lg text-sm outline-none focus:ring-2 focus:ring-indigo-500"
							/>
						</div>
						{#if createError}
							<p class="text-xs text-rose-600 font-medium">{createError}</p>
						{/if}
						{#if createNotice}
							<p class="text-xs text-emerald-600 font-medium">{createNotice}</p>
						{/if}
						<button
							type="submit"
							disabled={creating}
							class="bg-emerald-600 hover:bg-emerald-700 text-white px-4 py-2 rounded-lg text-xs font-semibold disabled:opacity-60"
						>
							{creating ? 'Membuat...' : 'Buat Akun'}
						</button>
					</form>
				</section>
			</div>

			<section class="bg-white rounded-xl border border-slate-200 overflow-hidden">
				<div class="p-4 border-b border-slate-200 flex justify-between items-center">
					<h2 class="font-bold text-slate-800 flex items-center gap-2">
						<i class="fas fa-users text-indigo-600"></i> Daftar Akun Guru
					</h2>
					<span class="text-xs text-slate-400">{accounts.length} akun</span>
				</div>
				<div class="overflow-x-auto">
					<table class="w-full text-xs text-left text-slate-600">
						<thead class="bg-slate-50 uppercase text-[10px] text-slate-500 font-semibold">
							<tr>
								<th class="p-3">Username</th>
								<th class="p-3">Role</th>
								<th class="p-3">Ruang Tugas</th>
								<th class="p-3">Status</th>
								<th class="p-3">Diperbarui</th>
								<th class="p-3 text-center">Aksi</th>
							</tr>
						</thead>
						<tbody class="divide-y divide-slate-200">
							{#each accounts as account (account.id)}
								<tr class="hover:bg-slate-50 align-middle">
									<td class="p-3">
										<span class="font-bold text-slate-800">{account.username}</span>
										{#if data.user && account.id === data.user.id}
											<span
												class="ms-2 text-[10px] bg-indigo-100 text-indigo-700 px-1.5 py-0.5 rounded font-semibold"
												>Anda</span
											>
										{/if}
									</td>
									<td class="p-3">
										<select
											value={account.role}
											onchange={(event) => changeRole(account, event)}
											disabled={data.user && account.id === data.user.id}
											class="px-2 py-1 border border-slate-300 rounded text-xs disabled:bg-slate-100"
										>
											<option value="teacher">Teacher</option>
											<option value="superadmin">Superadmin</option>
										</select>
									</td>
									<td class="p-3">
										{#if account.role === 'superadmin'}
											<span class="px-2 py-1 rounded bg-slate-100 text-slate-500 font-semibold">
												Semua Ruang
											</span>
										{:else}
											<select
												value={account.assignedRoom || ''}
												onchange={(event) => changeAssignedRoom(account, event)}
												aria-label={`Ruang tugas ${account.username}`}
												class="px-2 py-1 border border-slate-300 rounded text-xs"
											>
												<option value="">Semua Ruang</option>
												{#each roomOptionsFor(account.assignedRoom || '') as room (room)}
													<option value={room}>Ruang {room}</option>
												{/each}
											</select>
										{/if}
									</td>
									<td class="p-3">
										<span
											class={account.active
												? 'text-emerald-600 font-semibold'
												: 'text-slate-400 font-semibold'}
										>
											{account.active ? 'Aktif' : 'Nonaktif'}
										</span>
									</td>
									<td class="p-3 font-mono text-[11px]">{shortDate(account.updatedAt)}</td>
									<td class="p-3">
										<div class="flex items-center justify-center gap-2 flex-wrap">
											<button
												onclick={() => openResetPassword(account)}
												class="text-indigo-600 hover:text-indigo-800 font-semibold"
											>
												<i class="fas fa-key"></i> Password
											</button>
											<button
												onclick={() => toggleActive(account)}
												disabled={data.user && account.id === data.user.id}
												class="text-amber-600 hover:text-amber-800 font-semibold disabled:text-slate-300"
											>
												{account.active ? 'Nonaktifkan' : 'Aktifkan'}
											</button>
											<button
												onclick={() => removeAccount(account)}
												disabled={data.user && account.id === data.user.id}
												class="text-rose-600 hover:text-rose-800 font-semibold disabled:text-slate-300"
											>
												<i class="fas fa-trash"></i> Hapus
											</button>
										</div>
									</td>
								</tr>
							{/each}
							{#if accounts.length === 0}
								<tr>
									<td colspan="6" class="p-6 text-center text-slate-500">
										Belum ada akun.
									</td>
								</tr>
							{/if}
						</tbody>
					</table>
				</div>
			</section>

			<div class="flex justify-end">
				<button
					onclick={logoutCurrent}
					disabled={logoutLoading}
					class="bg-slate-200 hover:bg-slate-300 text-slate-700 px-4 py-2 rounded-lg text-xs font-semibold disabled:opacity-60"
				>
					<i class="fas fa-right-from-bracket me-1"></i>
					{logoutLoading ? 'Keluar...' : 'Logout'}
				</button>
			</div>
	</main>
</div>
{/if}

<Modal
	open={resetTarget !== null}
	onclose={() => (resetTarget = null)}
	label="Ubah Password Akun"
>
	<div class="p-6 space-y-4">
		<div>
			<h3 class="font-bold text-slate-800 text-lg">Ubah Password</h3>
			<p class="text-xs text-slate-500 mt-1">
				Akun <strong>{resetTarget?.username ?? ''}</strong> akan menggunakan password baru ini.
				Password di-hash dengan Argon2id.
			</p>
		</div>
		<form onsubmit={submitResetPassword} class="space-y-3">
			<input
				type="password"
				bind:value={resetPassword}
				required
				minlength="8"
				autocomplete="new-password"
				placeholder="Password baru (minimal 8 karakter)"
				class="w-full px-3 py-2 border border-slate-300 rounded-lg text-sm outline-none focus:ring-2 focus:ring-indigo-500"
			/>
			{#if resetError}
				<p class="text-xs text-rose-600 font-medium">{resetError}</p>
			{/if}
			<div class="flex gap-2">
				<button
					type="button"
					onclick={() => (resetTarget = null)}
					disabled={resetting}
					class="w-1/2 bg-slate-200 hover:bg-slate-300 text-slate-700 font-semibold py-2 rounded-lg text-xs disabled:opacity-60"
				>
					Batal
				</button>
				<button
					type="submit"
					disabled={resetting}
					class="w-1/2 bg-indigo-600 hover:bg-indigo-700 text-white font-semibold py-2 rounded-lg text-xs disabled:opacity-60"
				>
					{resetting ? 'Menyimpan...' : 'Simpan Password'}
				</button>
			</div>
		</form>
	</div>
</Modal>
