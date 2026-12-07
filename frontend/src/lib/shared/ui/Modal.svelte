<script>
	/**
	 * Shared modal shell with backdrop and Escape-to-close.
	 * @type {{
	 *   open: boolean,
	 *   children: import('svelte').Snippet,
	 *   onclose?: (() => void) | null,
	 *   panelClass?: string,
	 *   label?: string
	 * }}
	 */
	let {
		open,
		children,
		onclose = null,
		panelClass = 'max-w-sm',
		label = 'Dialog'
	} = $props();

	/** @param {MouseEvent} event */
	function backdrop(event) {
		if (event.target === event.currentTarget && onclose) onclose();
	}

	/** @param {KeyboardEvent} event */
	function keydown(event) {
		if (event.key === 'Escape' && onclose) onclose();
	}
</script>

{#if open}
	<div
		class="fixed inset-0 bg-slate-900/60 backdrop-blur-sm flex items-center justify-center z-50 p-4 overflow-y-auto"
		role="presentation"
		tabindex="-1"
		onclick={backdrop}
		onkeydown={keydown}
	>
		<div
			class="bg-white rounded-xl shadow-2xl w-full {panelClass} my-auto border border-slate-200"
			role="dialog"
			aria-modal="true"
			aria-label={label}
		>
			{@render children()}
		</div>
	</div>
{/if}
