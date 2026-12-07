<script>
	/**
	 * @type {{
	 *   id?: string,
	 *   title: string,
	 *   subtitle?: string,
	 *   icon?: string,
	 *   extraClass?: string,
	 *   children: import('svelte').Snippet,
	 *   footer?: import('svelte').Snippet
	 * }}
	 */
	let {
		id = '',
		title,
		subtitle = '',
		icon = 'fa-right-to-bracket',
		extraClass = '',
		children,
		footer
	} = $props();
</script>

<section
	{id}
	class="w-full max-w-md mx-auto bg-white rounded-2xl shadow-lg border border-slate-200 p-5 sm:p-6 {extraClass}"
>
	<div class="text-center mb-6">
		<div
			class="w-16 h-16 bg-indigo-100 text-indigo-700 rounded-full flex items-center justify-center mx-auto mb-3 text-2xl shadow-inner"
		>
			<i class="fas {icon}"></i>
		</div>
		<h2 class="text-xl font-bold text-slate-800">{title}</h2>
		{#if subtitle}
			<p class="text-xs text-slate-500 mt-1">{subtitle}</p>
		{/if}
	</div>

	{@render children()}

	{#if footer}
		<div class="mt-4">
			{@render footer()}
		</div>
	{/if}
</section>
