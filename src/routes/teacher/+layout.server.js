import { redirect } from '@sveltejs/kit';

/** @type {import('./$types').LayoutServerLoad} */
export async function load({ locals, url }) {
	if (url.pathname === '/teacher/login') {
		if (locals.teacher) redirect(303, '/teacher');
		return { user: null, loginScreen: true, pathname: url.pathname };
	}

	if (!locals.teacher) {
		const next = `${url.pathname}${url.search}`;
		redirect(303, `/teacher/login?next=${encodeURIComponent(next)}`);
	}

	return {
		user: locals.user,
		loginScreen: false,
		pathname: url.pathname
	};
}
