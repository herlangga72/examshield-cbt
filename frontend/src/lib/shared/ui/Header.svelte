<script>
	import BrandLogo from '../../shared/ui/BrandLogo.svelte';

	/**
	 * @type {{
	 *   student: { name: string, nisn: string, room?: string }
	 * }}
	 */
	let { student } = $props();
</script>

<header
	class="bg-indigo-900 text-white shadow-md py-2.5 px-3 sm:py-3 sm:px-6 flex justify-between items-center gap-2 z-20"
>
	<div class="flex items-center gap-2 sm:gap-3 min-w-0">
		<BrandLogo size="md" />
		<div class="min-w-0">
			<h1 class="font-bold text-base sm:text-lg leading-tight truncate">ExamShield CBT</h1>
			<p class="text-[11px] sm:text-xs text-indigo-200 truncate">
				Portal Ujian Online Multi-Platform
			</p>
		</div>
	</div>

	<div class="flex items-center gap-2 sm:gap-4 shrink-0">
		{#if student.name}
			<div
				class="hidden md:flex items-center space-x-2 bg-indigo-800 px-3 py-1.5 rounded-lg text-sm border border-indigo-700"
			>
				<i class="fas fa-user-graduate text-indigo-300"></i>
				<span class="font-semibold">{student.name}</span>
				<span class="text-indigo-400">|</span>
				<span class="text-indigo-200">{student.nisn}</span>
				{#if student.room}
					<span class="text-indigo-400">|</span>
					<span class="text-indigo-100 font-semibold">Ruang {student.room}</span>
				{/if}
			</div>
		{/if}

	</div>
</header>
