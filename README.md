# Rust-X

Fork Rust dengan redesign radikal. Lihat [docs/BLUEPRINT.md](docs/BLUEPRINT.md) untuk blueprint teknis, arsitektur compiler, roadmap, dan strategi implementasi.

## Struktur

```
compiler/
  rx_lexer/   lexer lossless
  rx_syntax/  parser + CST
  rx_ownership/ ownership checker (RFC-001, prototype)
  rx_types/   type checker dasar (primitif, struct, generic, referensi)
  rx_lower/   CST → IR ownership + diagnostik
  rx_coreir/  Core IR: slot, load/store, drop eksplisit
  rx_codegen_llvm/  backend LLVM (IR teks → clang)
  rx_driver/  binary `rxc`
formal/       model Lean untuk RFC-001
examples/     contoh program .rx
docs/         blueprint dan spesifikasi
```

## Menjalankan

```bash
cargo run -p rxc -- parse examples/hello.rx   # cetak syntax tree
cargo run -p rxc -- check examples/hello.rx   # cek error syntax + ownership
cargo run -p rxc -- modes examples/ownership/ok.rx   # lihat mode read/write/own hasil inferensi
cargo run -p rxc -- check examples/ownership/errors.rx  # contoh error ownership
cargo run -p rxc -- check examples/types/errors.rx      # contoh error tipe
cargo run -p rxc -- lex   examples/hello.rx   # cetak token
cargo run -p rxc -- run examples/codegen/demo.rx        # kompilasi ke native lewat LLVM lalu jalankan (butuh clang)
cargo run -p rxc -- run examples/codegen/methods.rx     # method + impl, mode `self` disimpulkan
cargo run -p rxc -- build examples/hello.rx -o hello    # hasilkan executable
cargo run -p rxc -- emit-llvm examples/hello.rx         # lihat LLVM IR
```

## Testing

```bash
cargo test --all
```
