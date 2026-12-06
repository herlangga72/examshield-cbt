# Bab 1: Arsitektur Monorepo & Feature-Based

ExamShield CBT menggunakan struktur **monorepo** yang memisahkan **Frontend (`frontend/`)** dan **Backend (`backend/`)** secara penuh, dengan organisasi kode berbasis fitur (*feature-based*).

---

## 1. Struktur Tingkat Atas

```text
examshield-cbt/
├── frontend/                 # SvelteKit SPA (Client-side rendered)
├── backend/                  # Rust API Server (Axum + Turso/libSQL)
├── docs/                     # Buku panduan, kontrak API, & catatan arsitektur
└── scripts/                  # Skrip benchmark, migrasi data, & utilitas
```

---

## 2. Frontend (`frontend/src/lib/`)

Kode frontend dikelompokkan ke dalam `features/` dan `shared/`:

| Folder | Isi & Tanggung Jawab |
| :--- | :--- |
| **`features/auth/`** | `AuthLayout.svelte`, `LoginPanel.svelte`, `StudentLogin.svelte`, `session-phase.js` — Autentikasi siswa/guru/admin dan fase sesi. |
| **`features/exams/`** | `ExamSelect.svelte`, `ExamArea.svelte`, `EnterPinModal.svelte`, `ExitExamModal.svelte`, `ExamEndedOverlay.svelte`, `exam-policy.js`, `exam-rooms.js`, `exam-timer.js` — Pemilihan ujian, PIN, timer, dan aturan ruangan. |
| **`features/proctoring/`** | `LockdownOverlay.svelte`, `proctoring.js` — Deteksi pelanggaran fokus/fullscreen & layar penguncian. |
| **`features/monitoring/`** | `ExtendTimeModal.svelte`, `polling.js`, `revision-feed.js`, `teacher-api.js` — Dashboard guru, polling adaptif, revision feed, dan perpanjangan waktu. |
| **`shared/`** | `api/client.js`, `utils/csv.js`, `utils/portal-time.js`, `ui/Header.svelte`, `ui/Modal.svelte`, `ui/BrandLogo.svelte` — Utilitas dan komponen UI generik. |

---

## 3. Backend (`backend/src/`)

Kode backend memisahkan modul domain di `features/` dari infrastruktur bersama:

- **`features/accounts/`**: CRUD akun, role-based access control, dan manajemen password.
- **`features/auth/`**: Login, sesi/cookie, dan validasi CSRF.
- **`features/exams/`**: Manajemen ujian, jadwal aktif, PIN, dan kebijakan URL.
- **`features/attempts/`**: Siklus hidup attempt (`lifecycle.rs`), handler siswa (`student_handlers.rs`), dan handler guru (`teacher_handlers.rs`).
- **`features/monitoring/`**: Query monitoring, cursor/revision feed, dan log pelanggaran.
- **`features/settings/`**: Pengaturan global portal dan webhook.
- **Infrastruktur Bersama**: `storage/` (Turso/SQLite & migrasi), `rate_limit/`, `audit/`, `router.rs`, `config.rs`, `error.rs`.
