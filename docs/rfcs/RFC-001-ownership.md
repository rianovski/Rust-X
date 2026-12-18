# RFC-001: Rust-X Ownership Model (Inferred Ownership System)

- Status: **Accepted (v0.1)**, keputusan 2026-12-18
- Penulis: Rian, Claude
- Tanggal: 2026-12-17
- Blueprint: bagian 2.1, 4.2, 4.3

## 1. Ringkasan

RFC ini mendefinisikan **Inferred Ownership System (IOS)**: model ownership Rust-X yang memberi jaminan safety setara Rust (tanpa use-after-free, dangling reference, double free, invalid aliasing, dan data race di safe code) tetapi menghapus sebagian besar anotasi lifetime dan `&`/`&mut` dari kode sehari-hari.

Tiga ide inti:

1. **Permission, bukan tipe referensi.** Setiap akses ke sebuah *place* membawa salah satu dari tiga permission: `own`, `read`, `write`.
2. **Mode parameter diinfer dari body**, dicatat di interface fungsi, dan dipilih otomatis di call site.
3. **Region diinfer dengan dataflow** (gaya Polonius). Anotasi region hanya diminta ketika ada lebih dari satu jawaban yang valid dengan perilaku berbeda.

Aturan yang mengikat seluruh RFC: **inference tidak boleh mengubah semantik program secara diam-diam.** Jika ambigu, compiler meminta intent dari developer.

## 2. Motivasi

Di Rust, programmer sering menulis detail yang sebenarnya sudah bisa dibaca dari kode:

```rust
// Rust
fn longest<'a>(a: &'a str, b: &'a str) -> &'a str { if a.len() > b.len() { a } else { b } }
fn push_all(dst: &mut Vec<i32>, src: &Vec<i32>) { for x in src { dst.push(*x) } }
push_all(&mut v, &w);
```

```rx
// Rust-X
fn longest(a: str, b: str) -> read str { if a.len() > b.len() { a } else { b } }
fn push_all(dst: Vec[i32], src: Vec[i32]) { for x in src { dst.push(x) } }
push_all(v, w)
```

Compiler menyimpulkan bahwa `dst` butuh `write`, `src` cukup `read`, dan hasil `longest` hidup selama `a` dan `b`. Jaminan safety tetap dibuktikan oleh analisis yang sama ketatnya.

## 3. Terminologi

| Istilah | Arti |
|---|---|
| **Place** | Lokasi memori yang bisa dinamai: `x`, `x.f`, `x.f.g`, `*p` |
| **Value** | Isi dari sebuah place |
| **Permission** | Hak akses: `own` ⊐ `write` ⊐ `read` |
| **Loan** | Peminjaman `read` atau `write` atas sebuah place, dibuat di satu titik program |
| **Region** | Himpunan loan yang mungkin menjadi asal sebuah referensi (origin) |
| **Copy type** | Tipe yang aman diduplikasi bit-per-bit (integer, bool, `read` reference) |

### 3.1 Tiga permission

| Permission | Boleh | Tidak boleh | Padanan Rust |
|---|---|---|---|
| `own` | baca, tulis, move, drop | — | `T` (by value) |
| `write` | baca, tulis di tempat | move keluar, drop | `&mut T` |
| `read` | baca | tulis, move, drop | `&T` |

Aturan aliasing (inti seluruh safety):

> Pada setiap titik program, untuk setiap place `p`: boleh ada **banyak loan `read`** atau **tepat satu loan `write`** yang hidup atas `p` (atau prefix/extension-nya), tetapi tidak keduanya. Selama ada loan hidup atas `p`, owner `p` tidak boleh move, drop, atau menulis `p`.

## 4. Permukaan bahasa

### 4.1 Mode parameter

Parameter boleh ditulis dengan mode eksplisit atau tanpa mode:

```rx
fn a(own x: Buf)      // eksplisit: mengambil ownership
fn b(write x: Buf)    // eksplisit: pinjam mutable
fn c(read x: Buf)     // eksplisit: pinjam shared
fn d(x: Buf)          // diinfer dari body
```

**Inference mode parameter** (lihat 6.2) memilih permission **terkecil** yang cukup untuk body:
- hanya dibaca → `read`
- ditulis/dipanggil method `write` → `write`
- di-move, di-drop, disimpan ke struct/return by value, atau dikirim ke task → `own`

Mode hasil inferensi adalah bagian dari **interface fungsi** dan ditampilkan oleh `rxc explain fn` dan LSP. Untuk item `pub`, perubahan mode hasil inferensi antar versi dilaporkan sebagai *breaking change* oleh lint `api-mode-change`. Proyek bisa menyalakan `#![explicit_modes]` untuk mewajibkan mode eksplisit pada API publik.

Tipe `Copy` selalu dipass by value; mode tidak berlaku.

### 4.2 Call site: pemilihan otomatis move/borrow

Di call site tidak ada `&`/`&mut`. Compiler membuat loan sesuai mode parameter:

```rx
let v = Vec[i32]::new()
fill(v)        // fill(write xs) → loan write sementara atas v
show(v)        // show(read xs)  → loan read
consume(v)     // consume(own xs) → move; v tidak bisa dipakai lagi
show(v)        // ERROR: v sudah di-move di baris sebelumnya
```

Compiler **tidak pernah** menyisipkan `clone()` secara diam-diam. Pesan error menawarkan `v.clone()` atau mengubah urutan, tetapi developer yang memutuskan.

Untuk membaca kode dengan jelas, call site **boleh** menulis penanda opsional `own v`, `write v`, `read v`; compiler memverifikasi kecocokannya.

### 4.3 Referensi sebagai nilai

Tipe referensi ditulis `read T` dan `write T`:

```rx
struct Parser { src: read str, pos: usize }        // struct yang meminjam
fn first(xs: Vec[T]) -> read T { xs.get(0) }        // return pinjaman
```

### 4.4 Region pada output

Untuk return berupa referensi, region output diinfer:

1. Jika hanya ada **satu** parameter non-Copy dengan permission `read`/`write` → output terikat ke parameter itu (seperti lifetime elision Rust).
2. Jika ada beberapa, compiler menganalisis body: output terikat ke **gabungan** parameter yang secara dataflow bisa mengalir ke nilai return.
3. Untuk fungsi `pub`, hasil langkah 2 yang melibatkan lebih dari satu kandidat harus dinyatakan eksplisit dengan `from`:

```rx
pub fn longest(a: str, b: str) -> read str from a, b { ... }
pub fn key_of(m: Map, k: str) -> read Value from m { ... }
```

Alasan: signature publik tidak boleh berubah diam-diam karena body diubah (prinsip "inference tidak mengubah semantik").

Struct yang menyimpan referensi mendeklarasikan region-nya: `struct Parser[region r] { src: read str in r }`. Ini satu-satunya tempat region bernama wajib muncul di kode sehari-hari.

### 4.5 Partial borrow

Inference bekerja per *place*, bukan per variabel, sehingga dua method yang menyentuh field berbeda bisa dipanggil bersamaan:

```rx
fn step(p: Particle) { p.pos += p.vel }   // mode: write p.pos, read p.vel
```

Mode parameter disimpan sebagai **permission per field-path** (`write .pos, read .vel`). Untuk `pub fn`, permission per field hanya diekspos jika field tersebut `pub`; selain itu disederhanakan menjadi permission atas seluruh nilai.

### 4.6 Region eksplisit (arena)

```rx
region r {
    let a = Node::new(1) in r
    let b = Node::new(2) in r
    a.next = b                     // OK: keduanya di r
}                                  // seluruh r di-drop di sini
```

Aturan escape: nilai `in r` dan referensi ke dalamnya tidak boleh hidup melewati blok `region r`. Ini dicek dengan aturan region biasa (region `r` berakhir di akhir blok).

## 5. Model formal (core calculus λ-IOS)

Model ini adalah acuan untuk formalisasi di `formal/` (Lean) dan untuk implementasi `rx_ownership`.

### 5.1 Syntax

```
place     p ::= x | p.f | *p
perm      π ::= own | write | read
type      τ ::= Int | Bool | S | π τ@ρ          (S: struct; ρ: region variable)
expr      e ::= n | p | move p | borrow^π_ℓ p   (ℓ: label loan)
            | p := e | let x: τ = e in e
            | if e then e else e | while e do e
            | f(e̅) | drop p
```

Surface syntax diturunkan ke calculus ini: pemakaian `p` yang membutuhkan `own` menjadi `move p`, pemakaian yang membutuhkan `read`/`write` menjadi `borrow^π_ℓ p`.

### 5.2 State

- **Ownership state** `Σ: place → {Init, Moved, Partial(F)}` (F: himpunan field yang sudah di-move).
- **Loan set** `L`: himpunan loan `(ℓ, π, p)`.
- **Region constraints** `C`: himpunan `ρ₁ ⊆ ρ₂ @ point` dan `ℓ ∈ ρ @ point`.

### 5.3 Aturan transisi (ringkas)

| Operasi | Syarat | Efek |
|---|---|---|
| `move p` | `Σ(p) = Init`; tidak ada loan hidup atas `p` atau prefix/extension-nya | `Σ(p) := Moved` (atau `Partial` untuk prefix) |
| `borrow^read_ℓ p` | `Σ(p) = Init`; tidak ada loan `write` hidup yang *overlap* dengan `p` | `L += (ℓ, read, p)` |
| `borrow^write_ℓ p` | `Σ(p) = Init`; permission atas `p` ≥ `write`; tidak ada loan hidup yang overlap | `L += (ℓ, write, p)` |
| `p := e` | `Σ(p) ∈ {Init, Moved}`; tidak ada loan hidup yang overlap; permission ≥ `write` | lama di-drop jika `Init`; `Σ(p) := Init` |
| baca `p` (Copy) | `Σ(p) = Init`; tidak ada loan `write` hidup yang overlap (kecuali melalui loan itu sendiri) | — |
| `drop p` | sama seperti `move p` | `Σ(p) := Moved` |
| keluar scope `x` | `Σ(x) = Init` → drop implisit (deterministik, urutan terbalik deklarasi) | — |

*Overlap*: `p` dan `q` overlap jika salah satu adalah prefix dari yang lain (`x` dan `x.f` overlap; `x.f` dan `x.g` tidak).

Sebuah loan **hidup** di titik P jika ada referensi yang regionnya memuat loan itu dan masih *live* (akan dipakai) di P. Ini dihitung dengan dataflow (5.4), bukan dengan scope leksikal.

Pada titik pertemuan control flow (setelah `if`, kepala `while`), `Σ` digabung secara konservatif: `Init ⊔ Moved = MaybeMoved`, dan `MaybeMoved` diperlakukan seperti `Moved` untuk pemakaian, serta memerlukan *drop flag* untuk drop implisit.

### 5.4 Region dan liveness

1. Setiap referensi mendapat variabel region `ρ`.
2. `borrow^π_ℓ p` dengan hasil bertipe `π τ@ρ` menghasilkan constraint `ℓ ∈ ρ`.
3. Assignment/pemanggilan yang mengalirkan `π τ@ρ₁` ke `π τ@ρ₂` menghasilkan `ρ₁ ⊆ ρ₂ @ P`.
4. Loan `ℓ` hidup di P jika ada variabel live di P yang regionnya memuat `ℓ` (setelah menutup constraint subset).
5. **Error** dilaporkan jika di titik P sebuah operasi melanggar syarat tabel 5.3 terhadap loan yang hidup di P.

Ini mengikuti formulasi Polonius (origin/loan dataflow), sehingga menerima kasus yang ditolak NLL Rust, misalnya *conditional return of borrow* (problem case #3).

### 5.5 Invariant

- **I1 (unique write):** untuk setiap place, loan `write` hidup tidak overlap dengan loan lain yang hidup.
- **I2 (no dangling):** setiap referensi yang live menunjuk ke place yang `Σ = Init`.
- **I3 (single owner):** setiap nilai non-Copy dimiliki tepat satu place `Init`, atau sudah di-drop tepat sekali.
- **I4 (no use after move):** tidak ada baca/borrow atas place `Moved`/`MaybeMoved`.

### 5.6 Teorema soundness (target pembuktian)

Untuk setiap program `e` yang lolos IOS (`⊢ e ok`):

- **Progress & preservation**: evaluasi `e` pada semantik operasional dengan heap eksplisit tidak pernah *stuck* karena akses ke lokasi yang sudah dibebaskan, dan invariant I1–I4 dipertahankan di setiap langkah.
- **Corollary**: tidak ada use-after-free, dangling dereference, double free, atau aliasing `write` yang tumpang tindih.

Rencana: dibuktikan di Lean untuk subset tanpa loop dulu, lalu dengan loop (dengan invariant fixpoint), lalu struct dan partial move.

## 6. Algoritma inference

Dijalankan per fungsi di atas CFG (Core IR / MIR-level).

### 6.1 Langkah

1. **Desugar** setiap pemakaian place menjadi *use* dengan kebutuhan permission minimum (baca, tulis, konsumsi).
2. **Infer mode parameter** (6.2).
3. **Sisipkan operasi**: pemakaian yang butuh `own` → `move`; lainnya → `borrow` dengan label baru.
4. **Bangkitkan constraint region** (5.4) termasuk dari signature fungsi yang dipanggil.
5. **Hitung liveness** variabel dan loan (dataflow mundur + maju, fixpoint).
6. **Cek** setiap operasi terhadap tabel 5.3; kumpulkan semua error (tidak berhenti di error pertama).
7. **Hitung drop**: posisi drop implisit dan drop flag untuk `MaybeMoved`.

### 6.2 Inference mode parameter antar fungsi

- Bangun call graph, pecah menjadi SCC (strongly connected components), proses dari daun ke akar.
- Di dalam SCC (rekursi), mulai semua parameter tanpa mode dari `read` dan naikkan (`read → write → own`) sampai fixpoint. Lattice terbatas tinggi 3, jadi pasti berhenti.
- Fungsi `pub` dengan mode eksplisit menjadi batas: mode tidak diinfer menembus mereka.
- Trait/interface method: mode wajib eksplisit di deklarasi interface (karena tidak ada body tunggal).
- Closure: mode capture diinfer dengan cara yang sama; closure yang dikirim ke task wajib `own` untuk semua capture non-`Share`.

### 6.3 Ambiguitas yang wajib ditanyakan

Compiler mengeluarkan error "intent tidak jelas" dan meminta anotasi jika:
- dua atau lebih region output memungkinkan untuk fungsi `pub` (4.4);
- sebuah argumen bisa dipenuhi dengan `own` (move) atau `read` lalu `clone` dan keduanya mengubah perilaku observable (misalnya drop timing dengan destructor yang punya efek);
- mode hasil inferensi berbeda dari mode di dokumentasi/interface lama (`api-mode-change`).

## 7. Concurrency

Permission juga menjadi dasar data-race freedom:

- Tipe dengan marker **`Send`**: boleh dipindah (`own`) ke task lain.
- Tipe dengan marker **`Share`**: `read` atasnya boleh dipakai bersamaan dari banyak task.
- `task group` (structured concurrency) menjamin semua child task selesai sebelum scope berakhir, sehingga **loan `read`/`write` boleh dikirim ke child task tanpa `'static`**: loan tersebut dianggap hidup sampai akhir scope `task group`.
- Dua child task dalam satu group tidak boleh memegang loan yang melanggar I1 (misalnya dua `write` atas place yang overlap). Ini dicek dengan aturan 5.3 yang sama, karena spawn dianggap sebagai pemakaian yang hidup sampai akhir group.
- **Actor**: state actor hanya bisa diakses lewat message; message wajib `own` atau `read` dari tipe `Share`.

## 8. Unsafe boundary

Di dalam `unsafe(raw_ptr)` dan `unsafe(ffi)`, IOS tidak mencegah pelanggaran, tetapi **mengasumsikan** invariant I1–I4 tetap benar di batas blok unsafe. Pelanggaran asumsi ini adalah undefined behavior, didokumentasikan oleh memory model (RFC berikutnya, berbasis Tree Borrows).

## 9. Test cases

Disimpan di `tests/ownership/positive/` (harus diterima) dan `tests/ownership/negative/` (harus ditolak dengan error yang disebutkan).

### 9.1 Positive

| # | Kasus | Inti |
|---|---|---|
| P1 | Mode inference dasar | `fn len(v: Vec[i32]) -> usize { v.len() }` → `read v`; `v` tetap bisa dipakai setelah dipanggil |
| P2 | Write inference | `fn push1(v: Vec[i32]) { v.push(1) }` → `write v` |
| P3 | Own inference | `fn keep(v: Vec[i32]) -> Holder { Holder { v } }` → `own v` |
| P4 | Partial borrow | `p.pos += p.vel` diterima tanpa split struct |
| P5 | Conditional return of borrow | `fn get_or_insert(m: Map, k) -> write V { if let Some(v) = m.get(k) { return v }; m.insert(k, V::new()); m.get(k).unwrap() }` (ditolak NLL Rust, diterima Polonius) |
| P6 | Loan berakhir setelah pemakaian terakhir | `let r = read v; print(r); v.push(1)` |
| P7 | Move di satu cabang, assign ulang | `if c { consume(v) ; v = Vec::new() }; show(v)` |
| P8 | Region arena | dua node saling menunjuk di dalam `region r` |
| P9 | Task group meminjam data lokal | dua task membaca `v` bersamaan di `task group` |
| P10 | Rekursi | dua fungsi saling memanggil, mode konvergen ke `read` |

### 9.2 Negative

| # | Kasus | Error yang diharapkan |
|---|---|---|
| N1 | Use after move | `consume(v); show(v)` → `use of moved value v` |
| N2 | Dangling return | `fn f() -> read i32 { let x = 1; x }` → `returns a reference to local x` |
| N3 | Write saat ada read hidup | `let r = read v; v.push(1); print(r)` → `cannot write v while borrowed` |
| N4 | Dua write overlap | `let a = write v; let b = write v; use(a, b)` |
| N5 | Move saat dipinjam | `let r = read v; consume(v); print(r)` |
| N6 | Maybe-moved | `if c { consume(v) }; show(v)` → `v may have been moved` |
| N7 | Escape dari region | `let out; region r { let n = Node::new(1) in r; out = read n }; print(out)` |
| N8 | Double drop via unsafe-free API | `drop(v); drop(v)` |
| N9 | Data race di task group | dua task `write v` bersamaan |
| N10 | Escape ke task tanpa group | `spawn(|| print(v))` dengan `v` dipinjam → `borrowed value escapes task` |
| N11 | Ambiguitas region publik | `pub fn pick(a: str, b: str) -> read str` tanpa `from` → `ambiguous output region` |
| N12 | Struct menyimpan pinjaman lebih lama dari owner | `Parser { src: read s }` hidup setelah `s` di-drop |

### 9.3 Kasus sulit (wajib sebelum klaim safety)

Loops dengan borrow yang dibawa antar iterasi, closures yang meng-capture sebagian field, recursive types (`List { next: Option[Box[List]] }`), partial moves dari struct lalu re-init, dan suspension point `await` yang memegang loan.

## 10. Rencana implementasi

| Langkah | Output |
|---|---|
| 1 | Crate `rx_ownership` dengan IR kecil sendiri (CFG + place + use), belum tergantung parser |
| 2 | Implementasi 5.3 + 5.4 + 6.1, dengan test P1–P10 dan N1–N12 ditulis langsung di IR kecil |
| 3 | Model Lean di `formal/IOS.lean`: syntax, state, aturan transisi, statement teorema 5.6 |
| 4 | Sambungkan ke frontend (`rx_syntax` → HIR → IR kecil) sehingga test bisa ditulis sebagai file `.rx` |
| 5 | Property-based test: generator program acak, cek bahwa program yang diterima tidak melanggar I1–I4 pada interpreter |

## 11. Alternatif yang dipertimbangkan

- **Mempertahankan `&`/`&mut` seperti Rust**: aman dan sudah terbukti, tetapi tidak memenuhi tujuan ergonomi.
- **Reference counting otomatis (gaya Swift)**: ergonomis, tetapi menimbulkan biaya runtime tersembunyi (melanggar prinsip 4 dan 5).
- **Mutable value semantics murni (gaya Hylo)**: sangat sederhana, tetapi membatasi referensi yang disimpan di struct. Ide `inout`/`let` dari Hylo dipakai sebagai inspirasi mode parameter.
- **Inference mode lintas crate tanpa batas**: ditolak karena perubahan body bisa mengubah API publik diam-diam.

## 12. Keputusan (sebelumnya pertanyaan terbuka)

1. **Penanda `own v` di call site: opsional.** Tujuan IOS adalah mengurangi noise, jadi move tidak wajib ditulis. Supaya move tetap terlihat: LSP menampilkan *inlay hint* `own` pada setiap argumen yang di-move, dan lint `explicit_moves` (mati secara default) bisa dinyalakan per proyek untuk mewajibkannya. Penanda yang ditulis tetap diverifikasi compiler.
2. **Mode parameter pada generics: diinfer dari body tanpa melihat apakah `T` Copy.** Jika body butuh `own x` dan saat instansiasi `T: Copy`, maka "move" menjadi copy dan nilai asal tetap bisa dipakai. Mode di interface tetap satu dan tidak tergantung tipe konkret, sehingga perilaku API bisa diprediksi.
3. **Permission per-field di API publik: hanya untuk field `pub`.** Untuk field privat, permission digabung menjadi permission atas seluruh nilai (seperti 4.5). Ini mencegah detail implementasi privat bocor ke API.
4. **Region bernama di struct: `struct Parser[region r]`.** Region memakai kurung yang sama dengan generic, dengan keyword `region` agar tidak tertukar dengan parameter tipe (`struct Cache[region r, K, V]`). Region bernama hanya wajib di struct yang menyimpan referensi.
5. **Method: `self` tanpa `&`.** Method ditulis di blok `impl Tipe { ... }` dengan parameter pertama `self` tanpa tipe. Mode `self` (read/write/own) disimpulkan dari body seperti parameter lain, dan boleh ditulis eksplisit (`write self`). Fungsi tanpa `self` dipanggil sebagai `Tipe::nama(..)`. Receiver diperlakukan sebagai argumen pertama, sehingga aturan aliasing berlaku: `a.pay(a, 1)` ditolak karena `a` dioper dua kali dan salah satunya `write`.
