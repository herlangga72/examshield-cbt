<script>
	/**
	 * @type {{
	 *   exams: Array<{ id:string, subject:string, date:string, startTime:string, endTime:string, duration:number }>,
	 *   onSelect: (exam: any) => void,
	 *   onLogout: () => void
	 * }}
	 */
	let { exams, onSelect, onLogout } = $props();
</script>

<section id="stepSelectExam" class="flex flex-col w-full max-w-4xl mx-auto my-0 sm:my-auto space-y-4">
	<div
		class="bg-indigo-50 border border-indigo-200 rounded-xl p-4 flex flex-col md:flex-row justify-between items-center gap-3"
	>
		<div>
			<h2 class="text-lg font-bold text-indigo-900">Pilih Mata Pelajaran</h2>
			<p class="text-xs text-indigo-700">
				Silakan pilih ujian yang sesuai dengan jadwal Anda hari ini.
			</p>
		</div>
		<button
			onclick={onLogout}
			class="inline-flex items-center gap-1.5 min-h-11 px-3 py-2 rounded-lg text-xs font-semibold text-indigo-700 hover:bg-indigo-100 transition"
		>
			<i class="fas fa-arrow-right-arrow-left"></i>
			Ganti Identitas Siswa
		</button>
	</div>

	<div id="examCardList" class="grid grid-cols-1 md:grid-cols-2 gap-4">
		{#if exams.length === 0}
			<div class="col-span-2 text-center py-8 text-slate-500 text-sm">
				Belum ada mata pelajaran ujian yang ditambahkan oleh guru.
			</div>
		{:else}
			{#each exams as exam (exam.id)}
				<div
					class="bg-white border border-slate-200 rounded-xl p-5 shadow-sm hover:shadow-md transition flex flex-col justify-between space-y-4"
				>
					<div>
						<div class="flex justify-between items-start mb-2">
							<span
								class="bg-indigo-100 text-indigo-700 text-xs font-bold px-2.5 py-1 rounded-md uppercase"
								>{exam.subject}</span
							>
							<span class="text-xs text-slate-400 font-mono"
								><i class="fas fa-stopwatch me-1"></i>{exam.duration} Menit</span
							>
						</div>
						<h3 class="font-bold text-slate-800 text-base mb-1">{exam.subject}</h3>
						<div class="text-xs text-slate-500 space-y-1">
							<div>
								<i class="fas fa-calendar-day w-4 text-indigo-500"></i> Tanggal:
								<strong>{exam.date}</strong>
							</div>
							<div>
								<i class="fas fa-clock w-4 text-indigo-500"></i> Jam:
								<strong>{exam.startTime} - {exam.endTime} WIB</strong>
							</div>
						</div>
					</div>

					<button
						onclick={() => onSelect(exam)}
						class="w-full bg-indigo-600 hover:bg-indigo-700 text-white font-semibold py-3 min-h-11 rounded-lg text-xs transition flex items-center justify-center gap-1.5"
					>
						<i class="fas fa-right-to-bracket"></i> Masuk Ujian
					</button>
				</div>
			{/each}
		{/if}
	</div>
</section>
