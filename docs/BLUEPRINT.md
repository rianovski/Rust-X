# Rust-X: Technical Blueprint

> Status: draft v0.1 · Pendekatan: *radical Rust redesign* · Prioritas: semua aspek secara fundamental

Dokumen ini adalah rancangan awal Rust-X: bahasa turunan Rust yang mempertahankan janji inti Rust (memory safety tanpa GC, zero-cost abstraction, performa setara C) tetapi mendesain ulang bagian-bagian yang paling sering dikeluhkan: kompleksitas lifetime, waktu kompilasi, async, macro, dan ergonomi umum.

---

## 1. Visi dan prinsip desain

**Visi:** bahasa sistem yang seaman Rust, secepat Rust saat runtime, tetapi jauh lebih cepat dikompilasi dan lebih mudah dipelajari.

Prinsip, diurutkan berdasarkan prioritas saat terjadi konflik:

1. **Safety by default.** Tidak ada undefined behavior di luar blok `unsafe`. Tidak bisa ditawar.
2. **Predictable performance.** Tidak ada GC, tidak ada alokasi tersembunyi, biaya abstraksi terlihat dari kode.
3. **Compile speed adalah fitur.** Setiap fitur bahasa dinilai dampaknya terhadap waktu kompilasi incremental.
4. **Inference lokal, eksplisit di boundary.** Compiler boleh menebak di dalam fungsi; signature publik selalu eksplisit.
5. **Satu cara yang jelas.** Kurangi fitur yang tumpang tindih (misalnya `macro_rules!` vs proc-macro).
6. **Interop pertama kelas** dengan C dan Rust (lewat ABI dan crate bridge).

**Non-goals:** kompatibilitas sumber 100% dengan Rust, dukungan GC opsional, runtime reflection penuh.

---

## 2. Redesign bahasa (per aspek)

### 2.1 Ownership dan borrowing

| Rust saat ini | Rust-X |
|---|---|
| Lifetime eksplisit `'a` sering muncul di signature | **Region inference** berbasis Polonius-style dataflow; lifetime eksplisit hanya di struct yang menyimpan referensi dan di API publik yang ambigu |
| Borrow checker berbasis lexical/NLL | Borrow checker berbasis **origin/loan dataflow** (model Polonius) sejak hari pertama |
| Self-referential struct butuh `Pin` + unsafe | **Place-based borrows** dan tipe `Rel<T>` (relative pointer) untuk self-reference yang aman |
| Two-phase borrow, reborrow implisit sulit dijelaskan | Aturan reborrow diformalkan dan didokumentasikan dalam spesifikasi |

Tambahan:
- **View types / partial borrows**: `fn update(&mut self{pos, vel})` meminjam sebagian field saja, menghapus kebutuhan memecah struct.
- **Linear types opsional** (`#[must_consume]`) untuk resource yang wajib ditutup secara eksplisit.

### 2.2 Type system

- **Traits → "interfaces" dengan coherence yang lebih longgar**: orphan rule dilonggarkan lewat *named impls* (`impl Display for Vec<T> as MyDisplay`) yang dipilih eksplisit di lokasi pemakaian.
- **Effect system ringan**: `async`, `const`, `unsafe`, `panic`, `alloc` sebagai effect. Satu fungsi bisa generik atas effect (`fn map<e: effect>(...)`), menghapus duplikasi seperti `Iterator` vs `AsyncIterator`.
- **Const generics penuh** sejak awal (tipe apa pun yang `ConstEval`), termasuk ekspresi.
- **Specialization** hanya dalam bentuk aman (*lattice specialization*), tanpa soundness hole.
- **Sum types tetap `enum`**, ditambah *anonymous enums* `A | B` untuk error handling tanpa boilerplate.
- **Tidak ada implicit `Deref` coercion bertingkat**; diganti method resolution yang eksplisit dan bisa diprediksi.

### 2.3 Error handling

- `Result<T, E>` dan `?` dipertahankan.
- Error union anonim: `fn load() -> Config ! (IoError | ParseError)`.
- `panic` menjadi effect: fungsi `nopanic` dicek compiler (berguna untuk kernel/embedded).

### 2.4 Concurrency dan async

- **Structured concurrency** sebagai model default: task anak tidak bisa hidup lebih lama dari scope induk, sehingga borrow lintas task jadi aman tanpa `'static`.
- **Async tanpa `Pin` di permukaan**: future dikompilasi ke state machine dengan `Rel<T>` untuk self-reference.
- **Runtime standar minimal** di stdlib (executor single-thread + multi-thread), tetap bisa diganti.
- `Send`/`Sync` dipertahankan, ditambah capability `Local` untuk data per-thread.

### 2.5 Metaprogramming

- Hapus `macro_rules!` dan proc-macro terpisah; ganti dengan **comptime** (gaya Zig) yang berjalan di interpreter MIR compiler:
  - `comptime fn derive_debug(t: Type) -> Items { ... }`
  - Akses reflection tipe di compile time, aman dan deterministik (sandboxed, tanpa I/O kecuali diizinkan build manifest).
- Hasil comptime di-cache dalam query system, jadi tidak merusak incremental build.

### 2.6 Modul, package, dan build

- **Satu file = satu modul**, tanpa `mod foo;` deklaratif; struktur folder adalah struktur modul.
- Visibilitas: `pub`, `pub(pkg)`, privat. Hapus `pub(crate)` vs `pub(super)` yang membingungkan.
- **Unit kompilasi = modul**, bukan crate, sehingga paralelisme dan incremental lebih halus.
- Package manager `xpm` kompatibel dengan registry crates.io lewat bridge untuk crate Rust murni.

### 2.7 Syntax

Perubahan kecil tapi berdampak:
- Generic pakai `[]`: `Vec[T]`, menghapus turbofish `::<>`.
- `let` immutable, `var` mutable (pengganti `let mut`).
- String interpolation: `"halo {name}"`.
- Named dan default arguments.
- Pipeline operator `|>` untuk chaining fungsi bebas.

### 2.8 Unsafe dan FFI

- `unsafe` dipecah jadi capability spesifik: `unsafe(raw_ptr)`, `unsafe(ffi)`, `unsafe(asm)`, sehingga audit lebih mudah.
- Model memori formal (berbasis Tree Borrows) ditulis di spesifikasi sejak v0.
- `extern "C"` dan `extern "Rust"` (bridge ke crate Rust lewat ABI stabil yang dihasilkan generator).

---

## 3. Arsitektur compiler

### 3.1 Pipeline

```
source (.rx)
  │  lexer (lossless, hand-written)
  ▼
CST (rowan-style, untuk IDE dan formatter)
  │  lowering
  ▼
AST → name resolution → HIR
  │  type inference (bidirectional + HM lokal), trait solving (next-gen solver)
  ▼
THIR (typed HIR)
  │  pattern lowering, effect checking
  ▼
MIR (CFG, SSA-ish)
  │  borrow check (Polonius dataflow), comptime eval (MIR interpreter)
  │  optimisasi MIR (inlining, const prop, SROA)
  │  monomorphization (dengan polymorphization untuk mengurangi bloat)
  ▼
Codegen backend
  ├─ Cranelift  (default debug: cepat)
  └─ LLVM       (release: optimal)
```

### 3.2 Prinsip arsitektur

- **Query-based & demand-driven** (mirip `salsa`): semua tahap adalah query ter-memoize, mendukung incremental dan IDE dari satu engine.
- **Satu frontend untuk compiler dan LSP**, tidak ada duplikasi seperti rustc vs rust-analyzer.
- **Paralel sejak awal**: type checking per modul, codegen per *codegen unit*, berjalan di thread pool.
- **Error recovery agresif**: parser dan type checker tetap lanjut setelah error, untuk diagnostik yang lengkap.
- **Diagnostik sebagai data** (JSON + rendering terminal), dengan auto-fix yang bisa diterapkan IDE.

### 3.3 Struktur repository (target)

```
rust-x/
├─ compiler/
│  ├─ rx_lexer/        # tokenizer lossless
│  ├─ rx_syntax/       # CST + parser
│  ├─ rx_ast/          # AST & lowering
│  ├─ rx_resolve/      # name resolution
│  ├─ rx_hir/          # HIR
│  ├─ rx_infer/        # type inference + trait solver
│  ├─ rx_effects/      # effect checking
│  ├─ rx_mir/          # MIR build + optimisasi
│  ├─ rx_borrowck/     # borrow checker
│  ├─ rx_comptime/     # MIR interpreter untuk comptime
│  ├─ rx_codegen_clif/ # backend Cranelift
│  ├─ rx_codegen_llvm/ # backend LLVM
│  ├─ rx_query/        # query engine (salsa)
│  ├─ rx_diagnostics/
│  └─ rx_driver/       # binary `rxc`
├─ tools/
│  ├─ xpm/             # package manager
│  ├─ rx-lsp/          # language server
│  └─ rx-fmt/          # formatter
├─ library/
│  ├─ core/
│  ├─ alloc/
│  └─ std/
├─ spec/               # spesifikasi bahasa formal
├─ tests/ui/           # snapshot test diagnostik
└─ docs/
```

### 3.4 Bootstrap

1. **Stage 0:** compiler `rxc` ditulis dalam Rust (stable), memakai crate ekosistem: `logos`/hand-written lexer, `rowan`, `salsa`, `cranelift`, `inkwell`.
2. **Stage 1:** `rxc` mampu mengompilasi `core` dan `std` Rust-X.
3. **Stage 2 (opsional, jangka panjang):** self-hosting, `rxc` ditulis ulang dalam Rust-X.

---

## 4. Roadmap (AI-accelerated)

Asumsi: sebagian besar kode ditulis dengan bantuan AI agent, dan manusia fokus pada keputusan desain, review, dan spesifikasi. Yang membatasi kecepatan bukan lagi menulis kode, tetapi desain, soundness, dan testing.

| Fase | Perkiraan | Target | Deliverable |
|---|---|---|---|
| **0. Fondasi** | Minggu 1–2 | Grammar subset, lexer, parser, CST | `rxc parse`, `rx-fmt` round-trip, snapshot test |
| **1. Program pertama** | Minggu 3–6 | Name resolution, HIR, type inference dasar, MIR, Cranelift | Program aritmetika dan fungsi jalan native |
| **2. Ownership** | Bulan 2–3 | Borrow checker dataflow, region inference | Kode berbahaya ditolak dengan diagnostik jelas |
| **3. Traits & generics** | Bulan 3–5 | Trait solver, monomorphization, const generics | `core` dasar (Option, Result, iterator) |
| **4. Effects, async, comptime** | Bulan 5–7 | Effect system, structured concurrency, MIR interpreter | Executor stdlib, `derive` via comptime |
| **5. Tooling** | Paralel sejak fase 1 | LSP, `xpm`, formatter | Pengalaman IDE dasar |
| **6. LLVM & optimisasi** | Bulan 6–9 | Backend LLVM, polymorphization | Benchmark vs Rust ±10% |
| **7. Interop & alpha** | Bulan 9–12 | Bridge `extern "Rust"`, FFI C, stabilisasi | **v1.0-alpha** |

Catatan realistis:
- Bagian paling berisiko adalah soundness borrow checker dan trait solver. Kode yang ditulis AI di bagian ini wajib dilindungi test suite besar, fuzzing (`cargo-fuzz`), dan differential testing terhadap rustc untuk subset yang setara.
- Keputusan desain bahasa (bagian 2 dan 7) tetap butuh waktu berpikir manusia, dan inilah bottleneck sebenarnya.
- v1.0 stabil dengan ekosistem yang layak pakai tetap butuh waktu lebih lama dari alpha, karena bergantung pada pemakaian nyata.

---

## 5. Strategi implementasi

### 5.1 Fork vs bahasa baru di atas fondasi Rust

Ada dua jalur:

- **Fork rustc langsung.** Kelebihan: semua fitur Rust langsung tersedia. Kekurangan: rustc sangat besar (jutaan baris), arsitekturnya sulit diubah secara radikal, dan merge upstream jadi beban terus-menerus.
- **Compiler baru yang ditulis dalam Rust** dengan memakai ulang komponen ekosistem (salsa, rowan, cranelift, chalk/next-solver ideas, polonius).

**Rekomendasi: jalur kedua.** Karena prioritasnya redesign radikal di semua aspek, fork rustc akan lebih banyak membongkar daripada membangun. Rust-X tetap "keluarga Rust" lewat syntax, semantik ownership, dan interop, bukan lewat kode compiler yang sama.

### 5.2 Cara kerja harian

- **Spec-first untuk fitur besar:** setiap fitur punya RFC singkat di `docs/rfcs/` sebelum diimplementasi.
- **Test-driven:** snapshot test untuk parser dan diagnostik (`insta`), test program end-to-end di `tests/run/`.
- **Vertical slice:** setiap fase menghasilkan compiler yang benar-benar jalan end-to-end, bukan tahap horizontal yang menggantung.
- **CI sejak commit pertama:** `cargo fmt`, `clippy`, test, dan benchmark waktu kompilasi.

### 5.3 Risiko utama dan mitigasi

| Risiko | Mitigasi |
|---|---|
| Scope terlalu besar untuk tim kecil | Vertical slice; tunda fitur non-inti (specialization, linear types) ke setelah v1 |
| Region inference terlalu "magis" dan sulit di-debug | Mode `--explain-borrows` yang menampilkan region hasil inferensi |
| Effect system menambah kompleksitas kognitif | Effect default diinfer; hanya wajib ditulis di API publik |
| Comptime memperlambat build | Sandbox + cache query + batas fuel per evaluasi |
| Ekosistem kosong | Prioritaskan bridge ke crates.io (fase 9) dan FFI C |

### 5.4 Langkah pertama yang konkret

1. Ubah repo ini menjadi Cargo workspace dengan crate `rx_lexer`, `rx_syntax`, dan `rx_driver`.
2. Tulis grammar awal (`spec/grammar.md`) untuk subset: fungsi, `let`/`var`, integer, `if`, `while`, `return`.
3. Implementasi lexer lossless + parser ke CST, dengan snapshot test.
4. `rxc parse file.rx` mencetak CST, `rx-fmt` mencetak ulang source secara identik (round-trip test).

---

## 6. Contoh kode Rust-X (ilustratif)

```rust
// Generic pakai [], let/var, named args, interpolation
struct Particle { pos: Vec2, vel: Vec2, mass: f32 }

impl Particle {
    // partial borrow: hanya pos & vel yang dipinjam mutable
    fn step(&mut self{pos, vel}, dt: f32 = 0.016) {
        self.pos += self.vel * dt
    }
}

fn load(path: &str) -> Config ! (IoError | ParseError) {
    let text = fs::read_to_string(path)?
    Config::parse(text)?
}

async fn fetch_all(urls: &[Url]) -> Vec[Response] ! HttpError {
    // structured concurrency: borrow `urls` aman tanpa 'static
    scope |s| {
        urls.iter().map(|u| s.spawn(http::get(u))).collect()
    }.await
}

fn main() {
    var particles = Vec[Particle]::new()
    for p in &mut particles { p.step() }
    println("jumlah partikel: {particles.len()}")
}
```

---

## 7. Pertanyaan terbuka

- Apakah semicolon tetap wajib, atau newline-terminated seperti contoh di atas?
- Seberapa jauh kompatibilitas sumber dengan Rust (tool migrasi otomatis `rs2rx`?)
- Lisensi: MIT/Apache-2.0 seperti Rust?
- Ekstensi file: `.rx`?
