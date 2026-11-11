# Teacher Dashboard Phase 1 Implementation Plan

> **Status:** Executed and verified on 2026-11-11. This document records the plan that produced commit `614ea6a`.

**Goal:** Turn `/teacher` into a live operational summary with automatic refresh, risk prioritization, exam progress, today's schedule, active sessions, and recent activity.

**Architecture:** A pure aggregation module builds the dashboard from existing attempts, logs, and exams. The page server load calls it once. The Svelte page renders the result, runs countdowns, and refreshes with `invalidateAll()` on a jittered schedule.

**Tech Stack:** SvelteKit, Svelte 5 runes, Tailwind CSS, Node test runner, Playwright.

## Global Constraints

- Teacher-only page behind the existing teacher layout.
- Indonesian UI copy.
- Mobile-first, no horizontal overflow at 360px and 390px.
- No new database collections or writes.
- No WebSocket or SSE.
- Existing heartbeat, monitoring, and anti-cheat behavior must not change.
- All new pure logic must have unit tests.

---

### Task 1: Portal time helper

**Files:**
- Create: `src/lib/portal-time.js`
- Test: `tests/portal-time.test.js`

**Interfaces:**
- Produces: `PORTAL_TIME_ZONE`, `todayISO(now)`, `dateTimeInPortal(date, time)`

- [x] Write tests for WIB day boundaries and date-time conversion.
- [x] Implement `todayISO` with `Intl.DateTimeFormat` and `Asia/Jakarta`.
- [x] Implement `dateTimeInPortal` with a fixed UTC+7 offset and invalid-input rejection.
- [x] Run `npm test`.

**Verification:** 3 portal-time tests pass.

---

### Task 2: Dashboard aggregation

**Files:**
- Create: `src/lib/server/teacher-dashboard.js`
- Test: `tests/teacher-dashboard.test.js`

**Interfaces:**
- Consumes: teacher-shaped attempts, raw logs, teacher-shaped exams, `now`
- Produces: `buildTeacherDashboard({ attempts, logs, exams, now })`

Returned shape:

```js
{
  stats: { activeCount, finishedToday, expiredCount, violationsToday, completionRate },
  attentionAttempts,
  activeAttempts,
  examProgress,
  todayExams,
  recentLogs,
  today,
  serverNow
}
```

- [x] Write tests for statistics, attention thresholds, ordering, exam progress, schedule states, and recent activity.
- [x] Implement effective status from `status` and `deadline`.
- [x] Implement the 12-hour expired window.
- [x] Implement completion rate over attempts created today.
- [x] Implement risk thresholds: 2 strikes, 3 violations, or 5 minutes remaining.
- [x] Group attempts by exam and handle missing exams by subject.
- [x] Add today exams without attempts to progress.
- [x] Limit attention, active sessions, and logs.

**Verification:** 6 dashboard aggregation tests pass.

---

### Task 3: Server load and polling policy

**Files:**
- Modify: `src/routes/teacher/+page.server.js`
- Modify: `src/lib/polling.js`

- [x] Load exams, logs, and attempts in parallel.
- [x] Call `listTeacherAttempts(now)` so status and deadlines share one clock.
- [x] Return the dashboard aggregate, `serverNow`, and `today`.
- [x] Add `dashboardActiveMs: 15000` and `dashboardHiddenMs: 60000`.
- [x] Run `npm run check`.

**Verification:** 0 errors and 0 warnings.

---

### Task 4: Dashboard UI

**Files:**
- Modify: `src/routes/teacher/+page.svelte`

- [x] Render four stat cards.
- [x] Render the attention section with strikes, violations, and countdown.
- [x] Render progress per exam with completion bars.
- [x] Render today's schedule with upcoming, running, and finished states.
- [x] Render active sessions with live countdown from `deadline` and server offset.
- [x] Render recent activity with kind badges.
- [x] Add manual refresh and last-updated timestamp.
- [x] Add jittered refresh with hidden-tab slowdown and failure backoff.
- [x] Keep mobile layout free of horizontal overflow.

**Verification:** Browser E2E covers rendering, auto-refresh, manual refresh, attention, progress, schedule, activity, 390x844, and 360x640.

---

### Task 5: Exam date default

**Files:**
- Modify: `src/routes/teacher/exams/+page.server.js`
- Modify: `src/routes/teacher/exams/+page.svelte`

- [x] Return `today` from the server load using `todayISO()`.
- [x] Initialize the new-exam date field from `data.today`.
- [x] Verify the exams page still renders in the teacher E2E.

---

### Task 6: Final verification

- [x] `npm run check`
- [x] `npm test`
- [x] `npm run build`
- [x] Full teacher workspace E2E
- [x] Dashboard E2E at desktop and 390x844
- [x] Dashboard overflow check at 360x640
- [x] Clean local E2E data
- [x] Commit as `614ea6a`

**Final evidence:** 38 unit tests pass, 0 check errors, production build passes, dashboard auto-refresh picks up a new session, attention appears after two strikes, and both mobile widths have no horizontal overflow.
