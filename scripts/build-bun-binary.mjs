import { spawnSync } from 'node:child_process';
import { existsSync, readFileSync, statSync, writeFileSync } from 'node:fs';

const handlerPath = 'build/server/adapter-node-handler.js';
let handler = readFileSync(handlerPath, 'utf8');

const streamPattern =
	/function createReadableStream\(file\) \{\n\treturn Readable\.toWeb\(createReadStream\(file\)\);\n\}/;
const pipelinePattern = /pipeline\(fs\.createReadStream\(file, range\), res, \(\) => \{\}\);/;

// Bun menyimpan aset embitan di $bunfs. readFileSync mendukung jalur itu,
// sedangkan createReadStream belum. Baca utuh lalu potong untuk Range.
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

const args = ['build', '--compile', '--external', 'argon2'];
if (existsSync('build/prerendered')) args.push('--asset', 'build/prerendered');
args.push('--asset', 'build/client', '--outfile', 'examshield', 'build/index.js');

const result = spawnSync('bun', args, { stdio: 'inherit' });
if (result.status !== 0) process.exit(result.status ?? 1);

const size = statSync('examshield').size;
console.log(`Binary Bun siap: examshield (${(size / 1024 / 1024).toFixed(1)} MiB)`);
