import { existsSync, statSync } from 'node:fs';
import { patchAdapterHandler } from './patch-adapter-handler.mjs';

const TRIM_REMOVE = [
	'cli',
	'test',
	'install',
	'aot',
	'bundler',
	'repl',
	'run',
	'lint',
	'fmt',
	'check',
	'spawn',
	'image',
	'sqlite',
	'sql',
	'redis',
	's3',
	'html-rewriter',
	'ffi',
	'webassembly',
	'shell',
	'webview',
	'worker',
	'node-vm',
	'temporal',
	'markdown',
	'yaml',
	'toml',
	'json5',
	'jsonc',
	'jsonl',
	'xml',
	'glob',
	'semver',
	'color',
	'csrf',
	'url-pattern',
	'brotli',
	'udp',
	// Keep node:http2: @grpc/grpc-js uses it for Firestore transport.
	'http3',
	'websocket',
	'terminal',
	'plugin',
	'secrets',
	'cron',
	'fs-router',
	'profiler',
	'inspector',
	'source-maps',
	'archive',
	'intl-segmenter'
];

patchAdapterHandler();

const assets = ['build/client'];
if (existsSync('build/prerendered')) assets.push('build/prerendered');

const result = await Bun.build({
	entrypoints: ['build/index.js'],
	target: 'bun',
	format: 'esm',
	external: ['argon2'],
	minify: true,
	compile: {
		outfile: 'examshield',
		aot: true,
		assets,
		trim: { remove: TRIM_REMOVE, locales: ['en', 'id'] },
		functionSource: false
	}
});

if (!result.success) {
	for (const log of result.logs) console.error(log.level, log.message);
	process.exit(1);
}

const size = statSync('examshield').size;
console.log(`Binary Bun AOT siap: examshield (${(size / 1024 / 1024).toFixed(1)} MiB)`);
