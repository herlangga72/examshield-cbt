# Bab 4: Keamanan & Operasional

Bab ini merangkum mekanisme keamanan dan keandalan operasional di ExamShield CBT.

---

## 1. Autentikasi & Password
- Seluruh password akun (Admin, Guru, Siswa) di-hash menggunakan **Argon2id**.
- Autentikasi menggunakan cookie sesi yang dilindungi token **CSRF** untuk setiap request mutasi (`POST`, `PUT`, `PATCH`, `DELETE`).

---

## 2. Persistent Rate Limiting (`backend/src/rate_limit/`)
- Batas percobaan (*rate limit*) disimpan secara persisten di database (`0002_rate_limits.sql`).
- Melindungi endpoint sensitif seperti login, validasi PIN ujian, dan verifikasi *unlock code* dari serangan *brute-force*.

---

## 3. Audit Trail & Webhook
- **Audit Trail (`backend/src/audit/`)**: Perubahan penting (seperti update pengaturan portal atau manajemen akun) dicatat ke log audit.
- **Webhook (`backend/src/webhook.rs`)**: Mengirimkan notifikasi kejadian penting ke URL eksternal yang dikonfigurasi pada `settings`.
