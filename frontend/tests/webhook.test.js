import assert from 'node:assert/strict';
import test from 'node:test';
import { isAllowedWebhookUrl } from '../src/lib/server/webhook.js';

test('only HTTPS Google Apps Script web apps are allowed', () => {
	assert.equal(
		isAllowedWebhookUrl('https://script.google.com/macros/s/AKfycb123/exec'),
		true
	);
	assert.equal(
		isAllowedWebhookUrl('https://script.google.com/macros/s/AKfycb123/exec?token=abc'),
		true
	);
});

test('internal hosts, http, ports, and other paths are rejected', () => {
	for (const value of [
		'http://script.google.com/macros/s/AKfycb123/exec',
		'https://script.google.com:8443/macros/s/AKfycb123/exec',
		'https://169.254.169.254/latest/meta-data',
		'https://script.google.com.evil.example/macros/s/AKfycb123/exec',
		'https://script.google.com/other/path',
		'javascript:alert(1)',
		'',
		null
	]) {
		assert.equal(isAllowedWebhookUrl(value), false, String(value));
	}
});
