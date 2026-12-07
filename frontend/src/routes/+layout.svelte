<script>
	import '../app.css';
	import DocsHandbookModal from '#lib/shared/ui/DocsHandbookModal.svelte';

	/** @type {{children: import('svelte').Snippet}} */
	let { children } = $props();
</script>

<svelte:head>
	<link rel="icon" type="image/png" href="/favicon.png" />
	<link rel="apple-touch-icon" href="/favicon.png" />
</svelte:head>

{@render children()}
<DocsHandbookModal />
