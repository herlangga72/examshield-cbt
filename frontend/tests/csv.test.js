import assert from 'node:assert/strict';
import test from 'node:test';
import { buildCsv, csvCell } from '../src/lib/shared/utils/csv.js';

test('csvCell neutralises spreadsheet formula prefixes', () => {
	for (const value of ['=HYPERLINK("https://evil")', '+1+1', '-2+3', '@SUM(A1:A2)', '\tcmd', '\rcmd']) {
		const escaped = csvCell(value);
		assert.ok(escaped.startsWith('"\''));
		assert.equal(escaped.includes(value.replaceAll('"', '""')), true);
	}
});

test('csvCell still quotes ordinary values and escapes quotes', () => {
	assert.equal(csvCell('Siswa "Uji"'), '"Siswa ""Uji"""');
	assert.equal(csvCell(null), '""');
});

test('buildCsv keeps headers and rows padded correctly', () => {
	assert.equal(buildCsv(['Nama', 'Catatan'], [['A', '=1+1']]), '"Nama","Catatan"\n"A","\'=1+1"');
});
