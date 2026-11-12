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
