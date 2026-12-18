# Rust-X

Fork Rust dengan redesign radikal. Lihat [docs/BLUEPRINT.md](docs/BLUEPRINT.md) untuk blueprint teknis, arsitektur compiler, roadmap, dan strategi implementasi.

## Struktur

```
compiler/
  rx_lexer/   lexer lossless
  rx_syntax/  parser + CST
  rx_driver/  binary `rxc`
examples/     contoh program .rx
docs/         blueprint dan spesifikasi
```

## Menjalankan

```bash
cargo run -p rxc -- parse examples/hello.rx   # cetak syntax tree
cargo run -p rxc -- check examples/hello.rx   # cek error syntax
cargo run -p rxc -- lex   examples/hello.rx   # cetak token
```

## Testing

```bash
cargo test --all
```
