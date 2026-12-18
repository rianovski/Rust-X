# Formal model IOS (Lean 4)

Model formal untuk RFC-001 (Inferred Ownership System). Dicek di CI dengan `lean IOS.lean` (toolchain di `lean-toolchain`).

Status:
- ✓ Place, permission, loan, move state, dan aturan akses tabel §5.3 (straight-line code)
- ✓ Invariant I1 (unique write) + fresh loan id; lemma `inv_empty`, `inv_release`, `run_preserves_inv`
- ✓ Contoh eksekusi P4, P6, N1, N3, N4 dicek dengan `native_decide`
- ✗ `step_preserves_inv` masih `sorry` (pembuktian kasus borrow)
- ✗ Belum dimodelkan: control-flow join, loop, region/liveness §5.4, teorema soundness §5.6
