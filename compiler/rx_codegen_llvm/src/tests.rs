//! End-to-end tests: Rust-X source → Core IR → LLVM IR → clang → run.
//! Skipped (with a note) when `clang` is not installed.

use super::*;
use std::process::Command;

fn clang_available() -> bool {
    let clang = std::env::var("RXC_CLANG").unwrap_or_else(|_| "clang".into());
    Command::new(clang)
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

fn compile_and_run(name: &str, src: &str) -> Option<String> {
    let p = rx_syntax::parse(src);
    assert!(p.errors.is_empty(), "syntax errors: {:?}", p.errors);
    let typed = rx_types::check(&p);
    assert!(
        typed.diagnostics.is_empty(),
        "type errors: {:?}",
        typed.diagnostics
    );
    let m = rx_coreir::lower(&p, &typed).unwrap_or_else(|d| panic!("lowering failed: {d:?}"));
    let ll = emit(&m);
    if !clang_available() {
        eprintln!("clang not found: skipping execution of {name}");
        return None;
    }
    let dir = std::env::temp_dir().join(format!("rxc-test-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let exe = dir.join(name);
    build_executable(&ll, &exe, "-O1").unwrap_or_else(|e| panic!("{e}\n--- IR ---\n{ll}"));
    let out = Command::new(&exe).output().unwrap();
    assert!(out.status.success(), "program failed: {out:?}");
    Some(String::from_utf8(out.stdout).unwrap())
}

#[test]
fn hello_example_runs() {
    let out = compile_and_run("hello", include_str!("../../../examples/hello.rx"));
    if let Some(out) = out {
        assert_eq!(out, "total: 15\n");
    }
}

#[test]
fn arithmetic_loops_and_calls() {
    let src = r#"
fn fib(n: i64) -> i64 {
    var a: i64 = 0
    var b: i64 = 1
    var i: i64 = 0
    while i < n {
        let t = a + b
        a = b
        b = t
        i += 1
    }
    return a
}

fn fact(n: u64) -> u64 {
    if n <= 1 { return 1 }
    return n * fact(n - 1)
}

fn main() {
    let f = fib(40)
    let g = fact(20)
    let neg = -7 % 3
    let half = 7.0 / 2.0
    let ok = f > 100 && !(g == 0) || false
    println("fib(40) = {f}, 20! = {g}")
    println("neg = {neg}, half = {half}, ok = {ok}")
}
"#;
    if let Some(out) = compile_and_run("arith", src) {
        assert_eq!(
            out,
            "fib(40) = 102334155, 20! = 2432902008176640000\nneg = -1, half = 3.5, ok = true\n"
        );
    }
}

#[test]
fn structs_by_pointer_and_write_mode() {
    let src = r#"
struct Point { x: i32, y: i32 }
struct Particle { pos: Point, vel: Point }

fn step(p: Particle, dt: i32) {
    p.pos.x += p.vel.x * dt
    p.pos.y += p.vel.y * dt
}

fn energy(p: read Particle) -> i32 {
    return p.vel.x * p.vel.x + p.vel.y * p.vel.y
}

fn origin() -> Point {
    return Point { x: 0, y: 0 }
}

fn main() {
    var p = Particle { pos: origin(), vel: Point { x: 1, y: -2 } }
    var t = 0
    while t < 10 {
        step(p, 1)
        t += 1
    }
    let e = energy(p)
    println("pos = ({p.pos.x}, {p.pos.y}), energy = {e}")
}
"#;
    if let Some(out) = compile_and_run("structs", src) {
        assert_eq!(out, "pos = (10, -20), energy = 5\n");
    }
}

#[test]
fn ir_contains_explicit_ownership_ops() {
    let src = "struct P { x: i32 }\nfn f(p: P) -> i32 { return p.x }\nfn main() { let p = P { x: 1 }\n let v = f(p) }";
    let p = rx_syntax::parse(src);
    let typed = rx_types::check(&p);
    let m = rx_coreir::lower(&p, &typed).unwrap();
    let main = m.funcs.iter().find(|f| f.name == "main").unwrap();
    let insts: Vec<&Inst> = main.blocks.iter().flat_map(|b| &b.insts).collect();
    assert!(insts
        .iter()
        .any(|i| matches!(i, Inst::Call { args, .. } if matches!(args[0], Arg::Ptr(..)))));
    assert!(insts.iter().any(|i| matches!(i, Inst::Drop { .. })));
}

#[test]
fn unsupported_features_are_reported() {
    let src = "fn main() { let v = Vec::new() }";
    let p = rx_syntax::parse(src);
    let typed = rx_types::check(&p);
    let err = rx_coreir::lower(&p, &typed).unwrap_err();
    assert!(
        err[0].message.contains("not supported by the backend yet"),
        "{err:?}"
    );
}

#[test]
fn methods_example_runs() {
    let src = include_str!("../../../examples/codegen/methods.rx");
    if let Some(out) = compile_and_run("methods", src) {
        assert_eq!(out, "a = 30, b = 75, ok1 = true, ok2 = false\n");
    }
}
