# Arsitektur & Business Logic — ExamShield CBT

Dokumen ini menjelaskan arsitektur teknis monorepo (`frontend/` & `backend/`) serta spesifikasi **business logic** secara mendalam pada **ExamShield CBT**.

---

## 1. Arsitektur Monorepo & Feature-Based

```text
examshield-cbt/
├── frontend/                 # SvelteKit SPA (Client-side rendered)
│   ├── src/lib/features/     # Modul berbasis fitur: auth, exams, proctoring, monitoring
│   ├── src/lib/shared/       # Utilitas & UI generik: api/client.js, utils/, ui/
│   └── src/routes/           # Halaman SvelteKit (/, /teacher/*, /admin/*)
└── backend/                  # Rust API Server (Axum + Turso/libSQL)
    ├── src/features/         # Modul domain: accounts, attempts, auth, exams, monitoring, settings
    ├── src/storage/          # Koneksi Turso/SQLite & migrasi
    ├── src/rate_limit/       # Rate limiter persisten
    └── src/audit/            # Audit trail
```

### Pemetaan Fitur Frontend (`frontend/src/lib/`)
| Fitur | File Utama | Tanggung Jawab |
| :--- | :--- | :--- |
| **`auth`** | `AuthLayout.svelte`, `LoginPanel.svelte`, `StudentLogin.svelte`, `session-phase.js` | Login siswa/guru/admin, manajemen fase sesi |
| **`exams`** | `ExamSelect.svelte`, `ExamArea.svelte`, `EnterPinModal.svelte`, `ExitExamModal.svelte`, `ExamEndedOverlay.svelte`, `exam-policy.js`, `exam-rooms.js`, `exam-timer.js` | Daftar ujian, validasi PIN, timer ujian, aturan ruangan |
| **`proctoring`** | `LockdownOverlay.svelte`, `proctoring.js` | Deteksi pelanggaran fokus/fullscreen & layar penguncian |
| **`monitoring`** | `ExtendTimeModal.svelte`, `polling.js`, `revision-feed.js`, `teacher-api.js` | Dashboard guru, polling adaptif, revision feed, perpanjangan waktu |
| **`shared`** | `api/client.js`, `utils/csv.js`, `utils/portal-time.js`, `ui/Header.svelte`, `ui/Modal.svelte`, `ui/BrandLogo.svelte` | HTTP client, export CSV aman (anti-formula injection), format waktu, UI dasar |

---

## 2. Business Logic Inti

### A. Siklus Hidup Attempt (*Attempt Lifecycle*)

```mermaid
stateDiagram-v2
    [*] --> active: Siswa mulai ujian (PIN valid)
    active --> locked: Pelanggaran proctoring / dikunci guru
    locked --> active: Unlock code 6-digit valid / dibuka guru
    active --> finished: Siswa submit / waktu habis (deadline)
    locked --> finished: Guru akhiri paksa / waktu habis
    finished --> [*]
```

1. **Pembuatan & Resume Attempt (`active`)**:
   - Siswa memilih ujian aktif dan memasukkan **PIN ujian** (jika diwajibkan).
   - Backend menghitung `deadline = started_at + duration_minutes` (ditambah `extended_minutes` jika guru memberikan perpanjangan waktu).
   - Jika siswa me-refresh halaman saat attempt masih `active`, sesi dilanjutkan (*resume*) menggunakan `deadline` yang sama dari server (bukan timer lokal).
2. **Penguncian (`locked`)**:
   - Terjadi otomatis ketika pelanggaran sisi klien melewati ambang batas kebijakan, atau dikunci manual oleh guru.
   - Frontend menampilkan `LockdownOverlay.svelte` dan memblokir interaksi ke `ExamArea.svelte`.
3. **Pembukaan Kunci (*Unlock*)**:
   - Siswa memasukkan **6-digit numeric unlock code** (input mentoleransi spasi/tanda hubung saat normalisasi).
   - Verifikasi hanya menerima kode yang persis cocok; setelah digunakan atau dirotasi oleh guru, kode baru selalu berbeda dari kode sebelumnya.
4. **Penyelesaian (`finished` / `ended`)**:
   - Attempt yang sudah `finished` memiliki `ended_at` dan bersifat final (tidak dapat di-resume atau di-unlock kembali).

---

### B. Proctoring & Lockdown Policy (`proctoring.js`)
- **Event yang Dipantau**:
  - `visibilitychange` (tab browser disembunyikan / pindah tab)
  - `window.blur` (kehilangan fokus jendela, misal Alt+Tab)
  - `fullscreenchange` (keluar dari mode layar penuh)
- **Pencatatan Pelanggaran**:
  - Setiap pelanggaran dikirim ke backend (`attempts` / `monitoring`), dicatat dengan timestamp, `kind` pelanggaran, dan `attemptId`.
  - Backend menaikkan **monitoring revision** sehingga dashboard guru langsung mengetahui adanya pelanggaran baru.
- **Kebijakan Global (`settings`)**:
  - Guru/Admin dapat mengatur kebijakan proctoring dan **Webhook URL** untuk notifikasi eksternal.

---

### C. Monitoring Guru, Ruangan, & Polling Adaptif

1. **Manajemen Ruangan (`exam-rooms.js`)**:
   - Nomor ruangan dinormalisasi hanya mengambil digit dan menghapus *leading zeros* (misal `"01"` → `"1"`).
   - Daftar ruangan di monitoring selalu menampilkan **Ruangan 1–6** secara default, ditambah ruangan ekstra yang terdeteksi dari attempt aktif.
   - Mendukung filter `all`, `unassigned`, atau nomor ruangan spesifik.
2. **Polling Adaptif (`polling.js`)**:
   - **Student**: interval *foreground* dasar **8 detik** (±20% *jitter*).
   - **Teacher**: interval *foreground* dasar **30 detik** (±20% *jitter*).
   - Saat tab tidak aktif (*hidden*), interval diperlambat otomatis untuk menghemat resource server dan mencegah *thundering herd*.
3. **Revision Feed (`revision-feed.js`)**:
   - Menggunakan *cursor/revision* untuk hanya mengambil delta perubahan terbaru dari backend, bukan memuat ulang seluruh tabel attempt setiap polling.
4. **Export CSV (`utils/csv.js`)**:
   - Seluruh nilai sel CSV dinetralkan dari prefiks formula spreadsheet (`=`, `+`, `-`, `@`) untuk mencegah *CSV Formula Injection*.

---

### D. Keamanan, Autentikasi, & Rate Limiting
- **Password Hashing**: Seluruh akun (Admin, Guru, Siswa) menggunakan **Argon2id**.
- **Session & CSRF**: Autentikasi berbasis cookie sesi yang dilengkapi token CSRF untuk seluruh request mutasi (`POST`, `PUT`, `PATCH`, `DELETE`).
- **Rate Limiting (`backend/src/rate_limit/`)**: Disimpan secara persisten di database (`0002_rate_limits.sql`) untuk membatasi brute-force login, percobaan PIN ujian, dan verifikasi unlock code.
- **Audit Trail (`backend/src/audit/`)**: Perubahan sensitif (seperti update `settings` atau manajemen akun) dicatat ke audit log.
