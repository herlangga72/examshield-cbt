<script>
	import BrandLogo from '../../shared/ui/BrandLogo.svelte';

	/**
	 * Shared shell for every login screen. Keeping the brand, role switch, and
	 * page frame here means student, teacher, and admin logins cannot drift.
	 *
	 * @type {{
	 *   activeRole: 'student' | 'teacher' | 'admin',
	 *   subtitle?: string,
	 *   children: import('svelte').Snippet
	 * }}
	 */
	let { activeRole, subtitle = 'Portal ujian online', children } = $props();

	const roles = [
		{ id: 'student', href: '/', label: 'Siswa', icon: 'fa-user-graduate' },
		{ id: 'teacher', href: '/teacher/login', label: 'Guru', icon: 'fa-user-tie' },
		{ id: 'admin', href: '/admin', label: 'Admin', icon: 'fa-user-shield' }
	];
</script>

<div class="min-h-[100dvh] bg-slate-100 text-slate-800 flex items-center justify-center p-4 py-6">
	<div class="w-full max-w-md">
		<div class="text-center mb-4">
			<a href="/" class="inline-flex items-center gap-2.5 text-left">
				<BrandLogo size="lg" />
				<span>
					<span class="block text-indigo-900 font-bold text-lg leading-tight">ExamShield CBT</span>
					<span class="block text-[11px] text-slate-500">SMK Harapan Kartasura</span>
				</span>
			</a>
			<p class="text-sm text-slate-500 mt-1">{subtitle}</p>
		</div>

		<nav aria-label="Pilih jenis akses" class="mb-3">
			<div class="grid grid-cols-3 gap-1 rounded-xl border border-slate-200 bg-white p-1 shadow-sm">
				{#each roles as role (role.id)}
					<a
						href={role.href}
						aria-current={activeRole === role.id ? 'page' : undefined}
						class="min-h-11 rounded-lg px-1.5 py-2 text-xs font-semibold flex items-center justify-center gap-1.5 transition {activeRole ===
						role.id
							? 'bg-indigo-600 text-white shadow-sm'
							: 'text-slate-600 hover:bg-indigo-50 hover:text-indigo-700'}"
					>
						<i class="fas {role.icon}"></i>
						<span>{role.label}</span>
					</a>
				{/each}
			</div>
		</nav>

		{@render children()}

		<p class="mt-4 text-center text-[11px] text-slate-500">ExamShield CBT · SMK Harapan</p>
	</div>
</div>
