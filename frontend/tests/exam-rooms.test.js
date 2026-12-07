import assert from 'node:assert/strict';
import test from 'node:test';
import {
	DEFAULT_EXAM_ROOMS,
	ROOM_FILTER_ALL,
	ROOM_FILTER_UNASSIGNED,
	countAttemptsByRoom,
	filterAttemptsByRoom,
	listMonitoringRooms,
	normalizeExamRoom,
	parseRoomQueryParam,
	roomLabel
} from '../src/lib/features/exams/exam-rooms.js';

test('normalizeExamRoom keeps digits only and strips leading zeros', () => {
	assert.equal(normalizeExamRoom('1'), '1');
	assert.equal(normalizeExamRoom(' 03 '), '3');
	assert.equal(normalizeExamRoom('Ruang 4B'), '4');
	assert.equal(normalizeExamRoom('0'), '0');
	assert.equal(normalizeExamRoom('abc'), '');
	assert.equal(normalizeExamRoom(null), '');
});

test('parseRoomQueryParam handles all, unassigned, numeric rooms, and invalid values', () => {
	assert.equal(parseRoomQueryParam(null), ROOM_FILTER_ALL);
	assert.equal(parseRoomQueryParam(''), ROOM_FILTER_ALL);
	assert.equal(parseRoomQueryParam('all'), ROOM_FILTER_ALL);
	assert.equal(parseRoomQueryParam('unassigned'), ROOM_FILTER_UNASSIGNED);
	assert.equal(parseRoomQueryParam('2'), '2');
	assert.equal(parseRoomQueryParam('06'), '6');
	assert.equal(parseRoomQueryParam('invalid'), ROOM_FILTER_ALL);
});

test('listMonitoringRooms always includes rooms 1 through 6 plus sorted extra rooms', () => {
	assert.deepEqual(listMonitoringRooms([]), DEFAULT_EXAM_ROOMS);
	assert.deepEqual(
		listMonitoringRooms([
			{ examRoom: '10' },
			{ examRoom: '2' },
			{ examRoom: '7' },
			{ examRoom: '' }
		]),
		['1', '2', '3', '4', '5', '6', '7', '10']
	);
});

test('filterAttemptsByRoom and countAttemptsByRoom split attempts accurately per room', () => {
	const attempts = [
		{ id: 'a1', examRoom: '1' },
		{ id: 'a2', examRoom: '01' },
		{ id: 'a3', examRoom: '4' },
		{ id: 'a4', examRoom: '' }
	];

	assert.equal(filterAttemptsByRoom(attempts, ROOM_FILTER_ALL).length, 4);
	assert.deepEqual(
		filterAttemptsByRoom(attempts, '1').map((item) => item.id),
		['a1', 'a2']
	);
	assert.deepEqual(
		filterAttemptsByRoom(attempts, '4').map((item) => item.id),
		['a3']
	);
	assert.deepEqual(
		filterAttemptsByRoom(attempts, '6').map((item) => item.id),
		[]
	);
	assert.deepEqual(
		filterAttemptsByRoom(attempts, ROOM_FILTER_UNASSIGNED).map((item) => item.id),
		['a4']
	);

	assert.deepEqual(countAttemptsByRoom(attempts), {
		'1': 2,
		'4': 1,
		unassigned: 1
	});
});

test('roomLabel formats Indonesian room labels', () => {
	assert.equal(roomLabel(ROOM_FILTER_ALL), 'Semua Ruang');
	assert.equal(roomLabel(ROOM_FILTER_UNASSIGNED), 'Tanpa Ruang');
	assert.equal(roomLabel('5'), 'Ruang 5');
});
