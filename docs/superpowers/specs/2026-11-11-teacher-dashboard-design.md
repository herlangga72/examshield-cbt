# Desain Dashboard Guru Operasional

Tanggal: 2026-11-11
Status: Disetujui dan diimplementasikan pada fase 1
Ruang lingkup: Fase 1 dari pendekatan bertahap D

## Masalah

Dashboard guru di `/teacher` saat ini hanya memuat empat kartu statistik, daftar sesi aktif, dan pelanggaran terbaru. Data dimuat sekali saat halaman dibuka. Guru tidak bisa melihat progres per ujian, siswa yang perlu perhatian, jadwal hari ini, atau tingkat penyelesaian tanpa berpindah halaman.

## Tujuan

Membuat `/teacher` menjadi ringkasan operasional ujian yang:

- diperbarui otomatis tanpa reload manual,
- menunjukkan kondisi ujian saat ini,
- memprioritaskan siswa yang perlu ditindaklanjuti,
- tetap ringan di server dan nyaman di ponsel,
- tidak menambah penulisan database baru.

## Non-tujuan

Fase 1 tidak mencakup:

- grafik tren pelanggaran tujuh hari,
- laporan per mapel yang bisa diekspor,
- pengumuman ke siswa,
- tambah waktu massal,
- kontrol mulai atau hentikan ujian dari dashboard,
- WebSocket atau server-sent events,
- perubahan pada timer atau aturan anti-cheat siswa.

Fitur tersebut masuk fase 2 dan fase 3.

## Sumber data

Semua data berasal dari yang sudah ada:

- `listTeacherAttempts()` untuk seluruh attempt,
- `listLogs()` untuk audit trail,
- `listTeacherExams()` untuk jadwal ujian.

Tidak ada koleksi, field, atau endpoint baru.

## Definisi

- **Hari ini**: tanggal kalender di zona waktu `Asia/Jakarta`, bukan UTC.
- **Sesi aktif**: attempt dengan status efektif `active`.
- **Waktu habis**: attempt dengan status efektif `expired` dan masih dalam jendela 12 jam agar guru bisa memperpanjang.
- **Selesai hari ini**: attempt `finished` yang `endedAt`-nya jatuh pada tanggal hari ini.
- **Pelanggaran hari ini**: log dengan `kind === 'violation'` dan `createdAt` pada tanggal hari ini.
- **Tingkat penyelesaian**: attempt yang dibuat hari ini dan sudah selesai, dibagi seluruh attempt yang dibuat hari ini. Jika penyebut nol, nilainya nol. Pembilang dan penyebut memakai himpunan attempt yang sama agar hasilnya tidak pernah melebihi 100 persen.
- **Siswa berisiko**: attempt aktif dengan salah satu kondisi:
  - `strikes >= 2`, atau
  - `violations >= 3`, atau
  - sisa waktu `<= 300` detik.

## Isi dashboard

### Kepala halaman

- Judul `Ringkasan Pengawasan`.
- Waktu pembaruan terakhir.
- Tombol `Muat Ulang`.
- Indikator kecil saat sedang memuat.

### Kartu statistik

Empat kartu:

1. Sesi Aktif
2. Selesai Hari Ini
3. Waktu Habis
4. Pelanggaran Hari Ini

Tingkat penyelesaian ditampilkan sebagai progress bar di bagian progres per ujian, bukan kartu terpisah.

### Perlu perhatian

Daftar maksimal delapan attempt berisiko, diurutkan berdasarkan tingkat keparahan:

1. jumlah strike,
2. jumlah pelanggaran,
3. sisa waktu paling sedikit.

Setiap baris menampilkan nama, NISN, mapel, strike, pelanggaran, dan sisa waktu. Tombol membuka `/teacher/monitoring`.

Jika tidak ada siswa berisiko, tampilkan keadaan kosong berwarna hijau.

### Progres per ujian

Untuk setiap ujian yang memiliki attempt atau dijadwalkan hari ini:

- nama mapel,
- tanggal dan jam,
- jumlah aktif, selesai, dan waktu habis,
- progress bar penyelesaian,
- persentase.

Ujian hari ini diurutkan berdasarkan jam mulai. Ujian lain dengan attempt aktif menyusul.

Attempt yang `examId`-nya tidak lagi cocok dengan ujian mana pun dikelompokkan berdasarkan `subject` dengan label `Mapel tidak ditemukan`. Attempt tersebut tetap dihitung di statistik dan daftar sesi aktif.

### Jadwal hari ini

Daftar ujian dengan `date` sama dengan hari ini, diurutkan berdasarkan `startTime`. Status dihitung dari jam server:

- `Belum mulai`
- `Berlangsung`
- `Selesai`

Jika tidak ada ujian, tampilkan keadaan kosong.

### Sesi aktif

Maksimal delapan attempt aktif. Setiap baris menampilkan:

- nama siswa,
- mapel,
- NISN,
- countdown yang berjalan di browser,
- jumlah pelanggaran.

Countdown memakai `deadline` dan offset jam server, bukan `remainingSeconds` statis.

### Aktivitas terbaru

Sepuluh log terbaru, urut dari yang paling baru. Setiap baris menampilkan nama, jenis aktivitas, mapel, dan waktu. Tautan menuju `/teacher/violations`.

### Aksi cepat

- Kelola Jadwal Ujian
- Buka Pengawasan
- Lihat Pelanggaran

## Perilaku pembaruan

- Refresh otomatis setiap 15 detik saat halaman terlihat.
- Saat halaman tersembunyi, interval menjadi 60 detik.
- Jitter plus minus 20 persen untuk mencegah semua guru memuat bersamaan.
- Backoff 30 detik setelah kegagalan.
- Refresh langsung sekali ketika halaman kembali terlihat.
- Tidak ada refresh ganda saat request sebelumnya masih berjalan.
- Refresh manual selalu tersedia.
- Jika refresh gagal, data lama tetap ditampilkan dan muncul pesan kesalahan kecil.

Implementasi memakai `invalidateAll()` dari SvelteKit. Ini menjalankan ulang `+page.server.js` dan menjaga satu sumber data.

## Zona waktu

Tambahkan helper murni `src/lib/portal-time.js`:

- `PORTAL_TIME_ZONE = 'Asia/Jakarta'`
- `todayISO(now)` mengembalikan `YYYY-MM-DD` di zona waktu portal.
- `dateTimeInPortal(date, time)` mengembalikan epoch milliseconds untuk kombinasi tanggal dan jam portal.

Helper ini dipakai dashboard dan nilai awal tanggal pada halaman jadwal ujian. Perubahan ini memperbaiki kasus dini hari WIB yang sebelumnya bisa terbaca sebagai tanggal UTC kemarin.

## Arsitektur

### `src/lib/server/teacher-dashboard.js`

Modul agregasi murni:

```js
buildTeacherDashboard({ attempts, logs, exams, now })
```

Mengembalikan:

```js
{
  stats: {
    activeCount,
    finishedToday,
    expiredCount,
    violationsToday,
    completionRate
  },
  attentionAttempts,
  examProgress,
  todayExams,
  activeAttempts,
  recentLogs,
  serverNow
}
```

Modul ini tidak mengakses database dan tidak bergantung pada SvelteKit. Semua perhitungan dapat diuji dengan data contoh.

### `src/routes/teacher/+page.server.js`

- Memuat attempt, log, dan ujian secara paralel.
- Memanggil `buildTeacherDashboard`.
- Mengembalikan hasil agregasi, `serverNow`, dan `today`.

### `src/routes/teacher/+page.svelte`

- Hanya menampilkan data.
- Menjalankan timer countdown satu detik.
- Menjalankan refresh berkala.
- Tidak menghitung ulang statistik di browser.

### `src/lib/polling.js`

Tambahkan konfigurasi:

- `dashboardActiveMs: 15000`
- `dashboardHiddenMs: 60000`

Tidak mengubah interval heartbeat siswa atau monitoring guru.

## Keamanan

- Halaman tetap dilindungi layout guru yang sudah ada.
- Data hanya untuk guru dan superadmin.
- Tidak ada data sensitif baru yang dikirim ke browser.
- Tidak ada aksi destruktif langsung dari dashboard.

## Penanganan kesalahan

- Gagal memuat data awal: halaman menampilkan pesan dari SvelteKit.
- Gagal refresh: data lama dipertahankan, timestamp terakhir tidak berubah, pesan kesalahan muncul.
- Data kosong: setiap bagian memiliki keadaan kosong yang jelas.
- Ujian tanpa attempt tetap muncul di jadwal hari ini.
- Attempt tanpa ujian yang cocok tetap dihitung di statistik dan tampil di sesi aktif.

## Pengujian

Unit test baru untuk `teacher-dashboard.js`:

- hitungan aktif, selesai hari ini, waktu habis, dan pelanggaran hari ini,
- tingkat penyelesaian dengan penyebut nol,
- ambang siswa berisiko,
- urutan siswa berisiko,
- pengelompokan progres per ujian,
- status jadwal belum mulai, berlangsung, dan selesai,
- attempt tanpa ujian yang cocok,
- batas maksimal daftar.

Unit test untuk `portal-time.js`:

- tanggal WIB saat UTC masih hari sebelumnya,
- konversi tanggal dan jam portal ke epoch.

Verifikasi integrasi:

- `npm run check` nol error,
- seluruh unit test lulus,
- `npm run build` lulus,
- E2E guru membuka dashboard, melihat statistik, daftar berisiko, progres, jadwal, dan aktivitas,
- E2E memastikan refresh otomatis memperbarui data,
- E2E memastikan dashboard tidak overflow pada 390x844 dan 360x640.

## Rencana rilis

1. Fase 1: dashboard operasional pada spec ini.
2. Fase 2: analitik dan laporan.
3. Fase 3: kendali ujian dan komunikasi.

Fase 2 dan 3 memerlukan spec terpisah.
