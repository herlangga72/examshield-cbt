/**
 * Shared client helper for the teacher workspace.
 * @param {string} url
 * @param {RequestInit} [options]
 */
export async function api(url, options = {}) {
	const response = await fetch(url, options);
	const payload = await response.json().catch(() => ({}));
	if (!response.ok) {
		const error = new Error(payload.message || 'Terjadi kesalahan pada server.');
		// @ts-ignore status for callers
		error.status = response.status;
		// @ts-ignore code for callers
		error.code = payload.code;
		throw error;
	}
	return payload;
}

/** @param {unknown} value */
function quote(value) {
	return `"${String(value ?? '').replaceAll('"', '""')}"`;
}

/**
 * @param {string} filename
 * @param {string[]} header
 * @param {Array<Array<unknown>>} rows
 */
export function downloadCsv(filename, header, rows) {
	const lines = [header.map(quote).join(',')];
	for (const row of rows) {
		lines.push(row.map(quote).join(','));
	}

	const blob = new Blob([`\uFEFF${lines.join('\n')}`], { type: 'text/csv;charset=utf-8' });
	const url = URL.createObjectURL(blob);
	const link = document.createElement('a');
	link.href = url;
	link.download = filename;
	link.click();
	URL.revokeObjectURL(url);
}
