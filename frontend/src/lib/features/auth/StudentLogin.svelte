<script>
	import LoginPanel from './LoginPanel.svelte';

	/** @type {{ onSubmit: (student: { name: string, nisn: string, room: string }) => void }} */
	let { onSubmit } = $props();

	let name = $state('');
	let nisn = $state('');
	let room = $state('');
	let error = $state('');

	/** @param {Event & { currentTarget: HTMLInputElement }} event */
	function handleRoomInput(event) {
		const digits = event.currentTarget.value.replace(/\D+/g, '').slice(0, 10);
		room = digits;
		if (event.currentTarget.value !== digits) {
			event.currentTarget.value = digits;
		}
	}

	/** @param {SubmitEvent} event */
	function submit(event) {
		event.preventDefault();
		const cleanName = name.trim();
		const cleanNisn = nisn.trim();
		const cleanRoom = room.replace(/\D+/g, '').trim();

		if (!cleanName || !cleanNisn || !cleanRoom) {
			error = 'Nama lengkap, nomor peserta, dan ruang ujian wajib diisi.';
			return;
		}
		if (!/^\d+$/.test(cleanRoom)) {
			error = 'Ruang ujian hanya boleh berisi angka.';
			return;
		}

		error = '';
		onSubmit({ name: cleanName, nisn: cleanNisn, room: cleanRoom });
	}
</script>

<div class="w-full my-0 sm:my-auto">
	<LoginPanel
		id="stepStudentLogin"
		title="Masuk Ujian Siswa"
		subtitle="Isi identitas diri Anda sebelum memilih mata pelajaran"
		icon="fa-id-card"
	>
		<form onsubmit={submit} class="space-y-4">
			<div>
				<label for="inputStudentName" class="block text-xs font-semibold text-slate-600 uppercase mb-1"
					>Nama Lengkap</label
				>
				<input
					type="text"
					id="inputStudentName"
					bind:value={name}
					required
					autocomplete="name"
					placeholder="Contoh: Ahmad Subagja"
					class="w-full px-4 py-2.5 rounded-lg border border-slate-300 focus:ring-2 focus:ring-indigo-500 outline-none transition text-base sm:text-sm"
				/>
			</div>

			<div>
				<label for="inputStudentNisn" class="block text-xs font-semibold text-slate-600 uppercase mb-1"
					>Nomor Peserta / NISN</label
				>
				<input
					type="text"
					id="inputStudentNisn"
					bind:value={nisn}
					required
					inputmode="text"
					autocomplete="off"
					placeholder="Contoh: XII-TKJ-01 atau 12345678"
					class="w-full px-4 py-2.5 rounded-lg border border-slate-300 focus:ring-2 focus:ring-indigo-500 outline-none transition text-base sm:text-sm"
				/>
			</div>

			<div>
				<label for="inputStudentRoom" class="block text-xs font-semibold text-slate-600 uppercase mb-1"
					>Ruang Ujian</label
				>
				<input
					type="text"
					id="inputStudentRoom"
					value={room}
					oninput={handleRoomInput}
					required
					inputmode="numeric"
					pattern="[0-9]*"
					maxlength="10"
					autocomplete="off"
					placeholder="Contoh: 1 (angka saja)"
					class="w-full px-4 py-2.5 rounded-lg border border-slate-300 focus:ring-2 focus:ring-indigo-500 outline-none transition text-base sm:text-sm"
				/>
			</div>

			<div class="min-h-5" aria-live="polite">
				{#if error}
					<p class="text-xs text-rose-600 font-medium">{error}</p>
				{/if}
			</div>

			<button
				type="submit"
				class="w-full bg-indigo-600 hover:bg-indigo-700 text-white font-semibold py-3 min-h-11 rounded-lg shadow-md transition flex items-center justify-center gap-2 text-sm"
			>
				<span>Lanjutkan ke Daftar Mapel</span>
				<i class="fas fa-arrow-right"></i>
			</button>
		</form>
	</LoginPanel>
</div>
