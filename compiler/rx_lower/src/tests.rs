use super::*;

fn diags(src: &str) -> Vec<String> {
    let p = rx_syntax::parse(src);
    assert!(p.errors.is_empty(), "syntax errors: {:?}", p.errors);
    check(&p)
        .diagnostics
        .into_iter()
        .map(|d| d.message)
        .collect()
}

fn sigs(src: &str) -> Vec<(String, Vec<(String, Mode)>)> {
    check(&rx_syntax::parse(src)).signatures
}

fn assert_clean(src: &str) {
    let d = diags(src);
    assert!(d.is_empty(), "unexpected diagnostics: {d:#?}");
}

fn assert_diag(src: &str, needle: &str) {
    let d = diags(src);
    assert!(
        d.iter().any(|m| m.contains(needle)),
        "expected `{needle}` in {d:#?}"
    );
}

const LIB: &str = r#"
fn show(v: Vec[i32]) {
    println(v)
}

fn fill(v: Vec[i32]) {
    v = make()
}

fn consume(v: Vec[i32]) -> Vec[i32] {
    let h = v
    return h
}
"#;

#[test]
fn modes_are_inferred_from_bodies() {
    let s = sigs(LIB);
    let get = |n: &str| s.iter().find(|(f, _)| f == n).unwrap().1.clone();
    assert_eq!(get("show"), vec![("v".to_string(), Mode::Read)]);
    assert_eq!(get("fill"), vec![("v".to_string(), Mode::Write)]);
    assert_eq!(get("consume"), vec![("v".to_string(), Mode::Own)]);
}

#[test]
fn hello_example_is_clean() {
    assert_clean(include_str!("../../../examples/hello.rx"));
}

#[test]
fn reading_twice_is_fine() {
    assert_clean(
        "fn show(v: Vec[i32]) { println(v) }
fn main() {
    let v = make()
    show(v)
    show(v)
}",
    );
}

#[test]
fn use_after_move_via_let() {
    assert_diag(
        "fn main() {
    let v = make()
    let w = v
    println(v)
}",
        "use of moved value `v`",
    );
}

#[test]
fn use_after_explicit_own() {
    assert_diag(
        "fn main() {
    let v = make()
    take(own v)
    println(v)
}",
        "use of moved value `v`",
    );
}

#[test]
fn use_after_move_into_own_param() {
    assert_diag(
        "fn keep(v: Vec[i32]) -> Vec[i32] { return v }
fn main() {
    let v = make()
    keep(v)
    println(v)
}",
        "use of moved value `v`",
    );
}

#[test]
fn copy_values_are_not_moved() {
    assert_clean(
        "fn main() {
    let a = 1
    let b = a
    let c: i32 = a + b
    println(a)
}",
    );
}

#[test]
fn maybe_moved_after_if() {
    assert_diag(
        "fn main() {
    let v = make()
    if ready() {
        let w = v
    }
    println(v)
}",
        "may have been moved",
    );
}

#[test]
fn reinit_after_move_is_fine() {
    assert_clean(
        "fn main() {
    var v = make()
    let w = v
    v = make()
    println(v)
}",
    );
}

#[test]
fn write_while_read_borrow_is_live() {
    assert_diag(
        "fn main() {
    var v = make()
    let r = read v
    v = make()
    println(r)
}",
        "cannot use `v` here",
    );
}

#[test]
fn borrow_ends_after_last_use() {
    assert_clean(
        "fn main() {
    var v = make()
    let r = read v
    println(r)
    v = make()
}",
    );
}

#[test]
fn two_write_borrows() {
    assert_diag(
        "fn main() {
    var v = make()
    let a = write v
    let b = write v
    use2(a, b)
}",
        "cannot use `v` here",
    );
}

#[test]
fn disjoint_field_borrows_are_fine() {
    assert_clean(
        "fn main() {
    var p = make()
    let a = write p.pos
    let b = write p.vel
    use2(a, b)
}",
    );
}

#[test]
fn returning_reference_to_local() {
    assert_diag(
        "fn f() -> read Vec[i32] {
    let v = make()
    return read v
}",
        "returns a reference to local `v`",
    );
}

#[test]
fn returning_reference_to_param_is_fine() {
    assert_clean(
        "fn first(v: Vec[i32]) -> read Vec[i32] {
    return read v
}",
    );
}

#[test]
fn move_inside_loop() {
    assert_diag(
        "fn main() {
    let v = make()
    while running() {
        let w = v
    }
}",
        "moved",
    );
}

#[test]
fn explicit_mode_too_weak() {
    assert_diag(
        "fn f(read v: Vec[i32]) {
    v = make()
}",
        "weaker mode",
    );
}

// ---- with type information (rx_types) ----

const SHAPES: &str = "struct Point { x: i32, y: i32 }
struct Named { name: Vec[i32], at: Point }
fn make() -> Vec[i32] { return Vec::new() }
";

#[test]
fn copy_fields_can_be_read_after_struct_is_used() {
    assert_clean(&format!(
        "{SHAPES}fn main() {{
    let p = Point {{ x: 1, y: 2 }}
    let a = p.x
    let b = p.x
    println(p)
}}"
    ));
}

#[test]
fn moving_non_copy_field_is_a_partial_move() {
    assert_diag(
        &format!(
            "{SHAPES}fn main() {{
    let n = Named {{ name: make(), at: Point {{ x: 1, y: 2 }} }}
    let taken = n.name
    println(n)
}}"
        ),
        "use of moved value `n`",
    );
}

#[test]
fn other_fields_usable_after_partial_move() {
    assert_clean(&format!(
        "{SHAPES}fn main() {{
    let n = Named {{ name: make(), at: Point {{ x: 1, y: 2 }} }}
    let taken = n.name
    let x = n.at.x
}}"
    ));
}

#[test]
fn struct_literal_moves_its_fields() {
    assert_diag(
        &format!(
            "{SHAPES}fn main() {{
    let v = make()
    let n = Named {{ name: v, at: Point {{ x: 1, y: 2 }} }}
    println(v)
}}"
        ),
        "use of moved value `v`",
    );
}

#[test]
fn struct_values_move_but_copy_structs_do_not_exist_yet() {
    // structs are never Copy for now: assigning moves
    assert_diag(
        &format!(
            "{SHAPES}fn main() {{
    let p = Point {{ x: 1, y: 2 }}
    let q = p
    println(p)
}}"
        ),
        "use of moved value `p`",
    );
}

#[test]
fn typed_call_result_is_copy() {
    assert_clean(
        "fn len(v: Vec[i32]) -> usize { return 0 }
fn make() -> Vec[i32] { return Vec::new() }
fn main() {
    let v = make()
    let n = len(v)
    let m = n
    println(n)
}",
    );
}

const COUNTER: &str = "struct Counter { n: i64, label: String }
impl Counter {
    fn new(label: String) -> Counter { return Counter { n: 0, label } }
    fn get(self) -> i64 { return self.n }
    fn bump(self) { self.n += 1 }
    fn into_label(self) -> String { return self.label }
}
";

#[test]
fn method_receiver_modes_are_inferred() {
    let s = sigs(COUNTER);
    let get = |n: &str| s.iter().find(|(f, _)| f == n).unwrap().1.clone();
    assert_eq!(get("Counter::get"), vec![("self".to_string(), Mode::Read)]);
    assert_eq!(
        get("Counter::bump"),
        vec![("self".to_string(), Mode::Write)]
    );
    assert_eq!(
        get("Counter::into_label"),
        vec![("self".to_string(), Mode::Own)]
    );
}

#[test]
fn method_calls_follow_receiver_modes() {
    assert_clean(&format!(
        "{COUNTER}fn main() {{
    var c = Counter::new(\"a\")
    c.bump()
    let n = c.get()
    let l = c.into_label()
}}"
    ));
    assert_diag(
        &format!(
            "{COUNTER}fn main() {{
    var c = Counter::new(\"a\")
    let l = c.into_label()
    c.bump()
}}"
        ),
        "moved",
    );
}

#[test]
fn same_place_cannot_be_passed_twice_for_writing() {
    let lib = "struct P { a: i64 }
fn both(x: P, y: P) { x.a += y.a }
fn look(x: P, y: P) -> i64 { return x.a + y.a }
";
    assert_diag(
        &format!("{lib}fn main() {{ var p = P {{ a: 1 }}\n both(p, p) }}"),
        "passed twice",
    );
    // two reads of the same place are fine
    assert_clean(&format!(
        "{lib}fn main() {{ var p = P {{ a: 1 }}\n let n = look(p, p) }}"
    ));
    // a receiver aliasing an argument
    assert_diag(
        &format!(
            "{COUNTER}fn take(c: Counter, d: Counter) {{ c.bump()\n let n = d.get() }}
fn main() {{ var c = Counter::new(\"a\")\n take(c, c) }}"
        ),
        "passed twice",
    );
}
