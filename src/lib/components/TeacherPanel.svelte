<script>
	import Modal from './Modal.svelte';

	/**
	 * @type {{
	 *   open: boolean,
	 *   exams: any[],
	 *   logs: any[],
	 *   webhookUrl: string,
	 *   role: string | null,
	 *   loading: boolean,
	 *   onClose: () => void,
	 *   onSaveExam: (exam: any) => Promise<void>,
	 *   onDeleteExam: (id: string) => Promise<void>,
	 *   onShufflePin: (id: string) => Promise<any>,
	 *   onShuffleAllPins: () => Promise<number>,
	 *   onSaveWebhook: (url: string) => Promise<void>,
	 *   onExportLogs: () => void,
	 *   onLogout: () => Promise<void>
	 * }}
	 */
	let {
		open,
		exams = [],
		logs = [],
		webhookUrl = '',
		role = null,
		loading = false,
		onClose,
		onSaveExam,
		onDeleteExam,
		onShufflePin,
		onShuffleAllPins,
		onSaveWebhook,
		onExportLogs,
		onLogout
	} = $props();

	let tab = $state('exams');

	let subject = $state('');
	let date = $state(new Date().toISOString().slice(0, 10));
	let startTime = $state('07:00');
	let endTime = $state('16:00');
	let duration = $state(60);
	let pin = $state('');
	let url = $state('');
	let saving = $state(false);
	let saveError = $state('');
	let saveNotice = $state('');
	/** @type {string | null} */
	let shufflingId = $state(null);
	let shufflingAll = $state(false);

	let webhook = $state('');
	let webhookSaving = $state(false);
	let webhookError = $state('');
	let webhookNotice = $state('');
	let logoutLoading = $state(false);

	let recentLogs = $derived([...logs].reverse());

	$effect(() => {
		if (open) {
			webhook = webhookUrl;
			webhookNotice = '';
			webhookError = '';
			saveError = '';
		}
	});

	/**
	 * @param {string} value
	 */
	function hostOf(value) {
		if (!value) return 'Google Form (.env)';
		try {
			return new URL(value).hostname;
		} catch {
			return value;
		}
	}

	/** @param {SubmitEvent} event */
	async function saveExam(event) {
		event.preventDefault();
		saving = true;
		saveError = '';
		saveNotice = '';
		try {
			await onSaveExam({
				subject,
				date,
				startTime,
				endTime,
				duration: Number(duration),
				pin,
				url
			});
			saveNotice = 'Jadwal ujian berhasil disimpan!';
			subject = '';
			pin = '';
			url = '';
			duration = 60;
		} catch (err) {
			saveError = err instanceof Error ? err.message : 'Gagal menyimpan jadwal ujian.';
		} finally {
			saving = false;
		}
	}

	/** @param {string} id */
	async function removeExam(id) {
		if (!confirm('Apakah Anda yakin ingin menghapus jadwal ujian ini?')) return;

		saveError = '';
		saveNotice = '';
		try {
			await onDeleteExam(id);
			saveNotice = 'Jadwal ujian dihapus.';
		} catch (err) {
			saveError = err instanceof Error ? err.message : 'Gagal menghapus jadwal ujian.';
		}
	}

	function generatePin() {
		if (typeof crypto !== 'undefined' && crypto.getRandomValues) {
			const bytes = new Uint32Array(1);
			crypto.getRandomValues(bytes);
			return String(bytes[0] % 1000000).padStart(6, '0');
		}
		return String(Math.floor(100000 + Math.random() * 900000));
	}

	function randomizeFormPin() {
		pin = generatePin();
	}

	/** @param {any} exam */
	async function shuffleOne(exam) {
		shufflingId = exam.id;
		saveError = '';
		saveNotice = '';
		try {
			const updated = await onShufflePin(exam.id);
			saveNotice = `PIN ${updated?.subject ?? exam.subject} berhasil diacak.`;
		} catch (err) {
			saveError = err instanceof Error ? err.message : 'Gagal mengacak PIN.';
		} finally {
			shufflingId = null;
		}
	}

	async function shuffleAll() {
		shufflingAll = true;
		saveError = '';
		saveNotice = '';
		try {
			const count = await onShuffleAllPins();
			saveNotice = `${count} PIN ujian berhasil diacak.`;
		} catch (err) {
			saveError = err instanceof Error ? err.message : 'Gagal mengacak PIN.';
		} finally {
			shufflingAll = false;
		}
	}

	/** @param {SubmitEvent} event */
	async function saveWebhook(event) {
		event.preventDefault();
		webhookSaving = true;
		webhookError = '';
		webhookNotice = '';
		try {
			await onSaveWebhook(webhook.trim());
			webhookNotice = 'URL Webhook Google Sheets berhasil disimpan!';
		} catch (err) {
			webhookError = err instanceof Error ? err.message : 'Gagal menyimpan webhook.';
		} finally {
			webhookSaving = false;
		}
	}

	async function logout() {
		logoutLoading = true;
		try {
			await onLogout();
		} finally {
			logoutLoading = false;
		}
	}

	/** @param {string} name */
	function tabClass(name) {
		return tab === name
			? 'pb-2 px-1 font-bold text-indigo-600 border-b-2 border-indigo-600 text-sm'
			: 'pb-2 px-1 text-slate-500 hover:text-indigo-600 font-medium text-sm';
	}
</script>

<Modal {open} onclose={onClose} panelClass="max-w-4xl max-h-[90vh] flex flex-col" label="Panel Guru">
	<div class="bg-indigo-900 text-white p-4 rounded-t-xl flex justify-between items-center">
		<div class="flex items-center space-x-2">
			<i class="fas fa-sliders text-emerald-400"></i>
			<h3 class="font-bold text-lg">Panel Manajemen Guru &amp; Ujian</h3>
		</div>
		<button onclick={onClose} aria-label="Tutup panel" class="text-indigo-200 hover:text-white">
			<i class="fas fa-xmark text-xl"></i>
		</button>
	</div>

	<div class="p-6 overflow-y-auto space-y-6 flex-grow">
		<div class="flex border-b border-slate-200 space-x-4">
			<button id="btnTabExams" onclick={() => (tab = 'exams')} class={tabClass('exams')}>
				<i class="fas fa-book me-1"></i> Daftar &amp; Schedule Mapel
			</button>
			<button id="btnTabWebhook" onclick={() => (tab = 'webhook')} class={tabClass('webhook')}>
				<i class="fas fa-file-excel me-1"></i> Integrasi Google Sheets
			</button>
			<button id="btnTabLogs" onclick={() => (tab = 'logs')} class={tabClass('logs')}>
				<i class="fas fa-clipboard-list me-1"></i> Rekap Pelanggaran
			</button>
		</div>

		{#if loading}
			<div class="text-center py-10 text-slate-500 text-sm">
				<i class="fas fa-spinner fa-spin me-2"></i> Memuat data panel...
			</div>
		{:else if tab === 'exams'}
			<div class="space-y-6">
				<form onsubmit={saveExam} class="bg-slate-50 p-4 rounded-xl border border-slate-200 space-y-4">
					<h4 class="font-bold text-slate-800 text-sm flex items-center gap-2">
						<i class="fas fa-plus-circle text-indigo-600"></i> Tambah / Edit Jadwal Ujian
					</h4>

					<div class="grid grid-cols-1 md:grid-cols-3 gap-3">
						<div>
							<label for="formSubject" class="block text-xs font-semibold text-slate-600 mb-1"
								>Mata Pelajaran</label
							>
							<input
								type="text"
								id="formSubject"
								bind:value={subject}
								required
								placeholder="Matematika / Informatika"
								class="w-full px-3 py-1.5 rounded border border-slate-300 text-xs"
							/>
						</div>

						<div>
							<label for="formDate" class="block text-xs font-semibold text-slate-600 mb-1"
								>Tanggal Pelaksanaan</label
							>
							<input
								type="date"
								id="formDate"
								bind:value={date}
								required
								class="w-full px-3 py-1.5 rounded border border-slate-300 text-xs"
							/>
						</div>

						<div>
							<label for="formPin" class="block text-xs font-semibold text-slate-600 mb-1"
								>PIN Ujian (4-6 Digit)</label
							>
							<div class="flex gap-1.5">
								<input
									type="text"
									id="formPin"
									bind:value={pin}
									required
									maxlength="6"
									inputmode="numeric"
									placeholder="1234"
									class="w-full px-3 py-1.5 rounded border border-slate-300 text-xs font-mono"
								/>
								<button
									type="button"
									onclick={randomizeFormPin}
									title="Acak PIN"
									class="shrink-0 bg-indigo-100 hover:bg-indigo-200 text-indigo-700 font-semibold px-2.5 rounded text-xs"
								>
									<i class="fas fa-shuffle"></i>
								</button>
							</div>
						</div>
					</div>

					<div class="grid grid-cols-1 md:grid-cols-3 gap-3">
						<div>
							<label for="formStartTime" class="block text-xs font-semibold text-slate-600 mb-1"
								>Jam Mulai</label
							>
							<input
								type="time"
								id="formStartTime"
								bind:value={startTime}
								required
								class="w-full px-3 py-1.5 rounded border border-slate-300 text-xs"
							/>
						</div>

						<div>
							<label for="formEndTime" class="block text-xs font-semibold text-slate-600 mb-1"
								>Jam Selesai</label
							>
							<input
								type="time"
								id="formEndTime"
								bind:value={endTime}
								required
								class="w-full px-3 py-1.5 rounded border border-slate-300 text-xs"
							/>
						</div>

						<div>
							<label for="formDuration" class="block text-xs font-semibold text-slate-600 mb-1"
								>Durasi Timer (Menit)</label
							>
							<input
								type="number"
								id="formDuration"
								bind:value={duration}
								required
								min="5"
								class="w-full px-3 py-1.5 rounded border border-slate-300 text-xs"
							/>
						</div>
					</div>

					<div>
						<label for="formUrl" class="block text-xs font-semibold text-slate-600 mb-1">
							Link Google Form Soal
							<span class="font-normal text-slate-400"
								>(kosongkan untuk memakai URL Google Form global)</span
							>
						</label>
						<input
							type="url"
							id="formUrl"
							bind:value={url}
							placeholder="https://docs.google.com/forms/d/e/.../viewform"
							class="w-full px-3 py-1.5 rounded border border-slate-300 text-xs"
						/>
					</div>

					{#if saveError}
						<p class="text-xs text-rose-600 font-medium">{saveError}</p>
					{/if}
					{#if saveNotice}
						<p class="text-xs text-emerald-600 font-medium">{saveNotice}</p>
					{/if}

					<div class="flex justify-end">
						<button
							type="submit"
							disabled={saving}
							class="bg-emerald-600 hover:bg-emerald-700 text-white font-semibold px-4 py-2 rounded text-xs transition flex items-center gap-1.5 disabled:opacity-60"
						>
							<i class="fas fa-save"></i> {saving ? 'Menyimpan...' : 'Simpan Jadwal Ujian'}
						</button>
					</div>
				</form>

				<div>
					<div class="flex justify-between items-center mb-3">
						<h4 class="font-bold text-slate-800 text-sm">Daftar Mata Pelajaran Aktif</h4>
						{#if exams.length > 0}
							<button
								onclick={shuffleAll}
								disabled={shufflingAll}
								class="bg-indigo-100 hover:bg-indigo-200 text-indigo-700 px-3 py-1.5 rounded text-xs font-semibold flex items-center gap-1.5 disabled:opacity-60"
							>
								<i class="fas fa-shuffle"></i>
								{shufflingAll ? 'Mengacak...' : 'Acak Semua PIN'}
							</button>
						{/if}
					</div>
					<div class="overflow-x-auto border border-slate-200 rounded-lg">
						<table class="w-full text-xs text-left text-slate-600">
							<thead
								class="bg-slate-100 uppercase text-[10px] text-slate-500 font-semibold border-b"
							>
								<tr>
									<th class="p-2.5">Mapel</th>
									<th class="p-2.5">Tanggal</th>
									<th class="p-2.5">Waktu</th>
									<th class="p-2.5">Durasi</th>
									<th class="p-2.5">PIN</th>
									<th class="p-2.5">Form</th>
									<th class="p-2.5 text-center">Aksi</th>
								</tr>
							</thead>
							<tbody class="divide-y divide-slate-200">
								{#if exams.length === 0}
									<tr>
										<td colspan="7" class="p-4 text-center text-slate-500">
											Belum ada jadwal ujian.
										</td>
									</tr>
								{:else}
									{#each exams as exam (exam.id)}
										<tr class="hover:bg-slate-50">
											<td class="p-2.5 font-bold text-slate-800">{exam.subject}</td>
											<td class="p-2.5">{exam.date}</td>
											<td class="p-2.5 font-mono">{exam.startTime} - {exam.endTime}</td>
											<td class="p-2.5">{exam.duration} mnt</td>
											<td class="p-2.5 font-mono font-bold text-indigo-600">{exam.pin}</td>
											<td class="p-2.5 text-slate-500">
												{exam.usesGlobalUrl ? 'global' : hostOf(exam.url)}
											</td>
											<td class="p-2.5 text-center">
												<div class="flex items-center justify-center gap-2">
													<button
														onclick={() => shuffleOne(exam)}
														disabled={shufflingId === exam.id || shufflingAll}
														class="text-indigo-600 hover:text-indigo-800 font-semibold text-xs disabled:opacity-50"
													>
														<i class="fas fa-shuffle"></i>
														{shufflingId === exam.id ? 'Mengacak...' : 'Acak PIN'}
													</button>
													<button
														onclick={() => removeExam(exam.id)}
														class="text-red-600 hover:text-red-800 font-semibold text-xs"
													>
														<i class="fas fa-trash"></i> Hapus
													</button>
												</div>
											</td>
										</tr>
									{/each}
								{/if}
							</tbody>
						</table>
					</div>
				</div>
			</div>
		{:else if tab === 'webhook'}
			<div class="space-y-4">
				<div
					class="bg-emerald-50 border border-emerald-200 p-4 rounded-xl space-y-2 text-xs text-emerald-900"
				>
					<h4 class="font-bold flex items-center gap-2 text-sm">
						<i class="fas fa-link text-emerald-600"></i> Pengaturan Webhook Google Sheets
					</h4>
					<p>
						Masukkan URL Web App dari Google Apps Script untuk merekam setiap pelanggaran siswa
						langsung ke spreadsheet Anda secara otomatis. Pengiriman dilakukan dari server, jadi tidak
						terkena masalah CORS.
					</p>
				</div>

				<form onsubmit={saveWebhook}>
					<label for="inputWebhookUrl" class="block text-xs font-semibold text-slate-600 mb-1"
						>Google Apps Script Web App URL</label
					>
					<div class="flex gap-2">
						<input
							type="url"
							id="inputWebhookUrl"
							bind:value={webhook}
							placeholder="https://script.google.com/macros/s/.../exec"
							class="flex-grow px-3 py-2 border border-slate-300 rounded text-xs outline-none focus:ring-2 focus:ring-indigo-500"
						/>
						<button
							type="submit"
							disabled={webhookSaving}
							class="bg-indigo-600 hover:bg-indigo-700 text-white px-4 py-2 rounded text-xs font-semibold disabled:opacity-60"
						>
							{webhookSaving ? 'Menyimpan...' : 'Simpan'}
						</button>
					</div>
					{#if webhookError}
						<p class="text-xs text-rose-600 font-medium mt-2">{webhookError}</p>
					{/if}
					{#if webhookNotice}
						<p class="text-xs text-emerald-600 font-medium mt-2">{webhookNotice}</p>
					{/if}
				</form>
			</div>
		{:else if tab === 'logs'}
			<div class="space-y-3">
				<div class="flex justify-between items-center">
					<h4 class="font-bold text-slate-800 text-sm">Catatan Pelanggaran</h4>
					<button
						onclick={onExportLogs}
						class="bg-emerald-600 hover:bg-emerald-700 text-white px-3 py-1.5 rounded text-xs font-semibold flex items-center gap-1.5"
					>
						<i class="fas fa-file-csv"></i> Download Rekap CSV
					</button>
				</div>

				<div class="overflow-x-auto border border-slate-200 rounded-lg max-h-60">
					<table class="w-full text-xs text-left text-slate-600">
						<thead
							class="bg-slate-100 uppercase text-[10px] text-slate-500 font-semibold border-b sticky top-0"
						>
							<tr>
								<th class="p-2">Waktu</th>
								<th class="p-2">Nama</th>
								<th class="p-2">NISN</th>
								<th class="p-2">Mapel</th>
								<th class="p-2">Pelanggaran</th>
							</tr>
						</thead>
						<tbody class="divide-y divide-slate-200">
							{#if recentLogs.length === 0}
								<tr>
									<td colspan="5" class="p-4 text-center text-slate-500">
										Belum ada catatan pelanggaran.
									</td>
								</tr>
							{:else}
								{#each recentLogs as log, index (index)}
									<tr class="hover:bg-slate-50">
										<td class="p-2 font-mono text-[11px]">{log.timestamp}</td>
										<td class="p-2 font-medium">{log.studentName}</td>
										<td class="p-2 font-mono">{log.nisn}</td>
										<td class="p-2">{log.subject}</td>
										<td class="p-2 text-red-600 font-semibold">{log.violationType}</td>
									</tr>
								{/each}
							{/if}
						</tbody>
					</table>
				</div>
			</div>
		{/if}
	</div>

	<div class="border-t border-slate-200 px-6 py-3 flex justify-between items-center">
		<div class="flex items-center gap-4">
			<span class="text-xs text-slate-400">Server-side data &middot; SSR enabled</span>
			{#if role === 'superadmin'}
				<a href="/admin" class="text-xs text-indigo-600 hover:text-indigo-800 font-semibold">
					<i class="fas fa-user-shield me-1"></i> Superadmin Dashboard
				</a>
			{/if}
		</div>
		<div class="flex items-center gap-4">
			{#if role}
				<span class="text-xs text-slate-400">
					<i class="fas fa-user me-1"></i>{role}
				</span>
			{/if}
			<button
				onclick={logout}
				disabled={logoutLoading}
				class="text-xs text-slate-500 hover:text-red-600 font-semibold disabled:opacity-60"
			>
				<i class="fas fa-right-from-bracket me-1"></i>
				{logoutLoading ? 'Keluar...' : 'Keluar Mode Guru'}
			</button>
		</div>
	</div>
</Modal>
