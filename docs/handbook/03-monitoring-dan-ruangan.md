# Bab 3: Monitoring Guru & Manajemen Ruangan

Bab ini menjelaskan bagaimana dashboard guru memantau peserta ujian secara efisien tanpa membebani server.

---

## 1. Manajemen Ruangan (`exam-rooms.js`)

- **Normalisasi**: Nomor ruangan hanya mengambil digit angka dan menghapus *leading zeros* (contoh: `"01"` → `"1"`).
- **Daftar Ruangan Default**: Sistem selalu menampilkan **Ruangan 1 sampai 6**, ditambah ruangan ekstra yang terdeteksi dari attempt aktif.
- **Filter**: Guru dapat memfilter berdasarkan `all`, `unassigned`, atau nomor ruangan tertentu.

---

## 2. Polling Adaptif (`polling.js`)

Untuk menghindari lonjakan beban (*thundering herd*) saat ratusan siswa atau banyak guru membuka dashboard bersamaan:
- **Student**: interval *foreground* dasar **8 detik** dengan *jitter* **±20%**.
- **Teacher**: interval *foreground* dasar **30 detik** dengan *jitter* **±20%**.
- **Tab Tersembunyi (*hidden*)**: interval diperlambat otomatis ketika tab browser tidak aktif.

---

## 3. Revision Feed (`revision-feed.js`)

Dashboard guru menggunakan mekanisme *cursor/revision*. Saat melakukan polling, frontend hanya meminta perubahan (*delta*) sejak revisi terakhir, bukan memuat ulang seluruh daftar attempt.

---

## 4. Export CSV Aman (`utils/csv.js`)

Seluruh data yang di-export ke CSV dinetralkan dari prefiks formula spreadsheet (`=`, `+`, `-`, `@`) untuk mencegah serangan *CSV Formula Injection*.
