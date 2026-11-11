<script>
	/** @type {{ onSubmit: (student: { name: string, nisn: string }) => void }} */
	let { onSubmit } = $props();

	let name = $state('');
	let nisn = $state('');
	let error = $state('');

	/** @param {SubmitEvent} event */
	function submit(event) {
		event.preventDefault();
		const cleanName = name.trim();
		const cleanNisn = nisn.trim();

		if (!cleanName || !cleanNisn) {
			error = 'Nama lengkap dan NISN wajib diisi.';
			return;
		}

		error = '';
		onSubmit({ name: cleanName, nisn: cleanNisn });
	}
</script>

<section
	id="stepStudentLogin"
	class="max-w-md mx-auto w-full bg-white rounded-xl shadow-lg p-5 sm:p-6 my-0 sm:my-auto border border-slate-200"
>
	<div class="text-center mb-6">
		<div
			class="w-16 h-16 bg-indigo-100 text-indigo-700 rounded-full flex items-center justify-center mx-auto mb-3 text-2xl shadow-inner"
		>
			<i class="fas fa-id-card"></i>
		</div>
		<h2 class="text-xl font-bold text-slate-800">Masuk Ujian Siswa</h2>
		<p class="text-xs text-slate-500 mt-1">
			Isi identitas diri Anda sebelum memilih mata pelajaran
		</p>
	</div>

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
				class="w-full px-4 py-2.5 rounded-lg border border-slate-300 focus:ring-2 focus:ring-indigo-500 outline-none transition text-sm"
			/>
		</div>

		<div>
			<label for="inputStudentNisn" class="block text-xs font-semibold text-slate-600 uppercase mb-1"
				>NISN / Nomor Ujian</label
			>
			<input
				type="text"
				id="inputStudentNisn"
				bind:value={nisn}
				required
				inputmode="numeric"
				autocomplete="off"
				placeholder="Contoh: 12345678"
				class="w-full px-4 py-2.5 rounded-lg border border-slate-300 focus:ring-2 focus:ring-indigo-500 outline-none transition text-sm"
			/>
		</div>

		{#if error}
			<p class="text-xs text-rose-600 font-medium">{error}</p>
		{/if}

		<button
			type="submit"
			class="w-full bg-indigo-600 hover:bg-indigo-700 text-white font-semibold py-3 min-h-11 rounded-lg shadow-md transition flex items-center justify-center gap-2 text-sm"
		>
			<span>Lanjutkan ke Daftar Mapel</span>
			<i class="fas fa-arrow-right"></i>
		</button>
	</form>
</section>
