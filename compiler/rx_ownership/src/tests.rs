//! Positive (P) and negative (N) cases from RFC-001 §9, written in the
//! prototype IR. Locals are numbered by hand; comments show the Rust-X source.

use super::*;
use BorrowKind as B;
use Stmt::*;

fn p(l: Local) -> Place {
    Place::local(l)
}

fn block(stmts: Vec<Stmt>, term: Terminator) -> Block {
    Block { stmts, term }
}

fn ret(stmts: Vec<Stmt>) -> Block {
    block(stmts, Terminator::Return(None))
}

fn func(name: &str, params: Vec<(Local, Option<Mode>)>, blocks: Vec<Block>) -> Function {
    Function {
        name: name.into(),
        params,
        blocks,
    }
}

fn run(fns: Vec<Function>) -> Analysis {
    analyze(&Program { fns })
}

fn kinds(a: &Analysis) -> Vec<ErrorKind> {
    a.errors.iter().map(|e| e.kind.clone()).collect()
}

fn assert_ok(a: &Analysis) {
    assert!(a.errors.is_empty(), "unexpected errors: {:#?}", a.errors);
}

fn assert_err(a: &Analysis, k: ErrorKind) {
    assert!(kinds(a).contains(&k), "expected {k:?}, got {:#?}", a.errors);
}

// fn len(v) { read v }   fn len_mut(v) { write v }   fn keep(v) { move v }
fn reader() -> Function {
    func("len", vec![(0, None)], vec![ret(vec![Read(p(0))])])
}
fn writer() -> Function {
    func("push1", vec![(0, None)], vec![ret(vec![Write(p(0))])])
}
fn consumer() -> Function {
    func(
        "keep",
        vec![(0, None)],
        vec![ret(vec![
            Init(p(1)),
            Move {
                src: p(0),
                dst: Some(p(1).field(0)),
            },
        ])],
    )
}

// ---------------------------------------------------------------- positive

#[test]
fn p1_read_mode_inferred_and_value_still_usable() {
    // let v = ..; len(v); len(v)
    let main = func(
        "main",
        vec![],
        vec![ret(vec![
            Init(p(0)),
            Call {
                callee: 0,
                args: vec![p(0)],
            },
            Call {
                callee: 0,
                args: vec![p(0)],
            },
        ])],
    );
    let a = run(vec![reader(), main]);
    assert_eq!(a.modes[0], vec![Mode::Read]);
    assert_ok(&a);
}

#[test]
fn p2_write_mode_inferred() {
    let main = func(
        "main",
        vec![],
        vec![ret(vec![
            Init(p(0)),
            Call {
                callee: 0,
                args: vec![p(0)],
            },
            Read(p(0)),
        ])],
    );
    let a = run(vec![writer(), main]);
    assert_eq!(a.modes[0], vec![Mode::Write]);
    assert_ok(&a);
}

#[test]
fn p3_own_mode_inferred() {
    let a = run(vec![consumer()]);
    assert_eq!(a.modes[0], vec![Mode::Own]);
    assert_ok(&a);
}

#[test]
fn p4_partial_borrow_of_disjoint_fields() {
    // let r = write p.pos; read p.vel; use r
    let f = func(
        "step",
        vec![(0, None)],
        vec![ret(vec![
            Borrow {
                dst: 1,
                kind: B::Write,
                place: p(0).field(0),
            },
            Read(p(0).field(1)),
            UseRef(1),
        ])],
    );
    let a = run(vec![f]);
    assert_eq!(a.modes[0], vec![Mode::Write]);
    assert_ok(&a);
}

#[test]
fn p6_loan_ends_after_last_use() {
    // let r = read v; print(r); v.push(1)
    let f = func(
        "f",
        vec![],
        vec![ret(vec![
            Init(p(0)),
            Borrow {
                dst: 1,
                kind: B::Read,
                place: p(0),
            },
            UseRef(1),
            Write(p(0)),
        ])],
    );
    assert_ok(&run(vec![f]));
}

#[test]
fn p7_move_in_branch_then_reinit() {
    // if c { consume(v); v = new() }; show(v)
    let f = func(
        "f",
        vec![],
        vec![
            block(vec![Init(p(0))], Terminator::Goto(vec![1, 2])),
            block(
                vec![
                    Move {
                        src: p(0),
                        dst: None,
                    },
                    Init(p(0)),
                ],
                Terminator::Goto(vec![2]),
            ),
            ret(vec![Read(p(0))]),
        ],
    );
    assert_ok(&run(vec![f]));
}

#[test]
fn p8_region_values_used_inside_region() {
    // region r { let a in r; let b in r; a.next = read b; use(a.next) }
    let f = func(
        "f",
        vec![],
        vec![ret(vec![
            Init(p(0)),
            Init(p(1)),
            Borrow {
                dst: 2,
                kind: B::Read,
                place: p(1),
            },
            UseRef(2),
            StorageDead(2),
            StorageDead(1),
            StorageDead(0),
        ])],
    );
    assert_ok(&run(vec![f]));
}

#[test]
fn p9_two_shared_borrows_at_once() {
    let f = func(
        "f",
        vec![],
        vec![ret(vec![
            Init(p(0)),
            Borrow {
                dst: 1,
                kind: B::Read,
                place: p(0),
            },
            Borrow {
                dst: 2,
                kind: B::Read,
                place: p(0),
            },
            UseRef(1),
            UseRef(2),
        ])],
    );
    assert_ok(&run(vec![f]));
}

#[test]
fn p10_mutual_recursion_converges_to_read() {
    // fn even(v) { read v; odd(v) }   fn odd(v) { even(v) }
    let even = func(
        "even",
        vec![(0, None)],
        vec![ret(vec![
            Read(p(0)),
            Call {
                callee: 1,
                args: vec![p(0)],
            },
        ])],
    );
    let odd = func(
        "odd",
        vec![(0, None)],
        vec![ret(vec![Call {
            callee: 0,
            args: vec![p(0)],
        }])],
    );
    let a = run(vec![even, odd]);
    assert_eq!(a.modes, vec![vec![Mode::Read], vec![Mode::Read]]);
    assert_ok(&a);
}

#[test]
fn p10b_recursion_propagates_write() {
    let a_fn = func(
        "a",
        vec![(0, None)],
        vec![ret(vec![Call {
            callee: 1,
            args: vec![p(0)],
        }])],
    );
    let b_fn = func(
        "b",
        vec![(0, None)],
        vec![ret(vec![
            Write(p(0)),
            Call {
                callee: 0,
                args: vec![p(0)],
            },
        ])],
    );
    let a = run(vec![a_fn, b_fn]);
    assert_eq!(a.modes, vec![vec![Mode::Write], vec![Mode::Write]]);
}

#[test]
fn returning_borrow_of_parameter_is_fine() {
    // fn first(xs) -> read T { read xs.0 }
    let f = func(
        "first",
        vec![(0, None)],
        vec![block(
            vec![Borrow {
                dst: 1,
                kind: B::Read,
                place: p(0).field(0),
            }],
            Terminator::Return(Some(1)),
        )],
    );
    let a = run(vec![f]);
    assert_eq!(a.modes[0], vec![Mode::Read]);
    assert_ok(&a);
}

// ---------------------------------------------------------------- negative

#[test]
fn n1_use_after_move() {
    // consume(v); show(v)
    let main = func(
        "main",
        vec![],
        vec![ret(vec![
            Init(p(0)),
            Call {
                callee: 0,
                args: vec![p(0)],
            },
            Call {
                callee: 1,
                args: vec![p(0)],
            },
        ])],
    );
    let a = run(vec![consumer(), reader(), main]);
    assert_err(&a, ErrorKind::UseOfMoved);
}

#[test]
fn n2_dangling_return() {
    // fn f() -> read i32 { let x = 1; read x }
    let f = func(
        "f",
        vec![],
        vec![block(
            vec![
                Init(p(0)),
                Borrow {
                    dst: 1,
                    kind: B::Read,
                    place: p(0),
                },
            ],
            Terminator::Return(Some(1)),
        )],
    );
    assert_err(&run(vec![f]), ErrorKind::ReturnsLocalReference);
}

#[test]
fn n3_write_while_read_borrow_live() {
    let f = func(
        "f",
        vec![],
        vec![ret(vec![
            Init(p(0)),
            Borrow {
                dst: 1,
                kind: B::Read,
                place: p(0),
            },
            Write(p(0)),
            UseRef(1),
        ])],
    );
    assert_err(&run(vec![f]), ErrorKind::ConflictingBorrow);
}

#[test]
fn n4_two_overlapping_write_borrows() {
    let f = func(
        "f",
        vec![],
        vec![ret(vec![
            Init(p(0)),
            Borrow {
                dst: 1,
                kind: B::Write,
                place: p(0),
            },
            Borrow {
                dst: 2,
                kind: B::Write,
                place: p(0).field(0),
            },
            UseRef(1),
            UseRef(2),
        ])],
    );
    assert_err(&run(vec![f]), ErrorKind::ConflictingBorrow);
}

#[test]
fn n5_move_while_borrowed() {
    let f = func(
        "f",
        vec![],
        vec![ret(vec![
            Init(p(0)),
            Borrow {
                dst: 1,
                kind: B::Read,
                place: p(0),
            },
            Move {
                src: p(0),
                dst: None,
            },
            UseRef(1),
        ])],
    );
    assert_err(&run(vec![f]), ErrorKind::ConflictingBorrow);
}

#[test]
fn n6_maybe_moved_after_branch() {
    // if c { consume(v) }; show(v)
    let f = func(
        "f",
        vec![],
        vec![
            block(vec![Init(p(0))], Terminator::Goto(vec![1, 2])),
            block(
                vec![Move {
                    src: p(0),
                    dst: None,
                }],
                Terminator::Goto(vec![2]),
            ),
            ret(vec![Read(p(0))]),
        ],
    );
    assert_err(&run(vec![f]), ErrorKind::MaybeMoved);
}

#[test]
fn n7_reference_escapes_region() {
    // let out; region r { let n in r; out = read n }; print(out)
    let f = func(
        "f",
        vec![],
        vec![ret(vec![
            Init(p(0)),
            Borrow {
                dst: 1,
                kind: B::Read,
                place: p(0),
            },
            CopyRef { dst: 2, src: 1 },
            StorageDead(0),
            UseRef(2),
        ])],
    );
    assert_err(&run(vec![f]), ErrorKind::DroppedWhileBorrowed);
}

#[test]
fn n8_double_drop() {
    let f = func(
        "f",
        vec![],
        vec![ret(vec![Init(p(0)), Drop(p(0)), Drop(p(0))])],
    );
    assert_err(&run(vec![f]), ErrorKind::UseOfMoved);
}

#[test]
fn n_use_of_partially_moved_struct() {
    // move s.0; read s
    let f = func(
        "f",
        vec![],
        vec![ret(vec![
            Init(p(0)),
            Move {
                src: p(0).field(0),
                dst: None,
            },
            Read(p(0)),
        ])],
    );
    assert_err(&run(vec![f]), ErrorKind::UseOfMoved);
}

#[test]
fn p_loop_reborrow_each_iteration() {
    // loop { write v; let r = write v; use r }
    let f = func(
        "f",
        vec![],
        vec![
            block(vec![Init(p(0))], Terminator::Goto(vec![1])),
            block(
                vec![
                    Write(p(0)),
                    Borrow {
                        dst: 1,
                        kind: B::Write,
                        place: p(0),
                    },
                ],
                Terminator::Goto(vec![2]),
            ),
            block(vec![UseRef(1)], Terminator::Goto(vec![1, 3])),
            ret(vec![]),
        ],
    );
    // r is re-assigned in bb1 before bb2 uses it again, so the loan from the
    // previous iteration is dead at the write. Accepted.
    assert_ok(&run(vec![f]));
}

#[test]
fn n_loop_carried_borrow_used_after_write() {
    // let r = read v; loop { write v; use r }
    let f = func(
        "f",
        vec![],
        vec![
            block(
                vec![
                    Init(p(0)),
                    Borrow {
                        dst: 1,
                        kind: B::Read,
                        place: p(0),
                    },
                ],
                Terminator::Goto(vec![1]),
            ),
            block(vec![Write(p(0)), UseRef(1)], Terminator::Goto(vec![1, 2])),
            ret(vec![]),
        ],
    );
    assert_err(&run(vec![f]), ErrorKind::ConflictingBorrow);
}

#[test]
fn explicit_mode_too_weak() {
    // fn f(read v) { v.push(1) }
    let f = func(
        "f",
        vec![(0, Some(Mode::Read))],
        vec![ret(vec![Write(p(0))])],
    );
    assert_err(&run(vec![f]), ErrorKind::ExplicitModeTooWeak);
}
