# ExamShield CBT (SvelteKit + SSR + Firestore)

Portal CBT dengan SvelteKit SSR, Firebase/Firestore, multi akun guru, password Argon2id, dan dashboard superadmin untuk mengatur password serta URL Google Form global.

## Fitur

- SSR penuh: halaman, login siswa, login guru, dan dashboard admin dirender di server.
- Multi akun guru dan superadmin. Password disimpan sebagai hash **Argon2id**, bukan plaintext.
- Sesi login memakai cookie bertanda tangan HMAC dan divalidasi ulang ke database pada setiap request. Menonaktifkan atau menghapus akun langsung memutus sesinya.
- Dashboard superadmin di `/admin`:
  - tambah akun guru atau superadmin,
  - ubah password akun mana pun,
  - aktifkan/nonaktifkan akun,
  - ubah role,
  - hapus akun,
  - ubah URL Google Form global.
- URL Google Form global disimpan di database dan bisa diubah kapan saja tanpa restart.
- PIN ujian bisa diacak per ujian lewat tombol **Acak PIN**, atau sekaligus lewat **Acak Semua PIN** di ruang kerja guru.
- URL form baru dikirim ke browser setelah PIN ujian benar. HTML SSR tidak memuat URL maupun PIN.
- Ruang kerja guru di `/teacher` berupa halaman penuh, bukan popup: ringkasan, jadwal ujian, pengawasan langsung, rekap pelanggaran dengan filter/ekspor CSV, dan pengaturan.
- Sesi ujian dikelola server. Satu siswa hanya bisa aktif di satu perangkat, batas waktu memakai jam server, dan memuat ulang halaman tercatat sebagai pelanggaran.
- State halaman siswa memakai fase eksplisit `login -> select -> running -> locked -> ended`, sehingga kombinasi seperti "selesai tetapi masih berjalan" tidak bisa terjadi.
- Jadwal ujian, sesi ujian, log pelanggaran, akun, dan pengaturan disimpan di Firestore. Untuk development tanpa Firebase, tersedia fallback JSON lokal.
- Webhook Google Sheets dikirim dari server, jadi tidak terkena CORS.
- Anti-cheat ramah HP: deteksi pindah aplikasi/tab, tombol Back, dan keluar halaman. Layar penuh, blur, dan pintasan hanya memberi peringatan, bukan langsung mengunci. Timer berjalan dari deadline absolut sehingga tidak tertambah saat aplikasi di-background.
- Setiap sesi siswa punya **kode kunci 6 digit** sendiri. Guru bisa membuka kunci langsung dari halaman **Pengawasan**, atau mengganti kode tanpa membuka kunci. Kode otomatis berganti setiap kali kunci dibuka.
- Endpoint login, PIN ujian, kode kunci, dan PIN keluar dibatasi laju (rate limit) untuk mencegah tebak PIN/password.
- Tampilan dioptimalkan untuk HP: header ringkas, tombol minimal 44px, kartu jadwal/rekap di ruang kerja guru, tinggi layar memakai `100dvh`, dan input 16px agar iOS tidak auto-zoom.
- Layout ujian memakai rantai flex-height eksplisit, sehingga iframe Google Form mengisi sisa tinggi layar di HP maupun laptop.

## Menjalankan

Butuh Node.js 22 atau lebih baru.

```bash
npm install
cp .env.example .env
# edit .env
npm run dev
```

Buka `http://localhost:5173`.

- Portal siswa: `http://localhost:5173/`
- Ruang kerja guru: `http://localhost:5173/teacher`
- Dashboard superadmin: `http://localhost:5173/admin`

Build produksi dengan Node:

```bash
npm run build
npm start
```

`npm start` menjalankan `node --env-file-if-exists=.env build`.

Build satu binary Bun:

```bash
bun install --frozen-lockfile
bun run build:binary
./examshield
```

Binary `examshield` sudah memuat server SvelteKit dan seluruh aset client. Di production, password memakai `Bun.password` (Argon2id). Node tetap memakai paket `argon2` untuk development dan test.

Untuk image produksi, Dockerfile memakai binary AOT yang di-trim:

```bash
bun run build:binary:aot
```

Perintah ini membutuhkan Bun canary yang mendukung `Bun.build` dengan `compile.aot` dan `compile.trim`. Hasilnya sekitar 66 MB, dan image scratch final sekitar 71 MB. Build binary biasa tetap tersedia lewat `bun run build:binary` untuk development dan smoke test Node.

## Arsitektur

Peta batas modul lengkap tersedia di [`docs/architecture.md`](docs/architecture.md).

- Browser memanggil SvelteKit route, lalu route meneruskan pekerjaan ke `src/lib/server` dan database.
- UI memakai client API bersama, bukan menggandakan `fetch` dan penanganan error.
- Route menangani HTTP secara tipis, sedangkan modul domain menangani aturan aplikasi.
- Database dipilih melalui `src/lib/server/db/index.js`, dengan driver JSON lokal atau Firestore.

## Tes

```bash
bun run check
bun test
bun run test:e2e
```

Untuk coverage runtime Node, jalankan `node --test tests/*.test.js`.

## Akun awal

Dibuat otomatis **hanya saat database pertama kali di-seed**:

| Akun | Username | Password |
| --- | --- | --- |
| Superadmin | `superadmin` | `SuperAdmin123` |
| Guru | `guru` | `Guru123` |
| PIN ujian default | - | `1234` |
| PIN keluar ujian | - | `Guru123` |
| Kode kunci layar | - | 6 digit, dibuat per siswa |

Setelah database terisi, nilai akun di `.env` tidak lagi menimpa database. Ubah password lewat `/admin`.

## Konfigurasi `.env`

| Variable | Wajib | Keterangan |
| --- | --- | --- |
| `GOOGLE_FORM_URL` | Tidak | URL awal Google Form global. Bisa diganti dari `/admin`. |
| `DEFAULT_EXAM_PIN` | Tidak | PIN ujian bawaan. |
| `TEACHER_USERNAME` / `TEACHER_PASSWORD` | Tidak | Akun guru awal saat seed pertama. |
| `SUPERADMIN_USERNAME` / `SUPERADMIN_PASSWORD` | Tidak | Akun superadmin awal saat seed pertama. |
| `EXIT_PIN` | Tidak | PIN guru untuk keluar ujian. Kode buka lockdown dibuat per sesi. |
| `SESSION_SECRET` | Disarankan | Secret HMAC untuk cookie sesi. Wajib diganti di produksi. |
| `GOOGLE_SHEETS_WEBHOOK_URL` | Tidak | URL Apps Script untuk rekap pelanggaran. |
| `DATA_DRIVER` | Tidak | `file` atau `firestore`. Kosong = deteksi otomatis. |
| `FIREBASE_PROJECT_ID` | Ya untuk Firestore | Project ID Firebase. |
| `FIREBASE_SERVICE_ACCOUNT_PATH` | Salah satu | Path ke file service account JSON. |
| `FIREBASE_SERVICE_ACCOUNT` | Salah satu | Isi JSON service account dalam satu baris. |
| `FIREBASE_SERVICE_ACCOUNT_BASE64` | Salah satu | JSON service account yang di-encode base64. |
| `GOOGLE_APPLICATION_CREDENTIALS` | Alternatif | Application Default Credentials. |
| `DATA_DIR` | Tidak | Lokasi fallback JSON. Default `./data`. |

## Menghubungkan Firebase / Firestore

1. Buat project Firebase dan aktifkan **Firestore Database**.
2. Buat service account di Firebase Console, lalu unduh file JSON.
3. Isi `.env`:

```bash
DATA_DRIVER=firestore
FIREBASE_PROJECT_ID=project-id-anda
FIREBASE_SERVICE_ACCOUNT_PATH=/path/absolut/serviceAccount.json
```

Alternatif tanpa file:

```bash
FIREBASE_SERVICE_ACCOUNT_BASE64=$(base64 -w0 serviceAccount.json)
```

4. Deploy aturan Firestore:

```bash
npm_config_engine_strict=false npx firebase-tools deploy --only firestore:rules
```

`firestore.rules` menolak semua akses langsung dari browser. Aplikasi hanya mengakses Firestore lewat Admin SDK di server, sehingga service account tidak boleh bocor ke client.

5. Jalankan aplikasi. Koleksi berikut dibuat otomatis:

```
accounts/{accountId}
exams/{examId}
logs/{logId}
attempts/{attemptId}
settings/portal
```

Jika `DATA_DRIVER` dikosongkan, aplikasi otomatis memakai Firestore bila ada salah satu kredensial Firebase/ADC.

### Test dengan emulator

```bash
npm run db:emulator
```

Di terminal lain:

```bash
DATA_DRIVER=firestore \
FIREBASE_PROJECT_ID=demo-examshield \
FIRESTORE_EMULATOR_HOST=127.0.0.1:8080 \
npm run dev
```

Emulator memakai project demo `demo-examshield` dan tidak membutuhkan kredensial.

## Cara kerja URL Google Form

1. URL global disimpan di `settings/portal.googleFormUrl` (Firestore) atau `data/store.json` (mode file).
2. `+page.server.js` hanya mengirim data ujian publik. Tidak ada URL atau PIN.
3. Siswa memasukkan PIN lewat `POST /api/exams/[id]/unlock`.
4. Server memvalidasi PIN, lalu mengembalikan URL efektif: URL khusus ujian, atau URL global.
5. URL baru dipakai sebagai `src` iframe di browser.

Catatan: browser tetap perlu mengetahui URL agar iframe bisa memuat form. Untuk proteksi lebih ketat, gunakan pembatasan akses Google Form atau proxy soal sendiri.

## Anti-cheat (mobile-first)

Logika deteksi ada di `src/lib/proctoring.js` dan sengaja dibuat longgar untuk
perangkat siswa. Sinyal yang dihitung sebagai pelanggaran hanya:

- **Pindah aplikasi/tab**: `document.hidden` lebih dari 1,2 detik.
- **Menekan tombol Back**: ditahan dengan history guard dan dicatat sebagai pelanggaran.
- **Keluar halaman/tutup tab**: dicatat lewat `sendBeacon` saat `pagehide`.

Ambang batas:

| Kondisi | Tindakan |
| --- | --- |
| Hidden < 1,2 detik | Diabaikan (dering, keyboard, dialog izin) |
| Hidden 1,2-6 detik | 1 pelanggaran + peringatan |
| Hidden >= 6 detik | Langsung lockdown |
| 3 pelanggaran | Lockdown, buka dengan kode siswa atau tombol guru |
| Back ditekan | 1 pelanggaran + peringatan, tetap di halaman ujian |

Yang **tidak** mengunci layar: kehilangan fullscreen, `window.blur`, membuka
keyboard, dan pintasan DevTools (hanya diblokir/diperingatkan). Timer memakai
deadline absolut (`Date.now()`), jadi waktu tetap akurat walau browser
men-throttle `setInterval` saat aplikasi di background.

Ambang batas dipakai bersama oleh browser dan server lewat `EXAM_POLICY` di
`src/lib/exam-policy.js`. Ubah di sana agar strike di browser dan server tetap
konsisten.

## Keamanan sesi ujian

- `POST /api/exams/[id]/unlock` memvalidasi PIN dengan perbandingan timing-safe, lalu membuat sesi ujian di server.
- Sesi terikat ke `clientId` perangkat. Perangkat lain dengan NISN yang sama ditolak (`409 other-device`) dan dicatat sebagai pelanggaran.
- `POST /api/attempts/[id]/resume` memulihkan sesi setelah reload tanpa menambah waktu; reload setelah masa tenggang dicatat sebagai pelanggaran.
- `POST /api/attempts/[id]/heartbeat` dipanggil halaman ujian setiap 5 detik. Jika guru mengakhiri sesi, membuka kunci, atau waktu habis, layar siswa langsung menyesuaikan tanpa perlu reload.
- `POST /api/attempts/[id]/violations` adalah satu-satunya jalur penulisan pelanggaran siswa. Server yang menentukan jumlah pelanggaran dan strike, bukan browser.
- `POST /api/attempts/[id]/unlock` memerlukan kode kunci sesi dan langsung menggantinya. `/exit` memerlukan PIN keluar.
- `POST /api/attempts/[id]/teacher-unlock` dan `/unlock-code` hanya untuk guru yang login. Keduanya mengganti kode kunci; `teacher-unlock` juga mereset strike dan menutup overlay siswa lewat heartbeat.
- `GET /api/logs` dan `GET /api/attempts` hanya untuk guru. `POST /api/logs` sudah dihapus agar siswa tidak bisa memalsukan rekap.

Saat waktu habis, sesi ditandai `expired`, layar ujian diblokir, dan siswa
mendapat tombol untuk membuka Google Form di tab baru agar jawaban terakhir
tetap bisa dikirim. Sesi `expired` tidak bisa dilanjutkan lewat reload, tetapi
tidak menghalangi siswa memulai mata pelajaran lain. Saat guru menekan
**Akhiri Sesi**, layar siswa yang masih terbuka langsung menampilkan
pemberitahuan bahwa sesi dihentikan oleh guru.

Guru dapat menambah waktu dari halaman **Pengawasan** lewat tombol **Tambah
Waktu**. Tambahan waktu wajib disertai alasan, dibatasi 1-120 menit, dan
tercatat di rekap dengan kategori **Tambah Waktu**. Siswa yang masih
mengerjakan akan menerima waktu baru lewat heartbeat. Sesi yang sudah
`expired` akan aktif kembali jika guru menambah waktu, sehingga siswa bisa
masuk lagi dengan PIN ujian.

## State dan maintainability

- Fase sesi siswa didefinisikan di `src/lib/session-phase.js`. Perpindahan fase divalidasi dengan `canTransition`, dan fase turunan (`step`, `lockdown`, `ended`) dihitung dari satu sumber kebenaran.
- `npm run check` menjalankan `svelte-check` lalu `scripts/check-globals.mjs`. Skrip ini menolak assignment ke variabel yang tidak dideklarasikan, sehingga tidak ada global implisit yang lolos.
- Tidak ada state modul global yang tidak disengaja. State server yang memang global (misalnya rate-limit buckets) dideklarasikan eksplisit di modulnya masing-masing.

Batasan web: screenshot, screen recording, dan aplikasi di split-screen tidak
dapat dideteksi dari browser.

## Deployment produksi (Firebase Hosting + Cloud Run)

Aplikasi ini memakai SSR dan API route, jadi tidak bisa hanya di-deploy sebagai
situs statis Firebase Hosting. Konfigurasi saat ini:

- Project Firebase: `examshield-cbt-2026`
- Hosting: <https://examshield-cbt-2026.web.app>
- Cloud Run: `examshield`, region `asia-southeast2` (Jakarta)
- Firestore: `asia-southeast2`
- Semua request Hosting di-rewrite ke Cloud Run lewat `firebase.json`.

Deploy ulang setelah ada perubahan:

```bash
./scripts/deploy-production.sh
```

Script membaca kredensial dari `.deploy-credentials.txt` (gitignored). Salin
contohnya lebih dulu:

```bash
cp .deploy-credentials.example.txt .deploy-credentials.txt
chmod 600 .deploy-credentials.txt
```

Nilai env produksi yang dipakai:

```
DATA_DRIVER=firestore
FIREBASE_PROJECT_ID=examshield-cbt-2026
GOOGLE_FORM_URL=...
SUPERADMIN_USERNAME=superadmin
SUPERADMIN_PASSWORD=...
TEACHER_USERNAME=guru
TEACHER_PASSWORD=...
EXIT_PIN=...
DEFAULT_EXAM_PIN=...
SESSION_SECRET=...
ORIGIN=https://examshield-cbt-2026.web.app
PROTOCOL_HEADER=x-forwarded-proto
HOST_HEADER=x-forwarded-host
```

Catatan penting:

- Cookie sesi harus bernama `__session` karena Firebase Hosting hanya meneruskan
  cookie itu ke Cloud Run. Nama cookie lain akan hilang di request GET.
- Respons `/api/**` diberi `Cache-Control: no-store` agar CDN Hosting tidak
  menyajikan respons terautentikasi ke pengguna lain.
- Segera ganti password superadmin/guru lewat `/admin`, lalu ganti nilai di
  `.deploy-credentials.txt` agar deploy berikutnya memakai nilai baru.
- URL Google Form bawaan masih placeholder. Ganti dari `/admin` setelah login.
- Jika memakai domain kustom, ubah `ORIGIN` di `scripts/deploy-production.sh`
  menjadi domain tersebut lalu deploy ulang.

## Auto-deploy dari GitHub ke Cloud Build

Repo GitHub: `herlangga72/examshield-cbt` (private).

Setiap push ke branch `master` memicu Cloud Build lewat GitHub webhook:

1. Cloud Build clone repo memakai deploy key read-only dari Secret Manager.
2. Quality gate menjalankan `bun install --frozen-lockfile`, `bun run check`, dan `bun test`.
3. Docker image AOT scratch dibangun dan di-push ke Artifact Registry.
4. Cloud Run dideploy ulang dengan image baru.
5. Firestore rules dan Firebase Hosting dideploy ulang.

Konfigurasi pipeline ada di `cloudbuild.yaml`. Nilai sensitif dibaca dari
Secret Manager:

```
session-secret
superadmin-password
teacher-password
exit-pin
default-exam-pin
google-form-url
github-deploy-key
```

`scripts/deploy-production.sh` menyinkronkan nilai dari
`.deploy-credentials.txt` ke Secret Manager sebelum deploy manual. Script yang
sama menjalankan `bun run check`, `bun test`, dan `node --test tests/*.test.js`
sebelum deploy.

GitHub Actions CI berjalan terpisah pada setiap push dan pull request:

- `quality`: check, Bun test, dan Node test.
- `e2e`: login dan alur siswa di Chromium.
- `docker`: build image produksi dan smoke test HTTP.

Cloud Build memakai `_BUN_IMAGE` yang dipin ke digest canary yang sama dengan
`BUN_IMAGE` di `Dockerfile`. Saat memperbarui canary, ubah kedua nilai tersebut,
jalankan quality gate, lalu deploy.

Trigger webhook menyimpan salinan `cloudbuild.yaml` saat dibuat. Setelah
mengubah `cloudbuild.yaml`, jalankan:

```bash
./scripts/update-cloudbuild-trigger.sh
```

## Struktur penting

```
firebase.json                  konfigurasi emulator Firestore + Hosting rewrite
firestore.rules                tolak akses langsung dari client
Dockerfile                     image scratch + binary Bun AOT untuk Cloud Run
cloudbuild.yaml                pipeline Cloud Build dari GitHub
scripts/deploy-production.sh   build + deploy Cloud Run, rules, dan Hosting
scripts/build-aot-binary.mjs   build binary AOT yang di-trim untuk Docker
scripts/build-bun-binary.mjs   build binary Bun biasa untuk development
docs/architecture.md            peta batas modul dan alur request
src/
  env.js                       definisi env server-only
  hooks.server.js              validasi sesi multi-akun per request
  lib/api/client.js            client API bersama untuk UI
  lib/server/http.js           batas HTTP dan guard server
  lib/server/errors.js         error aplikasi dan attempt
  lib/server/accounts.js       CRUD akun + validasi role/password
  lib/server/password.js       hash/verify Argon2id
  lib/server/auth.js           cookie sesi + PIN keluar
  lib/server/store.js          API data ujian/log/pengaturan
  lib/server/db/index.js       pemilih driver file/firestore
  lib/server/db/file.js        fallback JSON lokal + kontrak database
  lib/server/db/firestore.js   driver Firestore
  lib/components/*.svelte      UI portal
  routes/+page.server.js       load SSR portal
  routes/+page.svelte          portal siswa/guru
  routes/admin/                dashboard superadmin
  routes/api/exams/...         CRUD ujian + unlock PIN
  routes/api/logs/...          log pelanggaran + webhook
  routes/api/login|logout      sesi akun
  routes/api/exit              verifikasi PIN keluar/lockdown
  routes/api/admin/...         API akun dan pengaturan superadmin
```

## Keamanan

- Password hanya disimpan sebagai hash Argon2id (`memoryCost 19456`, `timeCost 2`, `parallelism 1`).
- Cookie sesi `httpOnly`, `sameSite=lax`, dan `secure` di produksi.
- Sesi selalu dicek ulang ke database, jadi akun nonaktif langsung kehilangan akses.
- Superadmin tidak dapat menghapus, menonaktifkan, atau menurunkan role akunnya sendiri.
- Minimal satu superadmin aktif harus selalu tersisa.
- Jangan commit `.env` atau file service account. Keduanya sudah diabaikan `.gitignore`.
- Portal siswa memblokir F12, Ctrl+Shift+I/J/C/K, Ctrl+Shift+Esc, Ctrl+Shift+Del,
  Ctrl+Shift+N/P/T, Ctrl+U, dan klik kanan sebagai upaya best-effort. Shortcut
  tingkat OS/browser dan shortcut di dalam iframe Google Form (cross-origin)
  tetap tidak dapat dicegah sepenuhnya oleh halaman web.
