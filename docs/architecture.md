# Arsitektur ExamShield

## Alur request

Request berjalan melalui batas berikut:

```text
browser -> SvelteKit route -> src/lib/server -> src/lib/server/db
```

Route SvelteKit menerima request HTTP, memanggil modul server yang sesuai, lalu mengembalikan halaman SSR atau respons API. Modul domain di `src/lib/server` menerapkan aturan aplikasi dan mengakses database melalui selector serta driver di `src/lib/server/db`. Browser tidak mengakses database secara langsung.

## Batas modul

- **Client API**: `src/lib/api/client.js` menjadi jalur bersama untuk request API dari UI. `src/lib/client/csv.js` menangani pembuatan atau ekspor CSV di sisi client.
- **Batas HTTP server**: `src/lib/server/http.js` berisi pembacaan JSON, respons error, dan guard akses HTTP. `src/lib/server/errors.js` mendefinisikan bentuk error aplikasi.
- **Domain**: `accounts.js`, `attempts.js`, `store.js`, `violations.js`, `teacher-dashboard.js`, `auth.js`, `request.js`, `lock-code.js`, dan `rate-limit.js` menangani aturan akun, ujian, attempt, pelanggaran, dashboard guru, autentikasi, request, kode kunci layar, dan pembatasan laju.
- **Database**: `db/index.js` memilih driver. `db/file.js` menyimpan data pada JSON lokal, `db/firestore.js` memakai Firestore, dan `db/seed.js` mengisi data awal. Semua query daftar wajib dibatasi: dashboard memakai sesi aktif plus perubahan 24 jam terakhir, sedangkan halaman pelanggaran memakai log terbaru dengan limit.

## Aturan dependensi

- Handler route harus tipis: validasi dan orkestrasi HTTP berada di route, sedangkan aturan aplikasi berada di modul domain.
- Modul domain tidak mengimpor komponen Svelte.
- UI memakai client API bersama, bukan menggandakan logika `fetch` dan penanganan error di setiap halaman.
- Guard guru dan superadmin hanya hidup di `src/lib/server/http.js`.
- Error domain menggunakan `AppError` atau `AttemptError` dari `src/lib/server/errors.js`.

## Driver database dan contract test

Driver file JSON adalah fallback untuk development dan test ketika Firestore tidak digunakan. Driver Firestore dipilih melalui konfigurasi aplikasi dan mengakses Firestore dari server.

Jalankan contract test driver file dengan salah satu runtime berikut:

```bash
bun test tests/db-contract.test.js
node --test tests/db-contract.test.js
```

Contract test memastikan operasi akun, ujian, attempt, pengaturan, persistensi, pembaruan, dan penghapusan tetap memenuhi kontrak database.

## Batas yang disengaja

Deteksi anti-cheat di browser dan state sesi server adalah dua tanggung jawab yang terpisah. Browser mengirim sinyal atau peristiwa, sedangkan server menyimpan dan menentukan state attempt serta pelanggaran.

Route memiliki tanggung jawab HTTP seperti membaca input, memilih status, dan membentuk respons. Modul domain memiliki tanggung jawab aturan bisnis. Pemisahan ini disengaja agar aturan dapat diuji tanpa bergantung pada komponen Svelte atau detail transport HTTP.
