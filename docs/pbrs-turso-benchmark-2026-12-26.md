# Laporan Benchmark PocketBase — `epkl4-pb` vs `pb-rs` vs `pbrs-turso`

**Tanggal eksekusi:** 26 Desember 2026  
**Sifat benchmark:** official-style, memakai skema dan skenario resmi PocketBase Benchmarks dengan runner eksternal Go  
**Acuan:** <https://ganigeorgiev.com/pocketbase/benchmarks> — repo `pocketbase/benchmarks`, commit `79e70da46735fef53e91af6313b7151858ee68f4`  
**Status:** selesai; seluruh data, runner, log, dan artefak sementara benchmark sudah dihapus

---

## 1. Ringkasan eksekutif

Benchmark dijalankan terhadap tiga binary PocketBase yang sudah ada:

| Target | Versi | Runtime/DB | Ringkasan hasil |
|---|---|---|---|
| `epkl4-pb` | `0.42.3` | Go | Tercepat untuk **create** dan **delete**; total peringkat ke-2 |
| `pb-rs` | `0.43.3` | Rust + SQLite | Menang di 5 skenario; total peringkat ke-3; 2 error cascade delete; ada bug semantik `type:each` |
| `pbrs-turso` | `0.43.3` | Rust + Turso | **Tercepat keseluruhan**; dominan di **search**; total peringkat ke-1 |

### Kesimpulan utama

Pada **82 skenario adil** (4 skenario `type:each` dikeluarkan karena target Rust tidak menegakkan semantik aturan):

| Target | Total waktu aktif skenario | Total request | RPS agregat | Error | Geomean waktu vs Go | Kemenangan skenario |
|---|---:|---:|---:|---:|---:|---:|
| **`pbrs-turso`** | **84,905s** | 210.750 | **2.482,2** | 0 | **0,6209×** | **51 / 82** |
| `epkl4-pb` (Go) | 87,888s | 210.750 | 2.397,9 | 0 | 1,0000× | 26 / 82 |
| `pb-rs` (SQLite) | 94,851s | 210.750 | 2.221,9 | 2 | 0,9412× | 5 / 82 |

- **`pbrs-turso` adalah target tercepat secara keseluruhan**: sekitar **3,4% lebih cepat dari Go** dan **10,5% lebih cepat dari pb-rs** berdasarkan total waktu aktif skenario.
- **Go lebih cepat untuk create dan delete**.
- **Auth terbelah:** Turso sedikit lebih cepat berdasarkan total waktu (5,261s → 4,852s), tetapi Go lebih cepat pada auth refresh dan menang geomean.
- **`pb-rs` sudah sangat kompetitif di search** dibanding Go, tetapi masih tertinggal dari Turso pada beban read/write konkurensi tinggi dan query berindeks.
- Empat skenario `type:each` **tidak dimasukkan** ke agregat adil karena `pb-rs` dan `pbrs-turso` mengembalikan seluruh 10.000 record, sedangkan Go menerapkan predikat dengan benar. Raw 86 skenario tetap disertakan di Bagian 6 untuk audit.
- `pb-rs` mengalami **2 error status 400** dari 100 request pada cascade delete `organizations`; dua organisasi dan turunannya tertinggal, lalu berhasil dihapus saat diulang berurutan.

---

## 2. Target yang diuji

| Target | File binary | Versi | Runtime/DB | SHA-256 |
|---|---|---|---|---|
| `epkl4-pb` | `~/lab/sch/epkl4-pb/be` | `0.42.3` | Go | `1b046021fd7c9d060ec1cb7d1bdcd00fcb16e998f246516ed87173f315dff0f9` |
| `pb-rs` | `~/lab/pb-rs/target/release/pocketbase` | `0.43.3` | Rust + SQLite | `742af845cf8a50eb41e32b8e4b693b1e60b557aa9c5399c19caeb5e73b1d711b` |
| `pbrs-turso` | `~/lab/pbrs-turso/target/release/pocketbase` | `0.43.3` | Rust + Turso | `03157114f90550e2fe2242999d5706bed40c3a350d587e206c49187a9e27893b` |

> Versi Go dan Rust berbeda (`0.42.3` vs `0.43.3`). Ini adalah perbandingan binary apa adanya, bukan perbandingan versi yang disamakan.

---

## 3. Metodologi

### 3.1 Acuan dan kebutuhan runner eksternal

- Situs benchmark resmi adalah SPA dan tidak menyediakan data mentah langsung; acuan yang dipakai adalah repository resmi `pocketbase/benchmarks` pada commit `79e70da46735fef53e91af6313b7151858ee68f4`.
- Tidak ada target yang merupakan aplikasi benchmark resmi (`main.go` dengan route `/go` dan `/js`), sehingga benchmark dijalankan oleh **runner Go eksternal**.
- Runner memakai:
  - skema koleksi resmi dari `schema.go`;
  - payload, jumlah iterasi, dan konkurensi resmi;
  - cooldown **2 detik** antar skenario;
  - validasi jumlah data setelah seeding;
  - pengosongan body respons dan pemanasan koneksi untuk mencegah artefak reset koneksi macOS (`kern.ipc.somaxconn=128`).

### 3.2 Lingkungan dan isolasi

- Host: macOS ARM64; ketiga target dijalankan **berurutan di host yang sama** melalui localhost.
- Setiap target memakai direktori `pb_data` baru yang terisolasi di bawah `/tmp`.
- Semua target dijalankan tanpa kode aplikasi tambahan; route custom `/go` dan `/js` tidak tersedia dan tidak diuji.
- Waktu aktif skenario adalah `Completed` per skenario. Cooldown, setup, pemanasan koneksi, import skema, dan validasi **tidak dihitung** dalam total waktu aktif.
- RPS skenario = `iterations / Completed`. RPS agregat = `total requests / total waktu aktif`.

### 3.3 Waktu eksekusi

| Target | Elapsed total runner | Skenario | Request | Total waktu aktif | Error |
|---|---:|---:|---:|---:|---:|
| `epkl4-pb` | 4m 28,068s | 86 | 211.150 | 88,093s | 0 |
| `pb-rs` | 4m 41,292s | 86 | 211.150 | 95,031s | 2 |
| `pbrs-turso` | 4m 26,308s | 86 | 211.150 | 85,039s | 0 |

> Elapsed total jauh lebih besar dari waktu aktif karena setiap skenario memiliki cooldown 2 detik, ditambah import skema, setup indeks, validasi, dan pemanasan koneksi.

### 3.4 Cakupan skenario

| Kategori | Jumlah dijalankan | Keterangan |
|---|---:|---|
| Create | 14 | Seluruh skenario create resmi |
| Auth | 4 | 2 auth-with-password + 2 auth-refresh |
| Search | 58 | Profil `core`: 2 `getOne` users + 14 skenario per koleksi posts (`10k`, `25k`, `50k`, `100k`) |
| Delete | 10 | 8 delete posts + cascade users + cascade organizations |
| Custom | 0 | Route `/go` dan `/js` tidak tersedia di binary target |
| **Total** | **86** | 211.150 request |

Search resmi memiliki 114 skenario; benchmark ini memakai subset `core` sebanyak **58 skenario** yang mencakup simple list, `skipTotal`, mixed read/write, expand, auth rule, indeks vs tanpa indeks, `:each`, dan nested relation lookup.

### 3.5 Data seed per target

Semua target divalidasi memiliki jumlah record yang sama sebelum/ketika validasi:

| Koleksi | Jumlah |
|---|---:|
| `organizations` | 100 |
| `permissions` | 50 |
| `users` | 500 |
| `posts10k` | 10.000 |
| `posts25k` | 25.000 |
| `posts50k` | 50.000 |
| `posts100k` | 100.000 |

### 3.6 Adaptasi benchmark

1. **Aturan create posts:** aturan resmi yang memakai `@request.body.public:isset = true` ditolak dengan `400` oleh kedua target Rust. Semua target memakai aturan ekuivalen `@request.auth.id != '' && @request.body.public != null` untuk field boolean `public` yang selalu dikirim `true`/`false`. Volume data tetap sama.
2. **Cascade delete:** skenario delete `users` dan `organizations` memakai token superuser sementara, bukan token user acak, karena token user menjadi tidak valid saat record user-nya sendiri terhapus. Aturan delete kedua skenario tetap publik (`""`).
3. **Pemanasan koneksi:** pool koneksi dipanaskan hingga 1.024 koneksi dalam ramp 32 koneksi; body respons selalu dikuras. Pemanasan tidak dihitung dalam waktu benchmark.
4. **Semantik `type:each`:** empat skenario `type:each` dikecualikan dari agregat adil; lihat Bagian 4.2.

---

## 4. Validasi, error, dan anomali

### 4.1 Validasi jumlah record

| Target | organizations | permissions | users | posts10k | posts25k | posts50k | posts100k | Status |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| `epkl4-pb` | 100 | 50 | 500 | 10.000 | 25.000 | 50.000 | 100.000 | OK |
| `pb-rs` | 100 | 50 | 500 | 10.000 | 25.000 | 50.000 | 100.000 | OK |
| `pbrs-turso` | 100 | 50 | 500 | 10.000 | 25.000 | 50.000 | 100.000 | OK |

### 4.2 Validasi semantik aturan `type:each`

Pemeriksaan aturan list `posts10k` (autentikasi user acak) menunjukkan perbedaan nyata:

| Aturan list | `epkl4-pb` (Go) | `pb-rs` | `pbrs-turso` | Catatan |
|---|---:|---:|---:|---|
| `type:each != 'c'` (match-all) | **5.656** | 10.000 | 10.000 | Rust mengembalikan semua record; predikat tidak ditegakkan |
| `type:each ?!= 'c'` (at-least-one) | **9.372** | 10.000 | 10.000 | Rust mengembalikan semua record; predikat tidak ditegakkan |

Karena data `type` diisi acak dari `a`/`b`/`c`/`d`, tidak mungkin seluruh 10.000 post lolos `type:each != 'c'`. Empat skenario search yang terdampak:

- `posts10k - multiple select :each (no index, match-all, skipTotal)`
- `posts25k - multiple select :each (no index, match-all, skipTotal)`
- `posts50k - multiple select :each (no index, match-all, skipTotal)`
- `posts100k - multiple select :each (no index, match-all, skipTotal)`

Keempatnya **dikeluarkan dari agregat adil 82 skenario**, tetapi tetap ditampilkan di tabel lengkap 86 skenario sebagai audit. Tanpa pengecualian ini, hasil Rust pada skenario tersebut tidak setara secara semantik dan tidak boleh dianggap kemenangan performa murni.

### 4.3 Validasi aturan relasional lain

| Pemeriksaan | Go | pb-rs | Turso | Interpretasi |
|---|---:|---:|---:|---|
| List publik | 10.000 | 10.000 | 10.000 | Sesuai |
| `@request.auth.id != ''` (auth) | 10.000 | 10.000 | 10.000 | Sesuai |
| `@request.auth.id != ''` (tanpa auth) | 0 | 0 | 0 | Sesuai |
| `author = @request.auth.id` | 24 | 17 | 16 | Berbeda karena distribusi data acak tiap target |
| `description ~ 'ipsum dolor'` | 10.000 | 10.000 | 10.000 | Sesuai |
| `author.organization.name != 'test'` | 10.000 | 10.000 | 10.000 | Sesuai |
| `author.permissions.active = true` | 1.333 | 1.554 | 1.097 | Berbeda karena relasi permission acak per target |
| `author.permissions.active ?= true` | 8.813 | 9.167 | 8.995 | Berbeda karena relasi permission acak per target |

> Validasi otomatis runner hanya mensyaratkan hasil non-kosong untuk sebagian aturan relasional; perbandingan angka eksak di atas dilakukan manual. Perbedaan pada aturan relasi `author.*` berasal dari data acak masing-masing target, bukan bukti mismatch semantik seperti `type:each`.

### 4.4 Error cascade delete pada `pb-rs`

- Skenario: `deleting 100 organizations - with cascade deleting all users and associated posts`.
- Hasil: **2 dari 100 request mengembalikan status 400**; 98 berhasil.
- Setelah skenario selesai, data yang tertinggal:

| Koleksi | Sisa |
|---|---:|
| `organizations` | 2 |
| `users` | 8 |
| `posts10k` | 173 |
| `posts25k` | 385 |
| `posts50k` | 792 |
| `posts100k` | 1.642 |
| **Total posts tertinggal** | **2.992** |

- Dua organisasi yang tersisa kemudian dihapus berurutan dan keduanya mengembalikan `204`.
- Artinya kegagalan kemungkinan besar bersifat **sementara/konkurensi** (misalnya kontensi lock/transaksi SQLite), bukan data rusak. Namun waktu delete `pb-rs` (`25,391s`) tidak sepenuhnya setara karena 2 request gagal dan sebagian pekerjaan cascade tidak selesai.

### 4.5 Ringkasan error

| Target | Error request | Extra error mixed read/write | Lokasi |
|---|---:|---:|---|
| `epkl4-pb` | 0 | 0 | — |
| `pb-rs` | 2 | 0 | Cascade delete organizations (2/100 status 400) |
| `pbrs-turso` | 0 | 0 | — |

---

## 5. Hasil agregat

### 5.1 Agregat adil — 82 skenario, 210.750 request

| Kategori | Skenario | Target | Waktu total | RPS agregat | Error | Geomean vs Go |
|---|---:|---|---:|---:|---:|---:|
| Create | 14 | `epkl4-pb` | **29,283s** | **6.339,8** | 0 | 1,0000× |
| | | `pb-rs` | 40,776s | 4.552,9 | 0 | 1,6615× |
| | | `pbrs-turso` | 33,148s | 5.600,6 | 0 | 1,2604× |
| Auth | 4 | `epkl4-pb` | 5,261s | 475,2 | 0 | 1,0000× |
| | | `pb-rs` | 4,894s | 510,8 | 0 | 1,2678× |
| | | `pbrs-turso` | **4,852s** | **515,3** | 0 | 1,0920× |
| Search | 54 | `epkl4-pb` | 24,870s | 868,5 | 0 | 1,0000× |
| | | `pb-rs` | 13,251s | 1.630,1 | 0 | 0,6998× |
| | | `pbrs-turso` | **6,743s** | **3.203,5** | 0 | **0,4147×** |
| Delete | 10 | `epkl4-pb` | **28,474s** | **35,1** | 0 | 1,0000× |
| | | `pb-rs` | 35,930s | 27,8 | 2 | 1,8682× |
| | | `pbrs-turso` | 40,162s | 24,9 | 0 | 1,6272× |
| **Total** | **82** | `epkl4-pb` | 87,888s | 2.397,9 | 0 | 1,0000× |
| | | `pb-rs` | 94,851s | 2.221,9 | 2 | 0,9412× |
| | | `pbrs-turso` | **84,905s** | **2.482,2** | **0** | **0,6209×** |

**Pemenang total per kategori (berdasarkan jumlah waktu):**

| Kategori | Pemenang total | Catatan |
|---|---|---|
| Create | **Go** | Go unggul di semua skenario create posts dan organisasi/permissions |
| Auth | **Turso** | Unggul tipis di total; Go unggul di auth refresh dan geomean |
| Search | **Turso** | Unggul besar; 49 dari 54 skenario search adil dimenangkan Turso |
| Delete | **Go** | Unggul di semua skenario delete; pb-rs punya 2 error |
| **Keseluruhan** | **Turso** | Total 84,905s dan geomean 0,6209× Go |

### 5.2 Raw 86 skenario (termasuk empat `type:each`)

| Kategori | Skenario | Target | Waktu total | RPS agregat | Error | Geomean vs Go |
|---|---:|---|---:|---:|---:|---:|
| Create | 14 | Go / pb-rs / Turso | 29,283s / 40,776s / 33,148s | 6.339,8 / 4.552,9 / 5.600,6 | 0 / 0 / 0 | 1,0000 / 1,6615 / 1,2604 |
| Auth | 4 | Go / pb-rs / Turso | 5,261s / 4,894s / 4,852s | 475,2 / 510,8 / 515,3 | 0 / 0 / 0 | 1,0000 / 1,2678 / 1,0920 |
| Search | 58 | Go / pb-rs / Turso | 25,075s / 13,430s / 6,877s | 877,4 / 1.638,1 / 3.199,1 | 0 / 0 / 0 | 1,0000 / 0,7106 / 0,4278 |
| Delete | 10 | Go / pb-rs / Turso | 28,474s / 35,930s / 40,162s | 35,1 / 27,8 / 24,9 | 0 / 2 / 0 | 1,0000 / 1,8682 / 1,6272 |
| **Total** | **86** | Go / pb-rs / Turso | **88,093s / 95,031s / 85,039s** | 2.396,9 / 2.221,9 / 2.483,0 | 0 / 2 / 0 | 1,0000 / 0,9380 / 0,6224 |

- Kemenangan skenario raw 86: **Go 26**, **pb-rs 5**, **Turso 55**.
- Kemenangan skenario adil 82: **Go 26**, **pb-rs 5**, **Turso 51**.
- Empat kemenangan yang dihapus dari hitungan adil semuanya adalah kemenangan Turso pada skenario `type:each` yang tidak valid secara semantik untuk Rust.

---

## 6. Tabel lengkap 86 skenario

Kolom waktu berisi format `waktu; RPS; jumlah error`. Tanda **Dikecualikan** berarti skenario tidak masuk agregat adil 82 karena mismatch semantik `type:each` pada target Rust. Semua angka di bawah adalah hasil raw sebelum pengecualian.

| # | Kategori | Koleksi | Skenario | Aturan | epkl4-pb (Go) | pb-rs (SQLite) | pbrs-turso (Turso) | Tercepat | Status |
|---:|---|---|---|---|---|---|---|---|---|
| 1 | create | `organizations` | Creating 50 organizations | — | 13,148ms; 3.803 rps; e=0 | 28,759ms; 1.739 rps; e=0 | 16,548ms; 3.022 rps; e=0 | Go | Valid |
| 2 | create | `organizations` | Creating 50 organizations | `@request.body.name != ''` | 14,651ms; 3.413 rps; e=0 | 24,235ms; 2.063 rps; e=0 | 18,126ms; 2.759 rps; e=0 | Go | Valid |
| 3 | create | `permissions` | Creating 25 permissions | — | 6,532ms; 3.827 rps; e=0 | 13,467ms; 1.856 rps; e=0 | 10,467ms; 2.388 rps; e=0 | Go | Valid |
| 4 | create | `permissions` | Creating 25 permissions | `@request.body.name != ''` | 7,139ms; 3.502 rps; e=0 | 17,557ms; 1.424 rps; e=0 | 17,123ms; 1.460 rps; e=0 | Go | Valid |
| 5 | create | `posts100k` | Creating 50000 posts100k | — | 4,238s; 11.798 rps; e=0 | 6,830s; 7.320 rps; e=0 | 5,114s; 9.776 rps; e=0 | Go | Valid |
| 6 | create | `posts100k` | Creating 50000 posts100k | `@request.auth.id != '' && @request.body.public != null` | 6,103s; 8.193 rps; e=0 | 9,829s; 5.087 rps; e=0 | 8,175s; 6.116 rps; e=0 | Go | Valid |
| 7 | create | `posts10k` | Creating 5000 posts10k | — | 398,769ms; 12.539 rps; e=0 | 757,585ms; 6.600 rps; e=0 | 481,417ms; 10.386 rps; e=0 | Go | Valid |
| 8 | create | `posts10k` | Creating 5000 posts10k | `@request.auth.id != '' && @request.body.public != null` | 541,700ms; 9.230 rps; e=0 | 1,147s; 4.358 rps; e=0 | 686,119ms; 7.287 rps; e=0 | Go | Valid |
| 9 | create | `posts25k` | Creating 12500 posts25k | — | 1,085s; 11.525 rps; e=0 | 1,739s; 7.187 rps; e=0 | 1,229s; 10.172 rps; e=0 | Go | Valid |
| 10 | create | `posts25k` | Creating 12500 posts25k | `@request.auth.id != '' && @request.body.public != null` | 1,545s; 8.091 rps; e=0 | 2,615s; 4.781 rps; e=0 | 1,880s; 6.649 rps; e=0 | Go | Valid |
| 11 | create | `posts50k` | Creating 25000 posts50k | — | 2,056s; 12.162 rps; e=0 | 3,438s; 7.271 rps; e=0 | 2,407s; 10.384 rps; e=0 | Go | Valid |
| 12 | create | `posts50k` | Creating 25000 posts50k | `@request.auth.id != '' && @request.body.public != null` | 2,845s; 8.787 rps; e=0 | 5,136s; 4.867 rps; e=0 | 3,896s; 6.417 rps; e=0 | Go | Valid |
| 13 | create | `users` | Creating 250 users | — | 5,196s; 48 rps; e=0 | 4,579s; 55 rps; e=0 | 4,620s; 54 rps; e=0 | pb-rs | Valid |
| 14 | create | `users` | Creating 250 users | `@request.body.email != '' && @request.body.permissions:length > 0` | 5,234s; 48 rps; e=0 | 4,621s; 54 rps; e=0 | 4,597s; 54 rps; e=0 | Turso | Valid |
| 15 | auth | `users` | users - auth refresh (high concurrency) | — | 69,551ms; 14.378 rps; e=0 | 121,812ms; 8.209 rps; e=0 | 89,218ms; 11.209 rps; e=0 | Go | Valid |
| 16 | auth | `users` | users - auth refresh (medium concurrency) | — | 90,288ms; 11.076 rps; e=0 | 163,116ms; 6.131 rps; e=0 | 120,941ms; 8.269 rps; e=0 | Go | Valid |
| 17 | auth | `users` | users auth with email/pass - high concurrency | — | 2,558s; 98 rps; e=0 | 2,306s; 108 rps; e=0 | 2,283s; 109 rps; e=0 | Turso | Valid |
| 18 | auth | `users` | users auth with email/pass - small concurrency | — | 2,543s; 98 rps; e=0 | 2,303s; 109 rps; e=0 | 2,358s; 106 rps; e=0 | pb-rs | Valid |
| 19 | search | `posts100k` | posts100k - author check (no index) | `author = @request.auth.id` | 1,762s; 57 rps; e=0 | 2,255s; 44 rps; e=0 | 817,064ms; 122 rps; e=0 | Turso | Valid |
| 20 | search | `posts100k` | posts100k - author check (with index and skipTotal) | `author = @request.auth.id` | 33,460ms; 2.989 rps; e=0 | 49,550ms; 2.018 rps; e=0 | 38,855ms; 2.574 rps; e=0 | Go | Valid |
| 21 | search | `posts100k` | posts100k - author check (with index) | `author = @request.auth.id` | 89,870ms; 1.113 rps; e=0 | 70,679ms; 1.415 rps; e=0 | 30,004ms; 3.333 rps; e=0 | Turso | Valid |
| 22 | search | `posts100k` | posts100k - expand author | — | 161,142ms; 621 rps; e=0 | 70,480ms; 1.419 rps; e=0 | 46,902ms; 2.132 rps; e=0 | Turso | Valid |
| 23 | search | `posts100k` | posts100k - loose large text search (no index) | `description ~ 'ipsum dolor'` | 1,750s; 57 rps; e=0 | 2,023s; 49 rps; e=0 | 858,941ms; 116 rps; e=0 | Turso | Valid |
| 24 | search | `posts100k` | posts100k - loose large text search (with index and skipTotal) | `description ~ 'ipsum dolor'` | 66,750ms; 1.498 rps; e=0 | 74,769ms; 1.337 rps; e=0 | 29,431ms; 3.398 rps; e=0 | Turso | Valid |
| 25 | search | `posts100k` | posts100k - mixed read and write (simpleA list with additional 300 concurrent random posts100k updates running in the background) | — | 1,327s; 754 rps; e=0 | 351,659ms; 2.844 rps; e=0 | 96,442ms; 10.369 rps; e=0 | Turso | Valid |
| 26 | search | `posts100k` | posts100k - multiple select :each (no index, match-all, skipTotal) | `type:each != 'c'` | 55,664ms; 1.797 rps; e=0 | 51,755ms; 1.932 rps; e=0 | 27,542ms; 3.631 rps; e=0 | Turso | **Dikecualikan** — mismatch `type:each` |
| 27 | search | `posts100k` | posts100k - nested multiple relations lookup (no indexes, match-all, skipTotal) | `author.permissions.active = true` | 194,647ms; 514 rps; e=0 | 76,992ms; 1.299 rps; e=0 | 39,066ms; 2.560 rps; e=0 | Turso | Valid |
| 28 | search | `posts100k` | posts100k - nested single relations lookup (no indexes, skipTotal) | `author.organization.name != 'test'` | 36,359ms; 2.750 rps; e=0 | 47,087ms; 2.124 rps; e=0 | 30,285ms; 3.302 rps; e=0 | Turso | Valid |
| 29 | search | `posts100k` | posts100k - simple auth rule | `@request.auth.id != ''` | 154,061ms; 649 rps; e=0 | 100,828ms; 992 rps; e=0 | 59,800ms; 1.672 rps; e=0 | Turso | Valid |
| 30 | search | `posts100k` | posts100k - simpleA (many requests, no rules, no concurrency) | — | 5,014s; 199 rps; e=0 | 444,889ms; 2.248 rps; e=0 | 420,199ms; 2.380 rps; e=0 | Turso | Valid |
| 31 | search | `posts100k` | posts100k - simpleB (many requests, no rules, high concurrency) | — | 1,373s; 728 rps; e=0 | 295,416ms; 3.385 rps; e=0 | 102,847ms; 9.723 rps; e=0 | Turso | Valid |
| 32 | search | `posts100k` | posts100k - simpleC (many requests, no rules, high concurrency, skipTotal) | — | 129,641ms; 7.714 rps; e=0 | 94,014ms; 10.637 rps; e=0 | 76,344ms; 13.099 rps; e=0 | Turso | Valid |
| 33 | search | `posts10k` | posts10k - author check (no index) | `author = @request.auth.id` | 261,606ms; 382 rps; e=0 | 330,769ms; 302 rps; e=0 | 79,221ms; 1.262 rps; e=0 | Turso | Valid |
| 34 | search | `posts10k` | posts10k - author check (with index and skipTotal) | `author = @request.auth.id` | 37,910ms; 2.638 rps; e=0 | 44,484ms; 2.248 rps; e=0 | 32,368ms; 3.090 rps; e=0 | Turso | Valid |
| 35 | search | `posts10k` | posts10k - author check (with index) | `author = @request.auth.id` | 48,083ms; 2.080 rps; e=0 | 53,748ms; 1.861 rps; e=0 | 25,031ms; 3.995 rps; e=0 | Turso | Valid |
| 36 | search | `posts10k` | posts10k - expand author | — | 55,022ms; 1.817 rps; e=0 | 42,664ms; 2.344 rps; e=0 | 36,752ms; 2.721 rps; e=0 | Turso | Valid |
| 37 | search | `posts10k` | posts10k - loose large text search (no index) | `description ~ 'ipsum dolor'` | 169,012ms; 592 rps; e=0 | 191,860ms; 521 rps; e=0 | 90,608ms; 1.104 rps; e=0 | Turso | Valid |
| 38 | search | `posts10k` | posts10k - loose large text search (with index and skipTotal) | `description ~ 'ipsum dolor'` | 44,886ms; 2.228 rps; e=0 | 55,890ms; 1.789 rps; e=0 | 31,687ms; 3.156 rps; e=0 | Turso | Valid |
| 39 | search | `posts10k` | posts10k - mixed read and write (simpleA list with additional 300 concurrent random posts10k updates running in the background) | — | 226,875ms; 4.408 rps; e=0 | 113,514ms; 8.810 rps; e=0 | 122,140ms; 8.187 rps; e=0 | pb-rs | Valid |
| 40 | search | `posts10k` | posts10k - multiple select :each (no index, match-all, skipTotal) | `type:each != 'c'` | 52,822ms; 1.893 rps; e=0 | 44,379ms; 2.253 rps; e=0 | 37,146ms; 2.692 rps; e=0 | Turso | **Dikecualikan** — mismatch `type:each` |
| 41 | search | `posts10k` | posts10k - nested multiple relations lookup (no indexes, match-all, skipTotal) | `author.permissions.active = true` | 198,769ms; 503 rps; e=0 | 83,766ms; 1.194 rps; e=0 | 45,970ms; 2.175 rps; e=0 | Turso | Valid |
| 42 | search | `posts10k` | posts10k - nested single relations lookup (no indexes, skipTotal) | `author.organization.name != 'test'` | 37,490ms; 2.667 rps; e=0 | 43,883ms; 2.279 rps; e=0 | 32,037ms; 3.121 rps; e=0 | Turso | Valid |
| 43 | search | `posts10k` | posts10k - simple auth rule | `@request.auth.id != ''` | 51,178ms; 1.954 rps; e=0 | 41,101ms; 2.433 rps; e=0 | 38,947ms; 2.568 rps; e=0 | Turso | Valid |
| 44 | search | `posts10k` | posts10k - simpleA (many requests, no rules, no concurrency) | — | 764,401ms; 1.308 rps; e=0 | 417,790ms; 2.394 rps; e=0 | 397,613ms; 2.515 rps; e=0 | Turso | Valid |
| 45 | search | `posts10k` | posts10k - simpleB (many requests, no rules, high concurrency) | — | 237,196ms; 4.216 rps; e=0 | 114,004ms; 8.772 rps; e=0 | 76,177ms; 13.127 rps; e=0 | Turso | Valid |
| 46 | search | `posts10k` | posts10k - simpleC (many requests, no rules, high concurrency, skipTotal) | — | 116,315ms; 8.597 rps; e=0 | 89,426ms; 11.182 rps; e=0 | 77,834ms; 12.848 rps; e=0 | Turso | Valid |
| 47 | search | `posts25k` | posts25k - author check (no index) | `author = @request.auth.id` | 514,192ms; 194 rps; e=0 | 601,521ms; 166 rps; e=0 | 155,538ms; 643 rps; e=0 | Turso | Valid |
| 48 | search | `posts25k` | posts25k - author check (with index and skipTotal) | `author = @request.auth.id` | 35,990ms; 2.779 rps; e=0 | 44,611ms; 2.242 rps; e=0 | 29,146ms; 3.431 rps; e=0 | Turso | Valid |
| 49 | search | `posts25k` | posts25k - author check (with index) | `author = @request.auth.id` | 80,650ms; 1.240 rps; e=0 | 62,568ms; 1.598 rps; e=0 | 40,080ms; 2.495 rps; e=0 | Turso | Valid |
| 50 | search | `posts25k` | posts25k - expand author | — | 77,582ms; 1.289 rps; e=0 | 51,511ms; 1.941 rps; e=0 | 37,601ms; 2.660 rps; e=0 | Turso | Valid |
| 51 | search | `posts25k` | posts25k - loose large text search (no index) | `description ~ 'ipsum dolor'` | 377,370ms; 265 rps; e=0 | 422,708ms; 237 rps; e=0 | 169,557ms; 590 rps; e=0 | Turso | Valid |
| 52 | search | `posts25k` | posts25k - loose large text search (with index and skipTotal) | `description ~ 'ipsum dolor'` | 47,083ms; 2.124 rps; e=0 | 66,764ms; 1.498 rps; e=0 | 30,098ms; 3.323 rps; e=0 | Turso | Valid |
| 53 | search | `posts25k` | posts25k - mixed read and write (simpleA list with additional 300 concurrent random posts25k updates running in the background) | — | 388,086ms; 2.577 rps; e=0 | 136,259ms; 7.339 rps; e=0 | 158,160ms; 6.323 rps; e=0 | pb-rs | Valid |
| 54 | search | `posts25k` | posts25k - multiple select :each (no index, match-all, skipTotal) | `type:each != 'c'` | 49,874ms; 2.005 rps; e=0 | 42,594ms; 2.348 rps; e=0 | 35,141ms; 2.846 rps; e=0 | Turso | **Dikecualikan** — mismatch `type:each` |
| 55 | search | `posts25k` | posts25k - nested multiple relations lookup (no indexes, match-all, skipTotal) | `author.permissions.active = true` | 203,296ms; 492 rps; e=0 | 86,162ms; 1.161 rps; e=0 | 46,026ms; 2.173 rps; e=0 | Turso | Valid |
| 56 | search | `posts25k` | posts25k - nested single relations lookup (no indexes, skipTotal) | `author.organization.name != 'test'` | 35,573ms; 2.811 rps; e=0 | 40,674ms; 2.459 rps; e=0 | 28,422ms; 3.518 rps; e=0 | Turso | Valid |
| 57 | search | `posts25k` | posts25k - simple auth rule | `@request.auth.id != ''` | 65,408ms; 1.529 rps; e=0 | 55,346ms; 1.807 rps; e=0 | 38,521ms; 2.596 rps; e=0 | Turso | Valid |
| 58 | search | `posts25k` | posts25k - simpleA (many requests, no rules, no concurrency) | — | 1,340s; 746 rps; e=0 | 420,191ms; 2.380 rps; e=0 | 403,789ms; 2.477 rps; e=0 | Turso | Valid |
| 59 | search | `posts25k` | posts25k - simpleB (many requests, no rules, high concurrency) | — | 389,265ms; 2.569 rps; e=0 | 145,607ms; 6.868 rps; e=0 | 95,367ms; 10.486 rps; e=0 | Turso | Valid |
| 60 | search | `posts25k` | posts25k - simpleC (many requests, no rules, high concurrency, skipTotal) | — | 126,754ms; 7.889 rps; e=0 | 91,260ms; 10.958 rps; e=0 | 76,909ms; 13.002 rps; e=0 | Turso | Valid |
| 61 | search | `posts50k` | posts50k - author check (no index) | `author = @request.auth.id` | 1,054s; 95 rps; e=0 | 982,215ms; 102 rps; e=0 | 253,015ms; 395 rps; e=0 | Turso | Valid |
| 62 | search | `posts50k` | posts50k - author check (with index and skipTotal) | `author = @request.auth.id` | 30,675ms; 3.260 rps; e=0 | 41,399ms; 2.416 rps; e=0 | 34,610ms; 2.889 rps; e=0 | Go | Valid |
| 63 | search | `posts50k` | posts50k - author check (with index) | `author = @request.auth.id` | 79,784ms; 1.253 rps; e=0 | 78,598ms; 1.272 rps; e=0 | 30,000ms; 3.333 rps; e=0 | Turso | Valid |
| 64 | search | `posts50k` | posts50k - expand author | — | 108,806ms; 919 rps; e=0 | 57,232ms; 1.747 rps; e=0 | 43,212ms; 2.314 rps; e=0 | Turso | Valid |
| 65 | search | `posts50k` | posts50k - loose large text search (no index) | `description ~ 'ipsum dolor'` | 822,091ms; 122 rps; e=0 | 886,649ms; 113 rps; e=0 | 316,294ms; 316 rps; e=0 | Turso | Valid |
| 66 | search | `posts50k` | posts50k - loose large text search (with index and skipTotal) | `description ~ 'ipsum dolor'` | 63,178ms; 1.583 rps; e=0 | 72,427ms; 1.381 rps; e=0 | 29,751ms; 3.361 rps; e=0 | Turso | Valid |
| 67 | search | `posts50k` | posts50k - mixed read and write (simpleA list with additional 300 concurrent random posts50k updates running in the background) | — | 780,577ms; 1.281 rps; e=0 | 193,022ms; 5.181 rps; e=0 | 93,764ms; 10.665 rps; e=0 | Turso | Valid |
| 68 | search | `posts50k` | posts50k - multiple select :each (no index, match-all, skipTotal) | `type:each != 'c'` | 46,715ms; 2.141 rps; e=0 | 40,992ms; 2.440 rps; e=0 | 34,407ms; 2.906 rps; e=0 | Turso | **Dikecualikan** — mismatch `type:each` |
| 69 | search | `posts50k` | posts50k - nested multiple relations lookup (no indexes, match-all, skipTotal) | `author.permissions.active = true` | 168,966ms; 592 rps; e=0 | 87,134ms; 1.148 rps; e=0 | 62,980ms; 1.588 rps; e=0 | Turso | Valid |
| 70 | search | `posts50k` | posts50k - nested single relations lookup (no indexes, skipTotal) | `author.organization.name != 'test'` | 45,993ms; 2.174 rps; e=0 | 52,039ms; 1.922 rps; e=0 | 28,272ms; 3.537 rps; e=0 | Turso | Valid |
| 71 | search | `posts50k` | posts50k - simple auth rule | `@request.auth.id != ''` | 101,180ms; 988 rps; e=0 | 77,742ms; 1.286 rps; e=0 | 42,995ms; 2.326 rps; e=0 | Turso | Valid |
| 72 | search | `posts50k` | posts50k - simpleA (many requests, no rules, no concurrency) | — | 2,565s; 390 rps; e=0 | 422,932ms; 2.364 rps; e=0 | 410,692ms; 2.435 rps; e=0 | Turso | Valid |
| 73 | search | `posts50k` | posts50k - simpleB (many requests, no rules, high concurrency) | — | 725,217ms; 1.379 rps; e=0 | 201,145ms; 4.972 rps; e=0 | 98,343ms; 10.169 rps; e=0 | Turso | Valid |
| 74 | search | `posts50k` | posts50k - simpleC (many requests, no rules, high concurrency, skipTotal) | — | 124,318ms; 8.044 rps; e=0 | 88,403ms; 11.312 rps; e=0 | 96,569ms; 10.355 rps; e=0 | pb-rs | Valid |
| 75 | search | `users` | users - getOne for auth refresh comparison (high concurrency) | — | 75,195ms; 13.299 rps; e=0 | 83,853ms; 11.926 rps; e=0 | 60,614ms; 16.498 rps; e=0 | Turso | Valid |
| 76 | search | `users` | users - getOne for auth refresh comparison (medium concurrency) | — | 102,604ms; 9.746 rps; e=0 | 123,580ms; 8.092 rps; e=0 | 99,754ms; 10.025 rps; e=0 | Turso | Valid |
| 77 | delete | `organizations` | deleting 100 organizations - with cascade deleting all users and associated posts | — | 20,001s; 5 rps; e=0 | 25,391s; 4 rps; e=2 | 29,815s; 3 rps; e=0 | Go | Valid |
| 78 | delete | `posts100k` | deleting 100 posts100k - simple (no cascade, no rule) | — | 36,956ms; 2.706 rps; e=0 | 116,898ms; 855 rps; e=0 | 62,987ms; 1.588 rps; e=0 | Go | Valid |
| 79 | delete | `posts100k` | deleting 100 posts100k - simple (no cascade, with rule) | `@request.auth.id != ''` | 52,384ms; 1.909 rps; e=0 | 75,269ms; 1.329 rps; e=0 | 55,499ms; 1.802 rps; e=0 | Go | Valid |
| 80 | delete | `posts10k` | deleting 100 posts10k - simple (no cascade, no rule) | — | 26,574ms; 3.763 rps; e=0 | 45,145ms; 2.215 rps; e=0 | 67,602ms; 1.479 rps; e=0 | Go | Valid |
| 81 | delete | `posts10k` | deleting 100 posts10k - simple (no cascade, with rule) | `@request.auth.id != ''` | 32,236ms; 3.102 rps; e=0 | 57,193ms; 1.748 rps; e=0 | 59,545ms; 1.679 rps; e=0 | Go | Valid |
| 82 | delete | `posts25k` | deleting 100 posts25k - simple (no cascade, no rule) | — | 29,061ms; 3.441 rps; e=0 | 56,060ms; 1.784 rps; e=0 | 51,524ms; 1.941 rps; e=0 | Go | Valid |
| 83 | delete | `posts25k` | deleting 100 posts25k - simple (no cascade, with rule) | `@request.auth.id != ''` | 46,938ms; 2.130 rps; e=0 | 83,972ms; 1.191 rps; e=0 | 63,986ms; 1.563 rps; e=0 | Go | Valid |
| 84 | delete | `posts50k` | deleting 100 posts50k - simple (no cascade, no rule) | — | 30,138ms; 3.318 rps; e=0 | 80,321ms; 1.245 rps; e=0 | 58,186ms; 1.719 rps; e=0 | Go | Valid |
| 85 | delete | `posts50k` | deleting 100 posts50k - simple (no cascade, with rule) | `@request.auth.id != ''` | 35,614ms; 2.808 rps; e=0 | 95,048ms; 1.052 rps; e=0 | 65,146ms; 1.535 rps; e=0 | Go | Valid |
| 86 | delete | `users` | deleting 100 users - with cascade deleting all associated posts | — | 8,183s; 12 rps; e=0 | 9,929s; 10 rps; e=0 | 9,863s; 10 rps; e=0 | Go | Valid |
---

## 7. Analisis kategori dan peluang perbaikan `pb-rs`

### 7.1 Create — gap terbesar `pb-rs`

- Total create 14 skenario: **Go 29,283s**, Turso 33,148s, **pb-rs 40,776s**.
- Create posts tanpa rule:
  - `posts10k`: Go 398,769ms vs pb-rs 757,585ms vs Turso 481,417ms.
  - `posts25k`: Go 1,085s vs pb-rs 1,739s vs Turso 1,229s.
  - `posts50k`: Go 2,056s vs pb-rs 3,438s vs Turso 2,407s.
  - `posts100k`: Go 4,238s vs pb-rs 6,830s vs Turso 5,114s.
- Create 250 users: **pb-rs 4,579s** justru lebih cepat dari Go 5,196s dan Turso 4,620s (tanpa rule).
- **Implikasi:** jalur password hashing/user create tidak menjadi masalah utama; gap create posts konsisten sekitar 1,5–1,9× Go. Kandidat optimasi (perlu profiling): overhead validasi/hook per record, transaksi insert, prepared statement/batch, encoding JSON, dan setelan SQLite (WAL/synchronous/busy timeout).

### 7.2 Auth — password cepat, refresh lambat

- Auth password high concurrency: Go 2,558s, pb-rs 2,306s, Turso 2,283s → pb-rs kompetitif.
- Auth refresh high concurrency: **Go 69,551ms**, Turso 89,218ms, **pb-rs 121,812ms**.
- Auth refresh medium: Go 90,288ms, Turso 120,941ms, pb-rs 163,116ms.
- **Implikasi:** fokus pada jalur refresh/lookup/validasi token dan overhead per request, bukan bcrypt. `pb-rs` sekitar 1,75× lebih lambat dari Go pada refresh high concurrency.

### 7.3 Search — kekuatan `pb-rs`, tapi Turso masih unggul

- Total search adil: **Turso 6,743s**, pb-rs 13,251s, Go 24,870s.
- `pb-rs` mengalahkan Go di banyak skenario, tetapi contoh gap terhadap Turso pada `posts100k`:
  - simpleB (high concurrency): pb-rs **295,416ms** vs Turso **102,847ms**.
  - mixed read/write 300 update: pb-rs **351,659ms** vs Turso **96,442ms**.
  - author check dengan indeks: pb-rs **70,679ms** vs Turso **30,004ms**.
  - loose text search dengan indeks + skipTotal: pb-rs **74,769ms** vs Turso **29,431ms**.
- `pb-rs` menang di search mixed `posts10k` (113,514ms vs Turso 122,140ms), mixed `posts25k` (136,259ms vs 158,160ms), dan simpleC `posts50k` (88,403ms vs 96,569ms).
- **Implikasi:** gap terbesar ada di read konkurensi tinggi, mixed read/write pada koleksi besar, dan query berindeks. Perlu investigasi query planner, pooling/konkurensi, dan biaya overhead pembacaan; jangan mengorbankan keunggulan query sederhana.

### 7.4 Delete — lebih lambat dan ada bug konkurensi

- Delete posts100k simple: Go **36,956ms**, Turso 62,987ms, pb-rs **116,898ms**.
- Cascade users: Go **8,183s**, pb-rs 9,929s, Turso 9,863s.
- Cascade organizations: Go **20,001s**, pb-rs **25,391s dengan 2 error**, Turso 29,815s.
- **Implikasi:** perbaiki dulu correctness (2 error status 400 saat cascade paralel), lalu optimasi transaksi cascade dan delete per record.

### 7.5 Selisih `pb-rs` vs Turso per kategori (agregat adil 82)

| Kategori | `pb-rs` | `pbrs-turso` | Selisih `pb-rs` − Turso | Arti |
|---|---:|---:|---:|---|
| Create | 40,776s | 33,148s | **+7,628s** | pb-rs lebih lambat |
| Auth | 4,894s | 4,852s | +0,042s | hampir setara |
| Search | 13,251s | 6,743s | **+6,508s** | pb-rs lebih lambat |
| Delete | 35,930s | 40,162s | **−4,232s** | pb-rs lebih cepat (tetapi 2 error) |
| **Total** | **94,851s** | **84,905s** | **+9,946s** | pb-rs tertinggal ~10,5% |

Jika `pb-rs` mampu menyamai Turso pada create dan search, secara aritmetika total waktunya dapat turun sekitar 14,1 detik dan berpotensi menjadi yang tercepat; perbaikan delete dan auth akan memberi margin tambahan.

### 7.6 Prioritas yang disarankan untuk `pb-rs`

1. **Correctness lebih dulu:** perbaiki evaluasi `type:each` agar sama dengan Go dan tambahkan differential test untuk jumlah record eksak.
2. **Stabilitas cascade delete:** hilangkan 2 error status 400 pada delete paralel; uji ulang dengan 100 organisasi dan verifikasi 0 sisa record.
3. **Optimasi create posts:** profil jalur insert/validasi/transaksi; targetkan mendekati Go/Turso pada `posts100k`.
4. **Optimasi search konkurensi tinggi dan query berindeks:** fokus pada gap `simpleB`, mixed read/write, author check, dan loose text search.
5. **Optimasi auth refresh:** profil token lookup/refresh; password auth sudah kompetitif.
6. **Optimasi delete non-cascade dan cascade:** setelah correctness beres, targetkan waktu mendekati Go.

> Butir-butir di atas adalah hipotesis prioritas berdasarkan pola angka benchmark, bukan hasil profiling internal `pb-rs`.

---

## 8. Batasan dan catatan interpretasi

1. **Versi tidak sama:** Go `0.42.3` vs Rust `0.43.3`.
2. **Satu kali percobaan per target:** tidak ada mean/median lintas-run, interval kepercayaan, atau uji statistik.
3. **Host bersama:** server target dan runner berjalan di mesin macOS ARM64 yang sama, berurutan; hasil absolut bergantung pada host.
4. **Bukan aplikasi benchmark resmi:** runner eksternal, route custom `/go` dan `/js` tidak diuji.
5. **Subset search:** 58 dari 114 skenario search resmi (profil `core`).
6. **Aturan create diadaptasi:** `public:isset = true` diganti `public != null` agar dapat dijalankan setara di ketiga target.
7. **Empat skenario `type:each` dikecualikan:** raw 86 tetap dilaporkan, tetapi kesimpulan utama memakai 82 skenario adil.
8. **Cascade delete memakai token superuser:** token user acak resmi tidak valid setelah record user terhapus.
9. **Error pb-rs:** 2 request cascade delete organizations gagal dan meninggalkan data; waktu delete pb-rs tidak sepenuhnya setara.
10. **RPS agregat bukan rata-rata RPS skenario:** RPS agregat dihitung dari total request dibagi total waktu aktif, sehingga skenario berdurasi panjang lebih dominan.

---

## 9. Kebersihan dan integritas

- Seluruh artefak sementara benchmark sudah dihapus: direktori runner/data/log/hasil di `/tmp`, salinan repo benchmark, dan file unduhan sementara.
- Tidak ada proses benchmark atau listener port benchmark yang tersisa setelah eksekusi.
- Tidak ada penulisan ke `~/lab/sch/epkl4-pb`, `~/lab/pb-rs`, atau `/Users/zulhilmi/lab/pbrs-turso`.
- SHA-256 ketiga binary diverifikasi ulang dan tidak berubah.
- `~/lab/sch/epkl4-pb` memiliki kondisi dirty yang sudah ada sebelumnya pada `pb_data`; tidak dibersihkan atau diubah.
- Laporan ini disimpan di luar direktori repo yang dilindungi: `/Users/zulhilmi/lab/pbrs-turso-benchmark-2026-12-26.md`.
