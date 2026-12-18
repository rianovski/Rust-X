# Rust-X: Radical Rust Redesign

> **Beyond Rust. Without compromising safety.**
> A next-generation language for systems engineering, infrastructure, security, and high-performance computing.
>
> Status: blueprint v0.2 · Nama kerja sementara (bisa diganti identitas baru jika menjadi bahasa independen) · Sumber: design doc Rian, 17 Des 2026

---

## 1. Visi dan engineering objectives

Membangun bahasa systems programming generasi berikutnya yang mempertahankan jaminan memory safety Rust sambil memperbaiki secara fundamental performa, developer experience, concurrency, kompilasi, dan kapabilitas systems-level.

Rust-X **bukan** compiler yang mengubah syntax lalu meneruskan ke rustc. Rust-X punya frontend, type system, ownership model, intermediate representation, dan runtime sendiri. LLVM menjadi backend awal.

| Area | Target |
|---|---|
| Memory safety | Tidak ada use-after-free, dangling reference, atau data race di safe code |
| Native performance | Eksekusi yang bisa diprediksi, zero-cost abstraction |
| Compiler innovation | Incremental compilation cepat, optimisasi lanjutan |
| Concurrency | Structured concurrency, paralelisme yang dicek statis |
| Developer experience | Boilerplate lebih sedikit, diagnostik lebih baik, ownership lebih sederhana |
| Security | Secure FFI, reproducible builds, dependency integrity |

### Prinsip yang tidak bisa ditawar

1. Safe code harus memory-safe.
2. Safe concurrent code harus data-race-free.
3. Tidak ada mandatory garbage collector.
4. Tidak ada hidden heap allocation.
5. Abstraction tidak boleh menimbulkan biaya runtime yang tidak terduga.
6. Compiler harus menolak program yang tidak bisa dibuktikan memenuhi aturan safety.

Klarifikasi: memory safety, data-race freedom, dan kebenaran logika adalah tiga masalah berbeda. Rust-X tidak menjanjikan program bebas bug.

### Engineering metrics

Semua angka performa adalah **target riset**, bukan klaim. Pengukuran wajib memakai benchmark, compiler flags, dan workload yang sama, termasuk memory dan tail latency. Tidak boleh mengklaim menang dari microbenchmark saja.

---

## 2. Fundamental language redesign

### 2.1 Ownership 2.0: Inferred Ownership System (IOS)

Alasan terbesar redesign. Borrow checker **tidak dihapus**; model interaksinya diganti menjadi inference-driven.

IOS menggabungkan:
- Ownership inference dan lifetime inference
- Borrow permission tracking
- Region-based lifetime analysis
- Compile-time alias analysis
- Pemilihan move/borrow otomatis jika tidak ambigu

**Aturan utama:** inference tidak boleh mengubah semantik program secara diam-diam. Jika ada lebih dari satu interpretasi valid dengan perilaku berbeda, compiler meminta developer menentukan intent.

**Tiga permission internal** (konsep type system, tidak wajib ditulis developer): *own* (kepemilikan penuh, boleh move/drop), *read* (shared, read-only), *write* (unique, mutable). Dekat dengan permission-based type systems dan affine types.

Compiler membangun **ownership graph** lalu membuktikan secara statis: tidak ada dangling reference, use-after-free, invalid aliasing, double free, dan data race pada safe concurrent code.

Spesifikasi lengkap: **RFC-001 Ownership Model** (`docs/rfcs/RFC-001-ownership.md`), lihat bagian 4.2.

### 2.2 Type System 2.0

Pertahankan kekuatan Rust, kurangi kompleksitas trait resolution.
- Generics + interface/trait system yang lebih sederhana
- **Refinement types** (mis. `u32 where value > 0`) agar sebagian kondisi diverifikasi di compile time
- **Effect system**: compiler tahu sebuah fungsi punya efek filesystem, I/O, dll. Berguna untuk security review dan reasoning program besar
- Compile-time evaluation

Syarat: inference harus tetap decidable dan compile time tidak boleh meledak. Higher-kinded types, effect polymorphism, dan dependent types **tidak** masuk versi pertama; tiap fitur dibuktikan terpisah.

### 2.3 Memory Management 2.0: Unified Memory Model

Tanpa mandatory GC, empat strategi alokasi:

| Strategi | Kapan |
|---|---|
| Stack | Default untuk value kecil dengan lifetime lokal |
| Region / arena | Object dengan lifecycle sama dikelola dalam satu region |
| Heap | Explicit allocator, deterministic destruction |
| Shared ownership | Reference counting / atomic ownership saat dibutuhkan |

Region tidak otomatis menyelesaikan ownership: reference yang keluar dari region tetap harus dicegah, dan destructor/cleanup harus terjamin berjalan.

### 2.4 Concurrency 2.0

Concurrency sebagai fitur bahasa, bukan sekadar library:
- Structured concurrency (`task group`: child task selesai atau dibatalkan saat scope berakhir)
- Actor model untuk isolasi mutable state, message passing
- Task isolation dan static data-race prevention
- Async/await dengan dukungan compiler native
- Low-level primitives (atomics, lock-free) tetap tersedia

Safe concurrency adalah default, tetapi program tidak dipaksa memakai actor atau async runtime.

### 2.5 Error Handling 2.0

Algebraic error types tetap, ergonomi diperbaiki dengan `throws`:
- `throws` **bukan** exception runtime yang tak terkontrol; compiler tahu error apa saja yang mungkin dan memaksa caller menanganinya
- Typed errors, propagation, contextual diagnostics, tidak ada error yang tertelan diam-diam, error aggregation opsional

### 2.6 Compiler Performance 2.0

Parallel frontend analysis, query-based incremental compilation, fine-grained dependency tracking, cached type checking dan ownership analysis, incremental codegen, fast check mode, background compilation.

### 2.7 Security 2.0 (pembeda utama)

Security masuk ke compiler dan toolchain:
- Unsafe boundary auditing
- **Explicit capability permissions**: fungsi tanpa capability (mis. filesystem) tidak bisa mengakses resource itu lewat safe API
- Dependency integrity verification, reproducible builds, compiler supply-chain attestation
- Static security analysis, verifikasi kriptografis artifacts, secure FFI boundary

### 2.8 Runtime dan ABI

Tidak ada runtime besar yang wajib: freestanding mode, no-std equivalent, async/networking runtime dan scheduler opsional, C ABI interop, WASM, optimisasi per-target. Stable ABI lintas versi bukan target MVP.

---

## 3. Arsitektur compiler

### 3.1 Pipeline

```
Source (.rx)
  ▼
Frontend ............ Lexer · Parser · AST · Macro expansion
  ▼
Semantic Engine ..... Name resolution · Type inference · Trait solving · Effect checking
  ▼
Ownership & Safety .. Ownership inference · Region analysis · Alias analysis · Data-race verification
  ▼
HIR / TIR ........... Typed intermediate representation
  ▼
Core IR ............. Explicit ownership · Explicit effects · Control flow
  ▼
Optimization ........ Inlining · Escape analysis · Devirtualization · Vectorization
  ▼
Backend ............. LLVM (awal) · Cranelift (dev builds, dievaluasi) · WASM · native (nanti)
```

### 3.2 Core IR

Backend tidak boleh menerima AST. Core IR wajib punya: explicit value ownership, explicit resource destruction, explicit control flow, typed memory operations, aliasing rules yang terdefinisi, effect boundaries yang terdefinisi, dan operasi async/task yang eksplisit. Backend tidak perlu menebak ownership dari source.

### 3.3 Query engine

Demand-driven: setiap hasil query disimpan berdasarkan fingerprint input, sehingga perubahan satu fungsi tidak memicu ulang seluruh pipeline. Untuk MVP, evaluasi **Salsa**; buat engine sendiri hanya jika profiling menunjukkan kebutuhan.

### 3.4 Teknologi

| Komponen | Pilihan |
|---|---|
| Bahasa compiler | Rust (bootstrap), target akhir self-hosting |
| Backend awal | LLVM |
| Backend dev cepat | Cranelift (setelah LLVM, diuji terhadap workload nyata) |
| Target portabel | WebAssembly |
| Parser | Handwritten recursive descent + Pratt parser untuk precedence |
| Formal model | Lean (atau Coq) |

### 3.5 Struktur repository

```
rust-x/
├─ compiler/
│  ├─ rx_lexer/        ✓ sudah ada
│  ├─ rx_syntax/       ✓ sudah ada (parser + CST)
│  ├─ rx_ast/  rx_resolve/  rx_hir/
│  ├─ rx_types/        type inference, interface solving, effects, refinement
│  ├─ rx_ownership/    IOS: ownership graph, region inference, permissions
│  ├─ rx_safety/       safety verifier (stage wajib sebelum codegen)
│  ├─ rx_coreir/       Core IR + validator
│  ├─ rx_opt/
│  ├─ rx_codegen_llvm/ rx_codegen_clif/
│  ├─ rx_query/        query engine
│  ├─ rx_diagnostics/
│  └─ rx_driver/       ✓ sudah ada (binary `rxc`)
├─ runtime/            opsional, bukan dependency compiler
├─ library/core|alloc|std
├─ formal/             model Lean untuk ownership
├─ spec/               language specification
├─ tests/ positive/ negative/ differential/ fuzz/
├─ bench/
└─ docs/rfcs/
```

Aturan dependency: compiler tidak bergantung pada `std` Rust-X; runtime bukan dependency wajib compiler; `core` harus jalan di freestanding environment; backend memakai interface stabil; **safety verifier adalah stage wajib sebelum codegen**.

---

## 4. Strategi implementasi

### 4.1 Independent compiler, Rust-inspired (Approach B)

Bukan fork rustc. Compiler baru ditulis dalam Rust, type system dan ownership engine sendiri, LLVM sebagai backend, algoritma rustc dipakai sebagai referensi riset (tanpa bergantung pada internal API rustc), compatibility layer dibangun bertahap.

### 4.2 Ownership engine adalah eksperimen pertama

Sebelum membangun banyak modul, buktikan dulu: **bisakah ownership system lebih ergonomis dari Rust tanpa menurunkan jaminan safety?** Prototype terpisah harus menangani branches, loops, closures, recursive types, partial moves, dan async suspension. Sebelum terbukti, jangan klaim bahasa ini memory-safe.

Langkah pertama: **RFC-001 Rust-X Ownership Model** dengan aturan matematis, algoritma inference, permission system, region analysis, dan test cases.

### 4.3 Formal verification

Model matematis sebelum optimisasi: operational semantics, ownership transition rules, region constraints, aliasing invariants, soundness theorem untuk safe subset (Lean/Coq). Model yang terbukti belum berarti compiler benar; hubungkan lewat translation validation atau verified components secara bertahap.

### 4.4 Validasi dan testing

Tiga lapisan: frontend validation, IR validation (optimisasi tidak mengubah observable semantics), backend validation. Unsafe operations butuh memory model yang jelas, bukan sekadar asumsi LLVM.

Setiap fitur lewat: parser, type-system, ownership, safety verification, IR validation, backend correctness, runtime, dan regression tests. Tiga jenis wajib: **positive** (program valid diterima), **negative** (program tidak aman ditolak), **differential**. Untuk memory safety ditambah property-based testing, fuzzing, dan pembuktian soundness.

---

## 5. Roadmap: 1 bulan (keputusan Rian)

Tujuh fase design doc dipadatkan ke 4 minggu dengan beberapa AI agent paralel. Urutan mengikuti saran doc: **ownership model dulu, bukan syntax**. Status semua hasil bulan pertama adalah prototype.

| Minggu | Fase doc | Fokus | Deliverable |
|---|---|---|---|
| **1** | Phase 0 + mulai Phase 2 | RFC-001 Ownership Model, language spec v0.1, threat model, benchmark baseline Rust; model Lean untuk permission rules; prototype ownership graph + region inference + constraint solver | RFC-001, `spec/`, `formal/`, prototype `rx_ownership` + test positive/negative |
| **2** | Phase 1 + Phase 2 | AST, HIR, name resolution, type checker dasar; integrasi IOS (move, drop, alias analysis); safety verifier | `rxc check` menolak program tidak aman dengan diagnostik |
| **3** | Phase 1 + 3 + 4 | Core IR + validator, LLVM codegen (fungsi, struct, memory ops); generics, interfaces, effects/capabilities, `throws`; structured concurrency + actor dasar | Executable native dari program Rust-X |
| **4** | Phase 5 + 6 (sebagian) + validasi | Incremental via Salsa, Cranelift dev mode, FFI C, LSP dasar, package manager dasar; fuzzing, differential benchmarks, profiling; architecture freeze | **Rust-X 0.1 prototype** |

Di luar bulan pertama: refinement types penuh, self-hosting, security audits, debugger support, ecosystem compatibility, soundness proof lengkap.

### Acceptance criteria

- Program aman yang valid dikompilasi menjadi executable native.
- Suite negative test (use-after-free, dangling, double free, invalid aliasing, data race) ditolak 100%.
- Safety verifier berjalan wajib sebelum codegen.
- Benchmark terdokumentasi (dataset, hardware, flags).
- Self-hosting **bukan** bukti keamanan, hanya bukti ekspresivitas.

---

## 6. Risiko

- Makin banyak fitur type system, makin sulit inference tetap predictable. Fitur ditambahkan dan dibuktikan satu per satu.
- Ownership inference adalah risiko teknis terbesar; jika prototype minggu 1–2 belum membuktikan soundness, roadmap menyesuaikan.
- Jadwal 1 bulan menghasilkan prototype; production readiness butuh validasi lanjutan.

---

## 7. Benchmark strategy

Pembanding: Rust stable, C++ modern, Zig, Go, Swift. Target: menyamai atau melampaui Rust secara konsisten pada kelas workload sasaran, bukan satu benchmark.

Benchmark khusus **Artemis Insight**: 1 juta, 10 juta, dan 100 juta telemetry events; sustained ingestion; memory under pressure; backpressure; node failure; recovery dan replay. Semua dengan dataset, hardware, dan kondisi runtime yang terdokumentasi.

---

## 8. Tiga inovasi utama

1. **Ownership inference tanpa mengorbankan soundness.**
2. **Unified memory and concurrency model**: ownership, region, async, actor isolation, dan thread safety dalam satu analisis semantik.
3. **Security-aware optimizing compiler**: compiler memahami capability, effect, memory boundary, dan dependency trust.

---

## 9. Pertanyaan terbuka

- Contoh kode di design doc asli hilang saat disalin (blok "Rust:" / "Rust-X:" kosong). Syntax konkret untuk ownership, region, `task group`, actor, `throws`, dan capability akan ditulis di RFC.
- Lisensi: MIT OR Apache-2.0 (sementara di `Cargo.toml`).

### Keputusan syntax dasar (2026-12-18)

- Ekstensi file: `.rx`.
- Binding: `let` (immutable) dan `var` (mutable), pengganti `let mut`.
- Generic dan region memakai kurung siku: `Vec[T]`, `struct Parser[region r]`; tidak ada turbofish.
- Statement diakhiri newline; `;` opsional untuk beberapa statement di satu baris. Operator di akhir baris melanjutkan ekspresi.
- Referensi ditulis sebagai permission: `read T`, `write T` (bukan `&T`/`&mut T`).
- Keputusan ownership lainnya ada di RFC-001 bagian 12.

## 10. Referensi

Rust Compiler Development Guide · Rust Compiler Overview · Rust Incremental Compilation · Polonius · LLVM Documentation · Cranelift · Lean · Miri.
