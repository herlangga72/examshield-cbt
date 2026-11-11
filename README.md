# ExamShield CBT (SvelteKit + SSR)

Versi SvelteKit dari portal CBT `CBT SMK Harapan.html`, dengan **server-side rendering (SSR)** dan URL Google Form yang disimpan di `.env` (server-only), bukan di dalam kode atau HTML.

## Fitur

- SSR penuh: halaman, header, form login siswa, dan data ujian dirender di server.
- URL Google Form hanya ada di server. URL baru dikirim ke browser setelah siswa memasukkan PIN ujian yang benar.
- Jadwal ujian dan log pelanggaran disimpan di server (`data/store.json`), bukan `localStorage`, sehingga semua perangkat melihat data yang sama.
- Login guru divalidasi di server dengan cookie sesi bertanda tangan (HMAC), bukan kredensial hardcoded di browser.
- PIN keluar ujian / buka lockdown divalidasi di server.
- Webhook Google Sheets dikirim dari server, sehingga bebas masalah CORS.
- Fitur anti-cheat tetap dipertahankan: fullscreen, keyboard lock, deteksi pindah tab, lockdown overlay, dan pencatatan pelanggaran.
- Timer ujian, rekap pelanggaran, dan ekspor CSV.

## Menjalankan

```bash
npm install
cp .env.example .env
# edit .env, isi GOOGLE_FORM_URL dan kredensial
npm run dev
```

Buka `http://localhost:5173`.

Build produksi:

```bash
npm run build
npm start
```

`npm start` menjalankan `node --env-file-if-exists=.env build` (Node 22.9+). Di server produksi, pastikan variabel `.env` tersedia sebagai environment variable.

## Konfigurasi `.env`

| Variable | Wajib | Keterangan |
| --- | --- | --- |
| `GOOGLE_FORM_URL` | Ya | URL Google Form soal. Hanya dibaca di server. |
| `DEFAULT_EXAM_PIN` | Tidak | PIN ujian bawaan (default `1234`). |
| `TEACHER_USERNAME` | Tidak | Username panel guru (default `guru`). |
| `TEACHER_PASSWORD` | Tidak | Password panel guru (default `Guru123`). |
| `EXIT_PIN` | Tidak | PIN guru untuk keluar ujian / buka lockdown (default `Guru123`). |
| `SESSION_SECRET` | Disarankan | Secret untuk menandatangani cookie sesi guru. Ganti di produksi. |
| `GOOGLE_SHEETS_WEBHOOK_URL` | Tidak | URL Web App Google Apps Script untuk rekap pelanggaran. Bisa juga diisi dari panel guru. |
| `DATA_DIR` | Tidak | Lokasi penyimpanan JSON. Default `./data`. |

Ganti `.env` sebelum deploy, terutama `TEACHER_PASSWORD`, `EXIT_PIN`, dan `SESSION_SECRET`.

## Bagaimana URL Google Form disembunyikan

1. `.env` dibaca lewat `src/env.js` dan `$app/env/private` (modul server-only SvelteKit 3).
2. `+page.server.js` hanya mengirim data ujian publik (mapel, tanggal, durasi) ke browser. Tidak ada PIN maupun URL.
3. Saat siswa menekan **Masuk Ujian**, browser mengirim PIN ke `POST /api/exams/[id]/unlock`.
4. Server memvalidasi PIN, lalu mengembalikan URL Google Form.
5. URL tersebut baru dipakai sebagai `src` iframe di browser.

Catatan: URL tetap harus diketahui browser agar iframe bisa memuat form. Yang dihilangkan adalah URL yang hardcoded/terlihat di source dan HTML awal. Untuk benar-benar mencegah akses langsung, gunakan Google Form dengan pembatasan akses (misalnya hanya akun sekolah tertentu) atau proxy soal sendiri.

## Struktur penting

```
src/
  env.js                     definisi env server-only
  hooks.server.js            memuat status login guru ke locals
  lib/server/store.js        penyimpanan JSON jadwal + log
  lib/server/auth.js         login guru, cookie, PIN keluar
  lib/components/*.svelte    UI komponen
  routes/+page.server.js     load SSR (data ujian publik)
  routes/+page.svelte        halaman utama
  routes/api/exams/...       CRUD jadwal + endpoint unlock PIN
  routes/api/logs/...        pencatatan pelanggaran + webhook
  routes/api/login|logout    sesi guru
  routes/api/exit            verifikasi PIN keluar/lockdown
  routes/api/settings        pengaturan webhook
```

## Akun default

- Guru: `guru` / `Guru123`
- PIN ujian bawaan: `1234`
- PIN keluar / buka kunci: `Guru123`

Semua nilai di atas dapat diubah di `.env`.
