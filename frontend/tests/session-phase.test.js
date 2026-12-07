import assert from 'node:assert/strict';
import test from 'node:test';
import {
	SESSION_PHASE,
	canTransition,
	isActivePhase,
	isEndedPhase,
	isLockedPhase,
	stepForPhase
} from '../src/lib/features/auth/session-phase.js';

test('session phases map to the three page steps', () => {
	assert.equal(stepForPhase(SESSION_PHASE.LOGIN), 'login');
	assert.equal(stepForPhase(SESSION_PHASE.SELECT), 'select');
	assert.equal(stepForPhase(SESSION_PHASE.RUNNING), 'exam');
	assert.equal(stepForPhase(SESSION_PHASE.LOCKED), 'exam');
	assert.equal(stepForPhase(SESSION_PHASE.ENDED), 'exam');
});

test('only running and locked count as an active exam', () => {
	assert.equal(isActivePhase(SESSION_PHASE.LOGIN), false);
	assert.equal(isActivePhase(SESSION_PHASE.SELECT), false);
	assert.equal(isActivePhase(SESSION_PHASE.RUNNING), true);
	assert.equal(isActivePhase(SESSION_PHASE.LOCKED), true);
	assert.equal(isActivePhase(SESSION_PHASE.ENDED), false);
	assert.equal(isLockedPhase(SESSION_PHASE.LOCKED), true);
	assert.equal(isEndedPhase(SESSION_PHASE.ENDED), true);
});

test('valid transitions move through login, select, running, locked, and ended', () => {
	assert.equal(canTransition(SESSION_PHASE.LOGIN, SESSION_PHASE.SELECT), true);
	assert.equal(canTransition(SESSION_PHASE.LOGIN, SESSION_PHASE.RUNNING), true);
	assert.equal(canTransition(SESSION_PHASE.SELECT, SESSION_PHASE.RUNNING), true);
	assert.equal(canTransition(SESSION_PHASE.RUNNING, SESSION_PHASE.LOCKED), true);
	assert.equal(canTransition(SESSION_PHASE.LOCKED, SESSION_PHASE.RUNNING), true);
	assert.equal(canTransition(SESSION_PHASE.RUNNING, SESSION_PHASE.ENDED), true);
	assert.equal(canTransition(SESSION_PHASE.LOCKED, SESSION_PHASE.ENDED), true);
	assert.equal(canTransition(SESSION_PHASE.ENDED, SESSION_PHASE.SELECT), true);
});

test('impossible transitions are rejected', () => {
	assert.equal(canTransition(SESSION_PHASE.ENDED, SESSION_PHASE.RUNNING), false);
	assert.equal(canTransition(SESSION_PHASE.ENDED, SESSION_PHASE.LOCKED), false);
	assert.equal(canTransition(SESSION_PHASE.LOGIN, SESSION_PHASE.LOCKED), false);
	assert.equal(canTransition(SESSION_PHASE.SELECT, SESSION_PHASE.ENDED), false);
	assert.equal(canTransition(SESSION_PHASE.RUNNING, SESSION_PHASE.LOGIN), false);
});
