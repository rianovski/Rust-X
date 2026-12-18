use super::*;

fn errors(src: &str) -> Vec<String> {
    let p = rx_syntax::parse(src);
    assert!(p.errors.is_empty(), "syntax errors: {:?}", p.errors);
    check(&p)
        .diagnostics
        .into_iter()
        .map(|d| d.message)
        .collect()
}

fn assert_ok(src: &str) {
    let e = errors(src);
    assert!(e.is_empty(), "unexpected type errors: {e:#?}");
}

fn assert_err(src: &str, needle: &str) {
    let e = errors(src);
    assert!(
        e.iter().any(|m| m.contains(needle)),
        "expected `{needle}` in {e:#?}"
    );
}

#[test]
fn hello_example_typechecks() {
    assert_ok(include_str!("../../../examples/hello.rx"));
}

#[test]
fn ownership_examples_typecheck() {
    assert_ok(include_str!("../../../examples/ownership/ok.rx"));
    assert_ok(include_str!("../../../examples/ownership/errors.rx"));
}

#[test]
fn literals_and_inference() {
    assert_ok(
        "fn f() {
    let a = 1
    let b: u8 = 2
    let c = 1.5
    let d: f64 = c
    let e: f32 = 2.5
    let s = \"halo\"
    let t = true && a < 3
}",
    );
}

#[test]
fn let_annotation_mismatch() {
    assert_err(
        "fn f() { let a: bool = 1 }",
        "expected `bool`, found `{integer}`",
    );
}

#[test]
fn arithmetic_on_bool() {
    assert_err("fn f() { let a = true + 1 }", "cannot apply arithmetic");
}

#[test]
fn condition_must_be_bool() {
    assert_err("fn f() { if 1 { g() } }", "expected `bool`");
}

#[test]
fn unknown_name_and_function() {
    assert_err("fn f() { let a = b }", "cannot find value `b`");
    assert_err("fn f() { nope(1) }", "cannot find function `nope`");
}

#[test]
fn call_arity_and_argument_types() {
    let lib = "fn add(a: i32, b: i32) -> i32 { return a + b }\n";
    assert_err(
        &format!("{lib}fn f() {{ add(1) }}"),
        "takes 2 argument(s) but 1 were given",
    );
    assert_err(
        &format!("{lib}fn f() {{ add(1, true) }}"),
        "argument `b` of `add`: expected `i32`, found `bool`",
    );
    assert_ok(&format!("{lib}fn f() {{ let x: i32 = add(1, 2) }}"));
}

#[test]
fn return_type_mismatch() {
    assert_err(
        "fn f() -> i32 { return true }",
        "expected return type `i32`, found `bool`",
    );
    assert_ok("fn f() -> i64 { return 5 }");
}

#[test]
fn structs_fields_and_literals() {
    let lib = "struct Point { x: i32, y: i32 }\nstruct Line { a: Point, b: Point }\n";
    assert_ok(&format!(
        "{lib}fn f() {{
    let y = 2
    let p = Point {{ x: 1, y }}
    let l = Line {{ a: p, b: Point {{ x: 0, y: 0 }} }}
    let n: i32 = l.a.x + l.b.y
}}"
    ));
    assert_err(
        &format!("{lib}fn f() {{ let p = Point {{ x: 1 }} }}"),
        "missing field(s) in `Point`: y",
    );
    assert_err(
        &format!("{lib}fn f() {{ let p = Point {{ x: 1, y: 2, z: 3 }} }}"),
        "has no field `z`",
    );
    assert_err(
        &format!("{lib}fn f() {{ let p = Point {{ x: true, y: 2 }} }}"),
        "field `x`: expected `i32`",
    );
    assert_err(
        &format!("{lib}fn f(p: Point) {{ let z = p.z }}"),
        "no field `z` on type `Point`",
    );
}

#[test]
fn unknown_type() {
    assert_err("fn f(x: Foo) { }", "unknown type `Foo`");
}

#[test]
fn references_and_auto_borrow() {
    assert_ok(
        "struct Buf { n: i32 }
fn show(b: read Buf) -> i32 { return b.n }
fn f() {
    let b = Buf { n: 1 }
    let r = read b
    let x: i32 = show(b)
    let y: i32 = show(r)
}",
    );
}

#[test]
fn copy_classification() {
    assert!(Ty::Prim("i32").is_copy());
    assert!(Ty::Ref {
        write: false,
        inner: Box::new(Ty::Named("Vec".into(), vec![]))
    }
    .is_copy());
    assert!(!Ty::Ref {
        write: true,
        inner: Box::new(Ty::Prim("i32"))
    }
    .is_copy());
    assert!(!Ty::Named("Point".into(), vec![]).is_copy());
}

#[test]
fn std_paths_are_unknown_not_errors() {
    assert_ok("fn make() -> Vec[i32] { return Vec::new() }");
}

const METHODS: &str = "struct Counter { n: i64 }
impl Counter {
    fn new(start: i64) -> Counter { return Counter { n: start } }
    fn get(self) -> i64 { return self.n }
    fn add(self, by: i64) { self.n += by }
}
";

#[test]
fn methods_and_associated_functions() {
    let src = format!(
        "{METHODS}fn main() {{
    var c = Counter::new(1)
    c.add(2)
    let v: i64 = c.get()
}}"
    );
    assert_ok(&src);
    let p = rx_syntax::parse(&src);
    let t = check(&p);
    let mut m: Vec<&String> = t.methods.values().collect();
    m.sort();
    assert_eq!(m, ["Counter::add", "Counter::get"]);
}

#[test]
fn method_errors() {
    assert_err(
        &format!("{METHODS}fn main() {{ let c = Counter::new(1)\n c.reset() }}"),
        "no method `reset` on type `Counter`",
    );
    assert_err(
        &format!("{METHODS}fn main() {{ let c = Counter::make() }}"),
        "no function `make` on type `Counter`",
    );
    assert_err(
        &format!("{METHODS}fn main() {{ let c = Counter::new(1)\n c.add(true) }}"),
        "argument `by` of `Counter::add`",
    );
    assert_err(
        &format!("{METHODS}fn main() {{ let c = Counter::new(1)\n let b: bool = c.get() }}"),
        "expected `bool`",
    );
    assert_err(
        "impl Nope { fn f(self) {} }",
        "`impl` for unknown struct `Nope`",
    );
}
