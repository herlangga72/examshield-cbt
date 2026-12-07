const FORMULA_PREFIX = /^[=+\-@\t\r]/;

/**
 * Escape a CSV cell and neutralise formula prefixes so student-controlled
 * text cannot execute in Excel or Google Sheets.
 * @param {unknown} value
 */
export function csvCell(value) {
	let text = String(value ?? '');
	if (FORMULA_PREFIX.test(text)) text = `'${text}`;
	return `"${text.replaceAll('"', '""')}"`;
}

/**
 * @param {string[]} header
 * @param {Array<Array<unknown>>} rows
 */
export function buildCsv(header, rows) {
	const lines = [header.map(csvCell).join(',')];
	for (const row of rows) lines.push(row.map(csvCell).join(','));
	return lines.join('\n');
}

/**
 * @param {string} filename
 * @param {string[]} header
 * @param {Array<Array<unknown>>} rows
 */
export function downloadCsv(filename, header, rows) {
	const blob = new Blob([`\uFEFF${buildCsv(header, rows)}`], {
		type: 'text/csv;charset=utf-8'
	});
	const url = URL.createObjectURL(blob);
	const link = document.createElement('a');
	link.href = url;
	link.download = filename;
	link.click();
	URL.revokeObjectURL(url);
}
