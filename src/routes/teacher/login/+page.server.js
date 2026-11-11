/** @type {import('./$types').PageServerLoad} */
export async function load({ url }) {
	const next = url.searchParams.get('next') || '/teacher';
	return { next: next.startsWith('/teacher') ? next : '/teacher' };
}
