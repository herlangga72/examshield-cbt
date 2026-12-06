# Bab 2: Siklus Hidup Ujian & Proctoring

Bab ini membahas aturan bisnis inti saat siswa mengerjakan ujian, mulai dari masuk hingga selesai atau terkunci.

---

## 1. State Machine Attempt

```mermaid
stateDiagram-v2
    [*] --> active: Siswa mulai ujian (PIN valid)
    active --> locked: Pelanggaran proctoring / dikunci guru
    locked --> active: Unlock code 6-digit valid / dibuka guru
    active --> finished: Siswa submit / waktu habis (deadline)
    locked --> finished: Guru akhiri paksa / waktu habis
    finished --> [*]
```

### Aturan Setiap Status
1. **`active`**:
   - Backend menghitung `deadline = started_at + duration_minutes + extended_minutes`.
   - Jika siswa me-refresh browser, sesi dilanjutkan (*resume*) dengan `deadline` dari server (bukan timer lokal).
2. **`locked`**:
   - Terjadi otomatis jika pelanggaran melewati batas kebijakan, atau dikunci manual oleh guru.
   - `LockdownOverlay.svelte` menutupi layar ujian hingga dibuka kembali.
3. **`finished`**:
   - Bersifat final dan memiliki `ended_at`. Attempt yang sudah selesai tidak dapat di-resume atau di-unlock.

---

## 2. PIN Ujian & Unlock Code

- **PIN Ujian**: Jika ujian mewajibkan PIN, siswa harus memasukkannya melalui `EnterPinModal.svelte` sebelum attempt dibuat.
- **Unlock Code (6-Digit)**:
  - Terdiri dari 6 digit numerik.
  - Normalisasi input mentoleransi spasi atau tanda hubung (`-`), namun verifikasi hanya menerima kode yang persis cocok.
  - Rotasi kode oleh guru selalu menghasilkan kode baru yang berbeda dari kode sebelumnya.

---

## 3. Deteksi Proctoring (`proctoring.js`)

Event browser yang dipantau selama ujian berlangsung:
- `visibilitychange` (tab disembunyikan / pindah tab)
- `window.blur` (kehilangan fokus jendela)
- `fullscreenchange` (keluar dari mode layar penuh)

Setiap pelanggaran dikirim ke backend, dicatat di log pelanggaran, dan menaikkan *monitoring revision* agar langsung terlihat di dashboard guru.
