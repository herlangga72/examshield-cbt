import { spawnSync } from 'node:child_process';
import { existsSync, statSync } from 'node:fs';
import { patchAdapterHandler } from './patch-adapter-handler.mjs';

patchAdapterHandler();

const args = ['build', '--compile', '--external', 'argon2'];
if (existsSync('build/prerendered')) args.push('--asset', 'build/prerendered');
args.push('--asset', 'build/client', '--outfile', 'examshield', 'build/index.js');

const result = spawnSync('bun', args, { stdio: 'inherit' });
if (result.status !== 0) process.exit(result.status ?? 1);

const size = statSync('examshield').size;
console.log(`Binary Bun siap: examshield (${(size / 1024 / 1024).toFixed(1)} MiB)`);
