import assert from 'node:assert/strict';
import test from 'node:test';
import { createProctor, isMobileDevice } from '../src/lib/features/proctoring/proctoring.js';

/**
 * Install minimal browser globals used by the proctoring engine.
 * @param {{ mobile?: boolean }} [options]
 */
function installDom({ mobile = true } = {}) {
	const doc = new EventTarget();
	doc.hidden = false;
	doc.fullscreenElement = null;

	globalThis.document = doc;
	globalThis.window = Object.assign(new EventTarget(), {
		matchMedia: () => ({ matches: mobile })
	});

	Object.defineProperty(globalThis, 'navigator', {
		value: {
			userAgent: mobile
				? 'Mozilla/5.0 (Linux; Android 13) Mobile'
				: 'Mozilla/5.0 (X11; Linux x86_64)',
			maxTouchPoints: mobile ? 5 : 0
		},
		configurable: true
	});

	/** @type {string[]} */
	const pushes = [];
	globalThis.history = {
		pushState: (_state, _title, url) => {
			pushes.push(String(url));
		}
	};
	globalThis.location = { href: 'https://exam.local/' };

	return { doc, pushes };
}

/**
 * Deterministic clock. The engine reads Date.now(), so tests can jump time.
 * @returns {{ advance: (ms: number) => void, restore: () => void }}
 */
function installClock() {
	const realNow = Date.now;
	let now = 1_700_000_000_000;
	Date.now = () => now;
	return {
		advance(ms) {
			now += ms;
		},
		restore() {
			Date.now = realNow;
		}
	};
}

/**
 * @param {EventTarget} doc
 * @param {{ advance: (ms: number) => void }} clock
 * @param {number} ms
 */
function hideFor(doc, clock, ms) {
	/** @type {any} */ (doc).hidden = true;
	doc.dispatchEvent(new Event('visibilitychange'));
	clock.advance(ms);
	/** @type {any} */ (doc).hidden = false;
	doc.dispatchEvent(new Event('visibilitychange'));
}

/**
 * @typedef {{
 *   type: string,
 *   reason?: string,
 *   strikes?: number,
 *   message?: string,
 *   level?: string,
 *   mobile?: boolean
 * }} ProctorEvent
 */

/**
 * @returns {{
 *   proctor: ReturnType<typeof createProctor>,
 *   events: ProctorEvent[]
 * }}
 */
function createHarness() {
	/** @type {ProctorEvent[]} */
	const events = [];
	const proctor = createProctor({
		onViolation: (reason, strikes) => events.push({ type: 'violation', reason, strikes }),
		onNotice: (message, level) => events.push({ type: 'notice', message, level }),
		onLockdown: (reason) => events.push({ type: 'lockdown', reason }),
		onResume: () => events.push({ type: 'resume' }),
		onFullscreenLost: (mobile) => events.push({ type: 'fullscreen-lost', mobile }),
		onPageLeave: () => events.push({ type: 'page-leave' })
	});
	proctor.start();
	return { proctor, events };
}

/**
 * @param {ProctorEvent[]} events
 * @param {string} type
 */
function pick(events, type) {
	return events.filter((event) => event.type === type);
}

test('isMobileDevice detects phone UA and coarse pointer', () => {
	installDom({ mobile: true });
	assert.equal(isMobileDevice(), true);

	installDom({ mobile: false });
	assert.equal(isMobileDevice(), false);
});

test('short visibility blips are ignored', () => {
	const { doc } = installDom();
	const clock = installClock();
	const { proctor, events } = createHarness();
	proctor.arm();

	hideFor(doc, clock, 400);

	assert.equal(pick(events, 'violation').length, 0);
	assert.equal(pick(events, 'lockdown').length, 0);
	assert.equal(pick(events, 'resume').length, 1);

	proctor.stop();
	clock.restore();
});

test('app switches strike, then lockdown on the third strike', () => {
	const { doc } = installDom();
	const clock = installClock();
	const { proctor, events } = createHarness();
	proctor.arm();

	hideFor(doc, clock, 2000);
	hideFor(doc, clock, 2000);
	hideFor(doc, clock, 2000);

	const violations = pick(events, 'violation');
	assert.deepEqual(
		violations.map((event) => event.strikes),
		[1, 2, 3]
	);
	assert.match(String(violations[0].reason), /Berpindah aplikasi/);
	assert.equal(pick(events, 'notice').length, 2);
	assert.equal(pick(events, 'lockdown').length, 1);
	assert.match(String(pick(events, 'lockdown')[0].reason), /2 detik/);

	proctor.stop();
	clock.restore();
});

test('a long absence locks immediately', () => {
	const { doc } = installDom();
	const clock = installClock();
	const { proctor, events } = createHarness();
	proctor.arm();

	hideFor(doc, clock, 7000);

	const violations = pick(events, 'violation');
	assert.equal(violations.length, 1);
	assert.equal(pick(events, 'lockdown').length, 1);
	assert.equal(pick(events, 'notice').length, 0);
	assert.match(String(violations[0].reason), /terlalu lama \(7 detik\)/);

	proctor.stop();
	clock.restore();
});

test('suspend ignores signals while locked; resume resets the escalation', () => {
	const { doc } = installDom();
	const clock = installClock();
	const { proctor, events } = createHarness();
	proctor.arm();

	hideFor(doc, clock, 2000);
	hideFor(doc, clock, 2000);
	hideFor(doc, clock, 2000);
	assert.equal(pick(events, 'lockdown').length, 1);

	proctor.suspend();
	hideFor(doc, clock, 9000);
	window.dispatchEvent(new Event('popstate'));
	assert.equal(pick(events, 'violation').length, 3);
	assert.equal(pick(events, 'lockdown').length, 1);

	proctor.resume();
	proctor.resetStrikes();
	hideFor(doc, clock, 2000);
	const violations = pick(events, 'violation');
	assert.equal(violations.length, 4);
	assert.equal(violations[3].strikes, 1);
	assert.equal(pick(events, 'lockdown').length, 1);

	proctor.stop();
	clock.restore();
});

test('Back is recorded and the history guard is re-armed', () => {
	const { pushes } = installDom();
	const { proctor, events } = createHarness();
	proctor.arm();
	assert.equal(pushes.length, 1);

	window.dispatchEvent(new Event('popstate'));

	assert.equal(pushes.length, 2);
	assert.equal(pick(events, 'violation').length, 1);
	assert.match(String(pick(events, 'violation')[0].reason), /tombol kembali/i);

	proctor.stop();
});

test('fullscreen loss never counts as a strike', () => {
	const { doc } = installDom({ mobile: true });
	const { proctor, events } = createHarness();
	proctor.arm();

	doc.fullscreenElement = null;
	doc.dispatchEvent(new Event('fullscreenchange'));

	assert.equal(pick(events, 'violation').length, 0);
	assert.equal(pick(events, 'lockdown').length, 0);
	assert.deepEqual(pick(events, 'fullscreen-lost')[0], {
		type: 'fullscreen-lost',
		mobile: true
	});

	proctor.stop();
});

test('devtools shortcuts are blocked with a warning but no strike', () => {
	installDom();
	const { proctor, events } = createHarness();
	proctor.arm();

	const shortcut = new Event('keydown', { cancelable: true });
	Object.assign(shortcut, {
		key: 'F12',
		ctrlKey: false,
		shiftKey: false,
		metaKey: false,
		altKey: false
	});
	window.dispatchEvent(shortcut);

	assert.equal(shortcut.defaultPrevented, true);
	assert.equal(pick(events, 'violation').length, 0);
	assert.match(String(pick(events, 'notice')[0].message), /F12/);

	proctor.stop();
});

test('context menu is blocked only during an armed exam', () => {
	installDom();
	const { proctor } = createHarness();

	const before = new Event('contextmenu', { cancelable: true });
	document.dispatchEvent(before);
	assert.equal(before.defaultPrevented, false);

	proctor.arm();
	const during = new Event('contextmenu', { cancelable: true });
	document.dispatchEvent(during);
	assert.equal(during.defaultPrevented, true);

	proctor.stop();
});

test('beforeunload and pagehide only fire while an exam is armed', () => {
	installDom();
	const { proctor, events } = createHarness();

	const idleUnload = new Event('beforeunload', { cancelable: true });
	window.dispatchEvent(idleUnload);
	window.dispatchEvent(new Event('pagehide'));
	assert.equal(idleUnload.defaultPrevented, false);
	assert.equal(pick(events, 'page-leave').length, 0);

	proctor.arm();
	const activeUnload = new Event('beforeunload', { cancelable: true });
	window.dispatchEvent(activeUnload);
	window.dispatchEvent(new Event('pagehide'));
	assert.equal(activeUnload.defaultPrevented, true);
	assert.equal(pick(events, 'page-leave').length, 1);

	proctor.stop();
});

test('disarm and stop silence all detection', () => {
	const { doc } = installDom();
	const clock = installClock();
	const { proctor, events } = createHarness();

	proctor.arm();
	proctor.disarm();
	hideFor(doc, clock, 9000);
	window.dispatchEvent(new Event('popstate'));
	assert.equal(events.length, 0);

	proctor.arm();
	proctor.stop();
	hideFor(doc, clock, 9000);
	window.dispatchEvent(new Event('popstate'));
	window.dispatchEvent(new Event('pagehide'));
	assert.equal(pick(events, 'violation').length, 0);
	assert.equal(pick(events, 'page-leave').length, 0);

	clock.restore();
});

test('syncStrikes adopts the server count and resetStrikes clears it', () => {
	const { doc } = installDom();
	const clock = installClock();
	const { proctor, events } = createHarness();
	proctor.arm();

	hideFor(doc, clock, 2000);
	hideFor(doc, clock, 2000);
	assert.equal(pick(events, 'violation').at(-1)?.strikes, 2);

	// The server deduplicated one event, so the local tally must follow it.
	proctor.syncStrikes(1);
	hideFor(doc, clock, 2000);
	assert.equal(pick(events, 'violation').at(-1)?.strikes, 2);
	assert.equal(pick(events, 'lockdown').length, 0);

	// A negative or non-numeric value can never produce a free strike.
	proctor.syncStrikes(-4);
	hideFor(doc, clock, 2000);
	assert.equal(pick(events, 'violation').at(-1)?.strikes, 1);

	proctor.syncStrikes(3);
	hideFor(doc, clock, 2000);
	assert.equal(pick(events, 'lockdown').length, 1);

	proctor.resetStrikes();
	hideFor(doc, clock, 2000);
	assert.equal(pick(events, 'violation').at(-1)?.strikes, 1);

	proctor.stop();
	clock.restore();
});
