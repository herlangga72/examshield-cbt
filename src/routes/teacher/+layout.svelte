<script>
	import { goto, invalidateAll } from '$app/navigation';
	import BrandLogo from '#lib/components/BrandLogo.svelte';

	let { data, children } = $props();

	const nav = [
		{ href: '/teacher', label: 'Ringkasan', icon: 'fa-gauge-high' },
		{ href: '/teacher/exams', label: 'Jadwal Ujian', icon: 'fa-calendar-days' },
		{ href: '/teacher/monitoring', label: 'Pengawasan', icon: 'fa-desktop' },
		{ href: '/teacher/violations', label: 'Pelanggaran', icon: 'fa-triangle-exclamation' },
		{ href: '/teacher/settings', label: 'Pengaturan', icon: 'fa-gear' }
	];

	/** @param {string} href */
	function isActive(href) {
		const path = data.pathname || '';
		return href === '/teacher' ? path === '/teacher' : path.startsWith(href);
	}

	async function logout() {
		try {
			await fetch('/api/logout', {
				method: 'POST',
				headers: { 'Content-Type': 'application/json' },
				body: '{}'
			});
		} finally {
			await invalidateAll();
			await goto('/');
		}
	}
</script>

{#if data.loginScreen}
	{@render children()}
{:else}
	<div class="min-h-[100dvh] bg-slate-100 text-slate-800 flex flex-col">
		<header class="bg-indigo-900 text-white shadow-md">
			<div
				class="max-w-7xl mx-auto w-full px-4 sm:px-6 py-3 flex flex-wrap items-center justify-between gap-2"
			>
				<a href="/teacher" class="flex items-center gap-2 min-w-0">
					<BrandLogo size="md" />
					<div class="min-w-0">
						<p class="font-bold text-base sm:text-lg leading-tight truncate">ExamShield Teacher</p>
						<p class="text-[11px] sm:text-xs text-indigo-200 truncate">Ruang kerja pengawas</p>
					</div>
				</a>

				<div class="flex items-center gap-2 sm:gap-3 text-xs">
					<span class="hidden sm:inline text-indigo-200">
						<i class="fas fa-user me-1"></i>{data.user?.username} ({data.user?.role})
					</span>
					<a
						href="/"
						class="min-h-11 px-3 py-2 rounded-lg border border-indigo-600 bg-indigo-800 hover:bg-indigo-700 flex items-center gap-1.5"
					>
						<i class="fas fa-arrow-left"></i> Portal Siswa
					</a>
					<button
						onclick={logout}
						class="min-h-11 px-3 py-2 rounded-lg border border-indigo-600 bg-indigo-800 hover:bg-indigo-700 flex items-center gap-1.5"
					>
						<i class="fas fa-right-from-bracket"></i> Keluar
					</button>
				</div>
			</div>
		</header>

		<div class="max-w-7xl mx-auto w-full flex-1 flex flex-col md:flex-row">
			<nav class="md:w-60 shrink-0 bg-white border-b md:border-b-0 md:border-r border-slate-200">
				<div class="flex md:flex-col gap-1 p-2 overflow-x-auto md:overflow-visible">
					{#each nav as item (item.href)}
						<a
							href={item.href}
							aria-current={isActive(item.href) ? 'page' : undefined}
							class="shrink-0 min-h-11 px-3 py-2 rounded-lg text-sm font-semibold flex items-center gap-2 transition {isActive(
								item.href
							)
								? 'bg-indigo-50 text-indigo-700'
								: 'text-slate-600 hover:bg-slate-50'}"
						>
							<i class="fas {item.icon} w-4 text-center"></i>
							<span class="whitespace-nowrap">{item.label}</span>
						</a>
					{/each}
				</div>
			</nav>

			<main class="flex-1 min-w-0 p-4 sm:p-6">
				{@render children()}
			</main>
		</div>
	</div>
{/if}
