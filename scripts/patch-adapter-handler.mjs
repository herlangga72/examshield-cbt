import { readFileSync, writeFileSync } from 'node:fs';

/**
 * Bun stores embedded assets under `$bunfs`. `readFileSync` can read that
 * path, but `createReadStream` cannot. Patch the adapter to read the asset
 * into memory and slice it for Range requests.
 *
 * @param {string} [handlerPath]
 */
export function patchAdapterHandler(handlerPath = 'build/server/adapter-node-handler.js') {
	let handler = readFileSync(handlerPath, 'utf8');

	const streamPattern =
		/function createReadableStream\(file\) \{\n\treturn Readable\.toWeb\(createReadStream\(file\)\);\n\}/;
	const pipelinePattern = /pipeline\(fs\.createReadStream\(file, range\), res, \(\) => \{\}\);/;

	if (streamPattern.test(handler)) {
		handler = handler.replace(
			streamPattern,
			`function createReadableStream(file) {\n\treturn Readable.toWeb(Readable.from([fs.readFileSync(file)]));\n}`
		);
	} else if (!handler.includes('Readable.from([fs.readFileSync(file)])')) {
		throw new Error(`Pola createReadableStream tidak ditemukan di ${handlerPath}.`);
	}

	if (pipelinePattern.test(handler)) {
		handler = handler.replace(
			pipelinePattern,
			`const data = fs.readFileSync(file);\n\t\tconst start = range.start ?? 0;\n\t\tpipeline(Readable.from([data.subarray(start, range.end === undefined ? data.length : range.end + 1)]), res, () => {});`
		);
	} else if (!handler.includes('data.subarray(start, range.end === undefined')) {
		throw new Error(`Pola pipeline aset tidak ditemukan di ${handlerPath}.`);
	}

	writeFileSync(handlerPath, handler);
}
