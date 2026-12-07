import fs from 'node:fs';
import path from 'node:path';
import * as acorn from 'acorn';
import { parse as parseSvelte } from 'svelte/compiler';

const root = process.argv[2] || 'src';
const known = new Set([
	'window',
	'document',
	'navigator',
	'localStorage',
	'sessionStorage',
	'fetch',
	'crypto',
	'URL',
	'Blob',
	'FormData',
	'console',
	'setTimeout',
	'clearTimeout',
	'setInterval',
	'clearInterval',
	'requestAnimationFrame',
	'cancelAnimationFrame',
	'AbortSignal',
	'Headers',
	'Response',
	'Request',
	'Event',
	'CustomEvent',
	'HTMLElement',
	'HTMLInputElement',
	'HTMLTextAreaElement',
	'performance',
	'location',
	'history',
	'confirm',
	'alert',
	'prompt',
	'queueMicrotask',
	'structuredClone',
	'BroadcastChannel',
	'WebSocket',
	'indexedDB',
	'caches',
	'process',
	'Buffer',
	'global',
	'globalThis',
	'undefined',
	'NaN',
	'Infinity',
	'Intl',
	'TextEncoder',
	'TextDecoder',
	'btoa',
	'atob'
]);

/** @param {any} node @param {(node:any) => void} visit */
function walk(node, visit) {
	if (!node || typeof node.type !== 'string') return;
	visit(node);
	for (const [key, value] of Object.entries(node)) {
		if (key === 'type' || key === 'start' || key === 'end') continue;
		if (Array.isArray(value)) {
			for (const child of value) walk(child, visit);
		} else if (value && typeof value.type === 'string') {
			walk(value, visit);
		}
	}
}

/** @param {any} node @param {Set<string>} names */
function addPatternNames(node, names) {
	if (!node) return;
	if (node.type === 'Identifier') names.add(node.name);
	else if (node.type === 'ObjectPattern') {
		for (const property of node.properties) addPatternNames(property.value ?? property.argument, names);
	} else if (node.type === 'ArrayPattern') {
		for (const element of node.elements) addPatternNames(element, names);
	} else if (node.type === 'RestElement') {
		addPatternNames(node.argument, names);
	} else if (node.type === 'AssignmentPattern') {
		addPatternNames(node.left, names);
	}
}

/** @param {any} ast */
function declaredNames(ast) {
	const names = new Set();
	walk(ast, (node) => {
		if (node.type === 'VariableDeclarator') addPatternNames(node.id, names);
		if (
			node.type === 'FunctionDeclaration' ||
			node.type === 'FunctionExpression' ||
			node.type === 'ArrowFunctionExpression'
		) {
			if (node.id) names.add(node.id.name);
			for (const parameter of node.params) addPatternNames(parameter, names);
		}
		if (node.type === 'ClassDeclaration' && node.id) names.add(node.id.name);
		if (
			node.type === 'ImportSpecifier' ||
			node.type === 'ImportDefaultSpecifier' ||
			node.type === 'ImportNamespaceSpecifier'
		) {
			names.add(node.local.name);
		}
		if (node.type === 'CatchClause') addPatternNames(node.param, names);
		if (node.type === 'ForOfStatement' || node.type === 'ForInStatement') {
			if (node.left.type === 'VariableDeclaration') {
				for (const declaration of node.left.declarations) addPatternNames(declaration.id, names);
			} else {
				addPatternNames(node.left, names);
			}
		}
	});
	return names;
}

/**
 * @param {string} code
 * @param {string} file
 */
function checkScript(code, file) {
	let ast;
	try {
		ast = acorn.parse(code, {
			ecmaVersion: 'latest',
			sourceType: 'module',
			allowHashBang: true
		});
	} catch (error) {
		console.error(`[check-globals] Gagal membaca ${file}: ${error.message}`);
		return 1;
	}

	const names = declaredNames(ast);
	let problems = 0;

	walk(ast, (node) => {
		const target =
			node.type === 'AssignmentExpression'
				? node.left
				: node.type === 'UpdateExpression'
					? node.argument
					: null;
		if (!target || target.type !== 'Identifier') return;
		if (names.has(target.name) || known.has(target.name)) return;

		console.error(
			`[check-globals] Variabel global implisit "${target.name}" di ${file}:${target.loc?.start.line ?? '?'}`
		);
		problems += 1;
	});

	return problems;
}

/** @param {string} file */
function checkFile(file) {
	if (file.endsWith('.js')) return checkScript(fs.readFileSync(file, 'utf8'), file);
	if (!file.endsWith('.svelte')) return 0;

	const source = fs.readFileSync(file, 'utf8');
	let parsed;
	try {
		parsed = parseSvelte(source, { filename: file, modern: true });
	} catch (error) {
		console.error(`[check-globals] Gagal membaca ${file}: ${error.message}`);
		return 1;
	}

	let problems = 0;
	for (const script of [parsed.instance, parsed.module]) {
		if (!script) continue;
		const code = script.content.body
			.map((/** @type {any} */ node) => source.slice(node.start, node.end))
			.join('\n');
		problems += checkScript(code, file);
	}
	return problems;
}

/** @param {string} directory */
function visit(directory) {
	if (!fs.existsSync(directory)) return 0;
	let problems = 0;
	for (const entry of fs.readdirSync(directory, { withFileTypes: true })) {
		const target = path.join(directory, entry.name);
		if (entry.isDirectory()) problems += visit(target);
		else if (/\.(js|svelte)$/.test(entry.name)) problems += checkFile(target);
	}
	return problems;
}

const problems = visit(root);
if (problems > 0) {
	console.error(`[check-globals] ${problems} variabel global implisit ditemukan.`);
	process.exit(1);
}
console.log('[check-globals] Tidak ada variabel global implisit.');
