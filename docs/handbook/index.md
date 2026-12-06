# Buku Panduan Teknis & Business Logic — ExamShield CBT

Selamat datang di buku panduan resmi **ExamShield CBT**. Dokumentasi ini disusun per bab agar mudah dipelajari oleh developer baru, maintainer, maupun tim operasional.

## Daftar Isi

1. **[Bab 1: Arsitektur Monorepo & Feature-Based](01-arsitektur-monorepo.md)**
   Struktur folder `frontend/` dan `backend/`, pemetaan fitur, serta prinsip pemisahan kode.
2. **[Bab 2: Siklus Hidup Ujian & Proctoring](02-siklus-ujian-dan-proctoring.md)**
   State machine *attempt* (`active`, `locked`, `finished`), validasi PIN, *unlock code* 6-digit, dan aturan deteksi pelanggaran.
3. **[Bab 3: Monitoring Guru & Manajemen Ruangan](03-monitoring-dan-ruangan.md)**
   Normalisasi ruangan, *polling* adaptif (±20% *jitter*), *revision feed* berbasis cursor, dan keamanan export CSV.
4. **[Bab 4: Keamanan & Operasional](04-keamanan-dan-operasional.md)**
   Argon2id, Session & CSRF, *persistent rate limiting*, *audit trail*, dan webhook.

---

> **Referensi Tambahan**:
> - [API Inventory](../contracts/api-inventory.md)
> - [Knowledge Index](../knowledge/index.md)
