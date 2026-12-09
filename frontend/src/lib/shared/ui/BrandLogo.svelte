<script>
	import logo from '#lib/assets/logo-smk.webp';

	/**
	 * @type {{ size?: 'sm' | 'md' | 'lg' | 'xl', label?: string }}
	 */
	let { size = 'md', label = 'Logo SMK Harapan Kartasura' } = $props();

	const sizes = {
		sm: 'h-9 w-9 p-0.5',
		md: 'h-11 w-11 p-0.5',
		lg: 'h-16 w-16 p-1',
		xl: 'h-20 w-20 p-1'
	};
</script>

<span
	class="inline-flex shrink-0 items-center justify-center overflow-hidden rounded-full bg-white shadow-sm ring-1 ring-slate-900/10 {sizes[
		size
	]}"
>
	<img
		src={logo}
		alt={label}
		class="h-full w-full object-contain"
		loading="eager"
		decoding="async"
	/>
</span>
