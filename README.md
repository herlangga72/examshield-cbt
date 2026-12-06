# ExamShield CBT

ExamShield CBT adalah sistem **Computer-Based Test (CBT)** dengan proteksi *lockdown/proctoring* yang dirancang untuk sekolah/institusi pendidikan. Codebase ini disusun sebagai **monorepo** yang memisahkan **Frontend (`frontend/`)** dan **Backend (`backend/`)**, masing-masing menggunakan arsitektur **feature-based**.

---

## Struktur Monorepo

```text
examshield-cbt/
├── frontend/                 # SvelteKit SPA (Client-side rendered)
│   ├── src/
│   │   ├── lib/
│   │   │   ├── features/     # Modul berbasis fitur (auth, exams, monitoring, proctoring)
│   │   │   ├── shared/       # Utilitas & komponen UI bersama (api, utils, ui)
│   │   │   └── server/       # Helper server-side / legacy adapter
│   │   └── routes/           # Halaman SvelteKit (/, /teacher/*, /admin/*)
│   ├── static/               # Aset statis
│   ├── tests/                # Unit & E2E tests frontend
│   └── package.json
├── backend/                  # Rust API Server (Axum + Turso/libSQL)
│   ├── src/
│   │   ├── features/         # Modul domain (accounts, attempts, auth, exams, monitoring, settings)
│   │   ├── storage/          # Koneksi & migrasi database (Turso/SQLite)
│   │   ├── rate_limit/       # Rate limiter terdistribusi
│   │   ├── audit/            # Audit trail
│   │   ├── router.rs         # Komposisi router API & static SPA fallback
│   │   └── lib.rs
│   ├── migrations/           # Skema SQL & migrasi
│   └── tests/                # Integration & unit tests Rust
├── docs/                     # Dokumentasi arsitektur, kontrak API, & business logic
└── scripts/                  # Skrip utilitas, benchmark, & migrasi data
```

---

## Quickstart

### Frontend (`frontend/`)
```bash
cd frontend
bun install        # atau npm install
bun run dev        # jalankan dev server
bun test           # jalankan unit test
```

### Backend (`backend/`)
```bash
cd backend
cargo test         # jalankan test suite Rust
cargo run          # jalankan API server
```

---

## Dokumentasi Lengkap
- [Buku Panduan Teknis & Business Logic](docs/handbook/index.md) — Panduan terstruktur per bab (Arsitektur Monorepo, Siklus Ujian & Proctoring, Monitoring, Keamanan).
- [Arsitektur & Business Logic (Ringkasan)](docs/architecture.md) — Ringkasan satu halaman alur bisnis & arsitektur.
- [Struktur Knowledge & Specs](docs/knowledge/index.md) — Indeks dokumentasi teknis, konvensi penamaan, CI/CD, dan setup.
- [API Inventory](docs/contracts/api-inventory.md) — Daftar lengkap endpoint API.
