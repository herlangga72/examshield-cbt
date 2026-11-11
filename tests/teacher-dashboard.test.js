import assert from 'node:assert/strict';
import test from 'node:test';
import { buildTeacherDashboard } from '../src/lib/server/teacher-dashboard.js';

const NOW = Date.UTC(2026, 10, 11, 3, 0, 0); // 10:00 WIB
const MINUTE = 60_000;
const HOUR = 60 * MINUTE;

function attempt(overrides) {
	return {
		id: 'attempt',
		examId: 'e1',
		subject: 'Matematika',
		studentName: 'Siswa',
		nisn: '001',
		status: 'active',
		deadline: NOW + HOUR,
		violations: 0,
		strikes: 0,
		createdAt: new Date(NOW).toISOString(),
		startedAt: new Date(NOW).toISOString(),
		endedAt: null,
		...overrides
	};
}

function fixture() {
	const attempts = [
		attempt({
			id: 'a1',
			studentName: 'Siti',
			strikes: 2,
			violations: 1,
			deadline: NOW + 100_000
		}),
		attempt({
			id: 'a2',
			studentName: 'Budi',
			violations: 3,
			deadline: NOW + 3600_000
		}),
		attempt({
			id: 'a3',
			studentName: 'Citra',
			status: 'finished',
			endedAt: new Date(NOW - HOUR).toISOString(),
			deadline: NOW - HOUR
		}),
		attempt({
			id: 'a4',
			examId: 'e2',
			subject: 'Fisika',
			studentName: 'Dewi',
			status: 'finished',
			createdAt: new Date(NOW - 24 * HOUR).toISOString(),
			endedAt: new Date(NOW - 30 * MINUTE).toISOString(),
			deadline: NOW - 30 * MINUTE
		}),
		attempt({
			id: 'a5',
			examId: 'e2',
			subject: 'Fisika',
			studentName: 'Eko',
			status: 'active',
			deadline: NOW - HOUR,
			endedAt: new Date(NOW - HOUR).toISOString()
		}),
		attempt({
			id: 'a6',
			examId: 'e3',
			subject: 'Kimia',
			studentName: 'Fajar',
			status: 'expired',
			createdAt: new Date(NOW - 24 * HOUR).toISOString(),
			deadline: NOW - 13 * HOUR,
			endedAt: new Date(NOW - 13 * HOUR).toISOString()
		}),
		attempt({
			id: 'a7',
			examId: 'missing',
			subject: 'Biologi',
			studentName: 'Gita',
			createdAt: new Date(NOW - 24 * HOUR).toISOString(),
			deadline: NOW + 2000_000
		}),
		attempt({
			id: 'a8',
			studentName: 'Hana',
			deadline: NOW + 200_000
		})
	];

	const logs = [
		{
			id: 'l1',
			kind: 'violation',
			studentName: 'Siti',
			subject: 'Matematika',
			violationType: 'Pindah aplikasi',
			createdAt: new Date(NOW - MINUTE).toISOString(),
			timestamp: '11/11/2026, 10.00'
		},
		{
			id: 'l2',
			kind: 'violation',
			studentName: 'Budi',
			subject: 'Matematika',
			violationType: 'Keluar halaman',
			createdAt: new Date(NOW - 2 * MINUTE).toISOString(),
			timestamp: '11/11/2026, 09.59'
		},
		{
			id: 'l3',
			kind: 'extend',
			studentName: 'Siti',
			subject: 'Matematika',
			violationType: 'Tambah waktu',
			createdAt: new Date(NOW - 3 * MINUTE).toISOString(),
			timestamp: '11/11/2026, 09.58'
		},
		{
			id: 'l4',
			kind: 'violation',
			studentName: 'Lama',
			subject: 'Fisika',
			violationType: 'Kemarin',
			createdAt: new Date(NOW - 24 * HOUR).toISOString(),
			timestamp: '10/11/2026, 10.00'
		}
	];

	const exams = [
		{
			id: 'e1',
			subject: 'Matematika',
			date: '2026-11-11',
			startTime: '07:00',
			endTime: '09:00',
			duration: 120
		},
		{
			id: 'e2',
			subject: 'Fisika',
			date: '2026-11-11',
			startTime: '10:00',
			endTime: '12:00',
			duration: 120
		},
		{
			id: 'e3',
			subject: 'Kimia',
			date: '2026-11-11',
			startTime: '13:00',
			endTime: '14:00',
			duration: 60
		},
		{
			id: 'e4',
			subject: 'Sejarah',
			date: '2026-11-11',
			startTime: '15:00',
			endTime: '16:00',
			duration: 60
		},
		{
			id: 'e5',
			subject: 'Biologi',
			date: '2026-11-12',
			startTime: '07:00',
			endTime: '09:00',
			duration: 120
		}
	];

	return buildTeacherDashboard({ attempts, logs, exams, now: NOW });
}

test('dashboard counts active, finished, expired, and violations', () => {
	const dashboard = fixture();
	assert.equal(dashboard.stats.activeCount, 4);
	assert.equal(dashboard.stats.finishedToday, 2);
	assert.equal(dashboard.stats.expiredCount, 1);
	assert.equal(dashboard.stats.violationsToday, 2);
	assert.equal(dashboard.stats.completionRate, 20);
});

test('attention list includes only risky active attempts in severity order', () => {
	const dashboard = fixture();
	assert.deepEqual(
		dashboard.attentionAttempts.map((item) => item.id),
		['a1', 'a2', 'a8']
	);
	assert.equal(dashboard.attentionAttempts[0].studentName, 'Siti');
});

test('active attempts are ordered by the shortest remaining time', () => {
	const dashboard = fixture();
	assert.deepEqual(
		dashboard.activeAttempts.map((item) => item.id),
		['a1', 'a8', 'a7', 'a2']
	);
});

test('exam progress includes today exams and attempts with missing exams', () => {
	const dashboard = fixture();
	const matematika = dashboard.examProgress.find((exam) => exam.examId === 'e1');
	assert.deepEqual(
		{
			active: matematika.active,
			finished: matematika.finished,
			expired: matematika.expired,
			total: matematika.total,
			completionRate: matematika.completionRate
		},
		{ active: 3, finished: 1, expired: 0, total: 4, completionRate: 25 }
	);

	const sejarah = dashboard.examProgress.find((exam) => exam.examId === 'e4');
	assert.equal(sejarah.total, 0, 'today exam without attempts is still shown');

	const kimia = dashboard.examProgress.find((exam) => exam.examId === 'e3');
	assert.equal(kimia.expired, 1, 'expired attempts still count in exam progress');

	const missing = dashboard.examProgress.find((exam) => exam.subject === 'Biologi');
	assert.equal(missing.examMissing, true);
	assert.equal(missing.active, 1);

	assert.equal(
		dashboard.examProgress.some((exam) => exam.examId === 'e5'),
		false,
		'tomorrow exam without attempts is omitted'
	);
});

test('today schedule reports upcoming, running, and finished exams', () => {
	const dashboard = fixture();
	assert.deepEqual(
		dashboard.todayExams.map((exam) => [exam.examId, exam.state]),
		[
			['e1', 'finished'],
			['e2', 'running'],
			['e3', 'upcoming'],
			['e4', 'upcoming']
		]
	);
});

test('recent activity is newest first and limited', () => {
	const dashboard = fixture();
	assert.deepEqual(
		dashboard.recentLogs.map((log) => log.id),
		['l1', 'l2', 'l3', 'l4']
	);
	assert.equal(dashboard.recentLogs[0].kind, 'violation');
});
