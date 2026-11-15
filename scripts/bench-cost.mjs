#!/usr/bin/env node
/**
 * Transparent no-free-tier cost comparison for the benchmark run.
 *
 * Inputs are operator-supplied JSON:
 *   --baseline   observed metrics for the Bun + Firestore baseline
 *   --candidate  observed metrics for the Rust + Turso candidate
 *   --prices     verified unit prices and currency
 *
 * The calculator never substitutes zero for unknown usage or an invented rate
 * for a missing price. If any required input is absent, the affected total is
 * null and the process exits with code 2.
 */

import fs from 'node:fs';
import path from 'node:path';
import process from 'node:process';
import { fileURLToPath } from 'node:url';

import { computeCostReport } from './bench-lib.mjs';

const EXIT_OK = 0;
const EXIT_USAGE = 2;

const HELP = `ExamShield benchmark cost calculator

Usage:
  node scripts/bench-cost.mjs --baseline <metrics.json> \\
    --candidate <metrics.json> --prices <prices.json> [--out <report.json>]

The metrics files must describe the same workload fingerprint, student count
and measured duration to be marked comparable. Prices must declare a currency
and contain the exact per-unit fields used by both providers.

Exit codes:
  0 both totals computed
  2 usage error or one or more required metric/price inputs missing
`;

/**
 * @param {string[]} argv
 * @returns {Record<string,string|boolean>}
 */
function parseArgs(argv) {
	const values = {};
	const valueFlags = new Set(['--baseline', '--candidate', '--prices', '--out']);
	const booleanFlags = new Set(['--help']);

	for (let index = 0; index < argv.length; index += 1) {
		const token = argv[index];
		const equals = token.indexOf('=');
		const flag = equals === -1 ? token : token.slice(0, equals);
		const inline = equals === -1 ? null : token.slice(equals + 1);
		if (booleanFlags.has(flag)) {
			if (inline !== null) throw new Error(`${flag} does not take a value`);
			values[flag] = true;
			continue;
		}
		if (!valueFlags.has(flag)) throw new Error(`unknown option: ${token}`);
		let value = inline;
		if (value === null) {
			index += 1;
			value = argv[index];
		}
		if (value === undefined || value === '' || value.startsWith('--')) {
			throw new Error(`${flag} requires a value`);
		}
		values[flag] = value;
	}
	return values;
}

/**
 * @param {string} filePath
 * @param {string} label
 * @returns {object}
 */
function readJson(filePath, label) {
	const resolved = path.resolve(filePath);
	let text;
	try {
		text = fs.readFileSync(resolved, 'utf8');
	} catch (error) {
		throw new Error(`cannot read ${label} file ${resolved}: ${error.message}`);
	}
	try {
		const parsed = JSON.parse(text);
		if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) {
			throw new Error('top-level value must be a JSON object');
		}
		return parsed;
	} catch (error) {
		throw new Error(`invalid ${label} JSON: ${error.message}`);
	}
}

/**
 * @param {object} report
 * @param {string|null} outputFile
 * @returns {void}
 */
function emit(report, outputFile) {
	const text = `${JSON.stringify(report, null, 2)}\n`;
	if (outputFile) {
		const resolved = path.resolve(outputFile);
		fs.mkdirSync(path.dirname(resolved), { recursive: true });
		fs.writeFileSync(resolved, text, 'utf8');
	}
	process.stdout.write(text);
}

/**
 * @returns {number}
 */
function main() {
	let args;
	try {
		args = parseArgs(process.argv.slice(2));
	} catch (error) {
		process.stderr.write(`${JSON.stringify({ ok: false, error: error.message }, null, 2)}\n`);
		return EXIT_USAGE;
	}
	if (args['--help'] === true) {
		process.stdout.write(HELP);
		return EXIT_OK;
	}

	for (const required of ['--baseline', '--candidate', '--prices']) {
		if (!args[required]) {
			process.stderr.write(
				`${JSON.stringify({ ok: false, error: `${required} is required`, usage: true }, null, 2)}\n`
			);
			return EXIT_USAGE;
		}
	}

	let report;
	try {
		const baseline = readJson(String(args['--baseline']), 'baseline metrics');
		const candidate = readJson(String(args['--candidate']), 'candidate metrics');
		const prices = readJson(String(args['--prices']), 'price');
		report = computeCostReport({ baseline, candidate, prices });
	} catch (error) {
		process.stderr.write(`${JSON.stringify({ ok: false, error: error.message }, null, 2)}\n`);
		return EXIT_USAGE;
	}

	emit(report, args['--out'] ? String(args['--out']) : null);
	const computed =
		report.baseline.status === 'computed' && report.candidate.status === 'computed';
	return computed ? EXIT_OK : EXIT_USAGE;
}

const isDirectRun =
	process.argv[1] !== undefined &&
	path.resolve(process.argv[1]) === path.resolve(fileURLToPath(import.meta.url));

if (isDirectRun) {
	process.exitCode = main();
}

export { parseArgs, readJson, main };
