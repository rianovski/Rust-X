//! Lowering from the Rust-X CST to the ownership IR of `rx_ownership`, and
//! user-facing ownership diagnostics.
//!
//! Types come from `rx_types`: a local or field is `Copy` if its type is.
//! Where the type checker does not know a type yet (`Unknown`), these
//! approximations apply:
//!
//! - A local of unknown type is `Copy` if it is bound to a literal /
//!   arithmetic expression / another `Copy` local.
//! - A field of unknown type is read, never moved.
//! - Method calls (`v.push(1)`) only read their receiver.
//! - Calls to unknown functions (e.g. `println`) only read their arguments.
//! - A reference returned from a call carries no loans yet.

use rx_lexer::{Token, TokenKind as T};
use rx_ownership::{
    analyze, Block, BorrowKind, ErrorKind, Function, Local, Mode, Place, Program, Stmt, Terminator,
};
use rx_syntax::{Element, Node, NodeKind as N, Parse};
use rx_types::{Ty, Typed};
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub offset: usize,
    pub message: String,
}

pub struct Checked {
    pub diagnostics: Vec<Diagnostic>,
    /// For every function: name and `(param name, inferred mode)` for each
    /// non-`Copy` parameter.
    pub signatures: Vec<(String, Vec<(String, Mode)>)>,
}

/// Lowers a parsed file and runs the ownership checker on it.
pub fn check(parse: &Parse) -> Checked {
    let typed = rx_types::check(parse);
    check_typed(parse, &typed)
}

/// Like [`check`], with type information computed by the caller.
pub fn check_typed(parse: &Parse, typed: &Typed) -> Checked {
    let lowered = lower(parse, typed);
    let program = Program {
        fns: lowered.iter().map(|l| l.ir.clone()).collect(),
    };
    let analysis = analyze(&program);

    let mut diagnostics = Vec::new();
    for e in &analysis.errors {
        let Some(lf) = lowered.iter().find(|l| l.ir.name == e.function) else {
            continue;
        };
        let offset = lf.span(e.block, e.stmt);
        let what = e.place.as_ref().map(|p| lf.describe(p)).unwrap_or_default();
        let message = match e.kind {
            ErrorKind::UseOfMoved => format!("use of moved value `{what}`"),
            ErrorKind::MaybeMoved => format!("`{what}` may have been moved on some path"),
            ErrorKind::ConflictingBorrow => {
                format!("cannot use `{what}` here: it is borrowed and the borrow is used later")
            }
            ErrorKind::DroppedWhileBorrowed => {
                format!("`{what}` goes out of scope while it is still borrowed")
            }
            ErrorKind::ReturnsLocalReference => {
                format!("returns a reference to local `{what}`, which is dropped at return")
            }
            ErrorKind::AliasedArguments => format!(
                "`{what}` is passed twice to the same call, and at least one parameter changes or takes it"
            ),
            ErrorKind::ExplicitModeTooWeak => {
                format!("parameter `{what}` is declared with a weaker mode than its body needs")
            }
        };
        let d = Diagnostic { offset, message };
        if !diagnostics.contains(&d) {
            diagnostics.push(d);
        }
    }
    diagnostics.sort_by_key(|d| d.offset);

    let signatures = lowered
        .iter()
        .enumerate()
        .map(|(fi, l)| {
            let params =
                l.ir.params
                    .iter()
                    .enumerate()
                    .map(|(pi, (local, _))| (l.locals[*local].name.clone(), analysis.modes[fi][pi]))
                    .collect();
            (l.ir.name.clone(), params)
        })
        .collect();

    Checked {
        diagnostics,
        signatures,
    }
}

// ---------------------------------------------------------------------------
// CST helpers
// ---------------------------------------------------------------------------

fn child_nodes(n: &Node) -> impl Iterator<Item = &Node> {
    n.children.iter().filter_map(|c| match c {
        Element::Node(n) => Some(n),
        _ => None,
    })
}

fn child_tokens(n: &Node) -> impl Iterator<Item = &Token> {
    n.children.iter().filter_map(|c| match c {
        Element::Token(t) if !t.kind.is_trivia() && t.kind != T::Newline => Some(t),
        _ => None,
    })
}

fn first_node(n: &Node, kind: N) -> Option<&Node> {
    child_nodes(n).find(|c| c.kind == kind)
}

fn start_offset(n: &Node) -> usize {
    for c in &n.children {
        match c {
            Element::Token(t) if !t.kind.is_trivia() && t.kind != T::Newline => return t.start,
            Element::Node(n) => return start_offset(n),
            _ => {}
        }
    }
    0
}

const PRIMITIVES: &[&str] = &[
    "i8", "i16", "i32", "i64", "i128", "isize", "u8", "u16", "u32", "u64", "u128", "usize", "f32",
    "f64", "bool", "char", "str",
];

fn type_is_copy(ty: &Node, src: &str) -> bool {
    match ty.kind {
        // `read T` is a shared reference, which is Copy
        N::RefType => child_tokens(ty)
            .next()
            .is_some_and(|t| t.text(src) == "read"),
        N::TypePath => child_tokens(ty).next().is_some_and(|t| {
            PRIMITIVES.contains(&t.text(src)) && first_node(ty, N::TypeArgs).is_none()
        }),
        _ => false,
    }
}

fn is_type(n: &Node) -> bool {
    matches!(n.kind, N::TypePath | N::RefType)
}

// ---------------------------------------------------------------------------
// Lowering
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct LocalInfo {
    name: String,
    copy: bool,
    is_ref: bool,
    ty: Ty,
}

struct FnSig {
    index: usize,
    /// For each source parameter: is it Copy?
    param_copy: Vec<bool>,
    returns_copy: bool,
}

pub struct LoweredFn {
    ir: Function,
    locals: Vec<LocalInfo>,
    spans: HashMap<(usize, usize), usize>,
    fields: Vec<String>,
}

impl LoweredFn {
    fn span(&self, block: usize, stmt: usize) -> usize {
        self.spans.get(&(block, stmt)).copied().unwrap_or(0)
    }
    fn describe(&self, p: &Place) -> String {
        let mut s = self
            .locals
            .get(p.local)
            .map(|l| l.name.clone())
            .unwrap_or_else(|| format!("_{}", p.local));
        for f in &p.path {
            s.push('.');
            s.push_str(
                self.fields
                    .get(*f as usize)
                    .map(String::as_str)
                    .unwrap_or("?"),
            );
        }
        s
    }
}

/// The result of lowering an expression.
#[derive(Debug, Clone)]
enum Operand {
    Place(Place),
    Ref(Local),
    Value { copy: bool },
}

struct Lowerer<'a> {
    src: &'a str,
    typed: &'a Typed,
    sigs: &'a HashMap<String, FnSig>,
    fields: &'a mut Vec<String>,
    locals: Vec<LocalInfo>,
    scope: HashMap<String, Local>,
    blocks: Vec<Block>,
    cur: usize,
    spans: HashMap<(usize, usize), usize>,
    span: usize,
}

pub fn lower(parse: &Parse, typed: &Typed) -> Vec<LoweredFn> {
    let src = parse.src.as_str();
    let decls = parse.fn_decls();

    let mut sigs = HashMap::new();
    for (index, d) in decls.iter().enumerate() {
        let (f, name) = (d.node, d.name.clone());
        let typed_params = typed.fns.get(&name).map(|s| &s.params);
        let param_copy = first_node(f, N::ParamList)
            .map(|pl| {
                child_nodes(pl)
                    .filter(|p| p.kind == N::Param)
                    .enumerate()
                    .map(|(i, p)| match typed_params.and_then(|ps| ps.get(i)) {
                        Some((_, t)) if *t != Ty::Unknown => t.is_copy(),
                        _ => child_nodes(p)
                            .find(|n| is_type(n))
                            .is_some_and(|t| type_is_copy(t, src)),
                    })
                    .collect()
            })
            .unwrap_or_default();
        let returns_copy = match typed.fns.get(&name).map(|s| &s.ret) {
            Some(Ty::Unknown) | None => first_node(f, N::RetType)
                .and_then(|r| child_nodes(r).find(|n| is_type(n)))
                .is_none_or(|t| type_is_copy(t, src)),
            Some(t) => t.is_copy(),
        };
        sigs.insert(
            name,
            FnSig {
                index,
                param_copy,
                returns_copy,
            },
        );
    }

    let mut fields = Vec::new();
    decls
        .iter()
        .map(|d| lower_fn(d.node, d.name.clone(), src, typed, &sigs, &mut fields))
        .collect()
}

fn lower_fn(
    f: &Node,
    name: String,
    src: &str,
    typed: &Typed,
    sigs: &HashMap<String, FnSig>,
    fields: &mut Vec<String>,
) -> LoweredFn {
    let mut lw = Lowerer {
        src,
        typed,
        sigs,
        fields,
        locals: vec![],
        scope: HashMap::new(),
        blocks: vec![Block {
            stmts: vec![],
            term: Terminator::Return(None),
        }],
        cur: 0,
        spans: HashMap::new(),
        span: start_offset(f),
    };

    let mut params = Vec::new();
    if let Some(pl) = first_node(f, N::ParamList) {
        for p in child_nodes(pl).filter(|p| p.kind == N::Param) {
            let toks: Vec<&Token> = child_tokens(p).collect();
            let (mode, name_tok) = match toks.as_slice() {
                [m, n, ..] if m.kind == T::Ident && n.kind == T::Ident => {
                    let mode = match m.text(src) {
                        "read" => Some(Mode::Read),
                        "write" => Some(Mode::Write),
                        _ => Some(Mode::Own),
                    };
                    (mode, *n)
                }
                [n, ..] => (None, *n),
                [] => continue,
            };
            let ty = child_nodes(p).find(|n| is_type(n));
            let tty = typed
                .bindings
                .get(&name_tok.start)
                .cloned()
                .unwrap_or(Ty::Unknown);
            let (copy, is_ref) = match &tty {
                Ty::Unknown => (
                    ty.is_some_and(|t| type_is_copy(t, src)),
                    ty.is_some_and(|t| t.kind == N::RefType),
                ),
                t => (t.is_copy(), matches!(t, Ty::Ref { .. })),
            };
            let local = lw.new_local(name_tok.text(src), copy, is_ref, tty);
            if !copy && !is_ref {
                params.push((local, mode));
            }
        }
    }

    if let Some(body) = first_node(f, N::Block) {
        lw.block(body);
    }
    // implicit drops at the end of the function body, in reverse order
    let end = lw.locals.len();
    for l in (0..end).rev() {
        if !lw.locals[l].is_ref {
            lw.push(Stmt::StorageDead(l));
        }
    }

    LoweredFn {
        ir: Function {
            name,
            params,
            blocks: lw.blocks,
        },
        locals: lw.locals,
        spans: lw.spans,
        fields: lw.fields.clone(),
    }
}

impl Lowerer<'_> {
    fn new_local(&mut self, name: &str, copy: bool, is_ref: bool, ty: Ty) -> Local {
        let l = self.locals.len();
        self.locals.push(LocalInfo {
            name: name.to_string(),
            copy,
            is_ref,
            ty,
        });
        self.scope.insert(name.to_string(), l);
        l
    }

    fn temp(&mut self, copy: bool, is_ref: bool) -> Local {
        let l = self.locals.len();
        self.locals.push(LocalInfo {
            name: format!("<temp {l}>"),
            copy,
            is_ref,
            ty: Ty::Unknown,
        });
        l
    }

    fn push(&mut self, s: Stmt) {
        let idx = self.blocks[self.cur].stmts.len();
        self.spans.insert((self.cur, idx), self.span);
        self.blocks[self.cur].stmts.push(s);
    }

    fn new_block(&mut self) -> usize {
        self.blocks.push(Block {
            stmts: vec![],
            term: Terminator::Return(None),
        });
        self.blocks.len() - 1
    }

    fn goto(&mut self, targets: Vec<usize>) {
        self.blocks[self.cur].term = Terminator::Goto(targets);
    }

    fn field(&mut self, name: &str) -> u32 {
        if let Some(i) = self.fields.iter().position(|f| f == name) {
            return i as u32;
        }
        self.fields.push(name.to_string());
        (self.fields.len() - 1) as u32
    }

    fn text(&self, t: &Token) -> &str {
        t.text(self.src)
    }

    // ---- statements ----

    fn block(&mut self, b: &Node) {
        for s in child_nodes(b) {
            self.span = start_offset(s);
            match s.kind {
                N::LetStmt => self.let_stmt(s),
                N::ReturnStmt => self.return_stmt(s),
                N::ExprStmt => {
                    if let Some(e) = child_nodes(s).next() {
                        let op = self.expr(e);
                        self.read(op);
                    }
                }
                _ => {}
            }
        }
    }

    fn let_stmt(&mut self, s: &Node) {
        let name_tok = child_tokens(s).find(|t| t.kind == T::Ident).copied();
        let name = name_tok
            .map(|t| self.text(&t).to_string())
            .unwrap_or_default();
        let tty = name_tok
            .and_then(|t| self.typed.bindings.get(&t.start).cloned())
            .unwrap_or(Ty::Unknown);
        let ty = child_nodes(s).find(|n| is_type(n));
        let init = child_nodes(s).find(|n| !is_type(n));
        let op = init.map(|e| self.expr(e));
        let ty_copy = ty.is_some_and(|t| type_is_copy(t, self.src));
        let op_copy = match &op {
            Some(Operand::Value { copy }) => *copy,
            Some(Operand::Place(p)) => self.place_is_copy(p),
            Some(Operand::Ref(_)) => true,
            None => false,
        };
        let op_is_ref = matches!(op, Some(Operand::Ref(_)));
        let (copy, is_ref) = match &tty {
            Ty::Unknown => (
                ty_copy || op_copy,
                op_is_ref || ty.is_some_and(|t| t.kind == N::RefType),
            ),
            t => (t.is_copy(), op_is_ref || matches!(t, Ty::Ref { .. })),
        };
        self.span = start_offset(s);
        let dst = self.new_local(&name, copy, is_ref, tty);
        if let Some(op) = op {
            self.move_into(op, dst);
        }
    }

    fn return_stmt(&mut self, s: &Node) {
        let op = child_nodes(s).next().map(|e| self.expr(e));
        self.span = start_offset(s);
        let ret = match op {
            Some(Operand::Ref(r)) => Some(r),
            Some(op) => {
                self.consume(op);
                None
            }
            None => None,
        };
        self.blocks[self.cur].term = Terminator::Return(ret);
        let idx = self.blocks[self.cur].stmts.len();
        self.spans.insert((self.cur, idx), self.span);
        // code after `return` goes into an unreachable block
        self.cur = self.new_block();
    }

    // ---- operand helpers ----

    fn place_is_copy(&self, p: &Place) -> bool {
        let mut ty = self.locals[p.local].ty.clone();
        for f in &p.path {
            let name = self.fields.get(*f as usize).cloned().unwrap_or_default();
            ty = ty
                .field(&self.typed.structs, &name)
                .cloned()
                .unwrap_or(Ty::Unknown);
        }
        match ty {
            // unknown types: fields are read, locals use the syntactic guess
            Ty::Unknown => !p.path.is_empty() || self.locals[p.local].copy,
            t => t.is_copy(),
        }
    }

    fn read(&mut self, op: Operand) {
        match op {
            Operand::Place(p) => self.push(Stmt::Read(p)),
            Operand::Ref(r) => self.push(Stmt::UseRef(r)),
            Operand::Value { .. } => {}
        }
    }

    /// Uses an operand by value without storing it anywhere.
    fn consume(&mut self, op: Operand) {
        match op {
            Operand::Place(p) if !self.place_is_copy(&p) => {
                self.push(Stmt::Move { src: p, dst: None })
            }
            other => self.read(other),
        }
    }

    /// Stores an operand into local `dst`.
    fn move_into(&mut self, op: Operand, dst: Local) {
        match op {
            Operand::Place(p) if !self.place_is_copy(&p) => self.push(Stmt::Move {
                src: p,
                dst: Some(Place::local(dst)),
            }),
            Operand::Place(p) => {
                self.push(Stmt::Read(p));
                self.push(Stmt::Init(Place::local(dst)));
            }
            Operand::Ref(r) => self.push(Stmt::CopyRef { dst, src: r }),
            Operand::Value { .. } => self.push(Stmt::Init(Place::local(dst))),
        }
    }

    /// Turns an operand into a place (for call arguments).
    fn as_place(&mut self, op: Operand) -> Place {
        match op {
            Operand::Place(p) => p,
            Operand::Ref(r) => {
                self.push(Stmt::UseRef(r));
                let t = self.temp(false, false);
                self.push(Stmt::Init(Place::local(t)));
                Place::local(t)
            }
            Operand::Value { copy } => {
                let t = self.temp(copy, false);
                self.push(Stmt::Init(Place::local(t)));
                Place::local(t)
            }
        }
    }

    // ---- expressions ----

    fn expr(&mut self, e: &Node) -> Operand {
        self.span = start_offset(e);
        match e.kind {
            N::Literal => Operand::Value { copy: true },
            N::NameRef => {
                let toks: Vec<&Token> = child_tokens(e).collect();
                if toks.len() == 1 {
                    let name = self.text(toks[0]).to_string();
                    if let Some(&l) = self.scope.get(&name) {
                        if self.locals[l].is_ref {
                            return Operand::Ref(l);
                        }
                        return Operand::Place(Place::local(l));
                    }
                }
                Operand::Value { copy: true }
            }
            N::ParenExpr => match child_nodes(e).next() {
                Some(inner) => self.expr(inner),
                None => Operand::Value { copy: true },
            },
            N::TryExpr => match child_nodes(e).next() {
                Some(inner) => self.expr(inner),
                None => Operand::Value { copy: true },
            },
            N::FieldExpr => {
                let base = child_nodes(e).next().map(|b| self.expr(b));
                let fname = child_tokens(e)
                    .filter(|t| matches!(t.kind, T::Ident | T::Int))
                    .last()
                    .map(|t| self.text(t).to_string())
                    .unwrap_or_default();
                match base {
                    Some(Operand::Place(p)) => {
                        let f = self.field(&fname);
                        Operand::Place(p.field(f))
                    }
                    Some(Operand::Ref(r)) => {
                        self.push(Stmt::UseRef(r));
                        Operand::Value { copy: true }
                    }
                    _ => Operand::Value { copy: true },
                }
            }
            N::PrefixExpr => {
                let is_amp = child_tokens(e).next().is_some_and(|t| t.kind == T::Amp);
                let is_mut = child_tokens(e).any(|t| t.kind == T::Var);
                let inner = child_nodes(e).next().map(|i| self.expr(i));
                match (is_amp, inner) {
                    (true, Some(op)) => {
                        let kind = if is_mut {
                            BorrowKind::Write
                        } else {
                            BorrowKind::Read
                        };
                        self.borrow(op, kind)
                    }
                    (_, Some(op)) => {
                        self.read(op);
                        Operand::Value { copy: true }
                    }
                    _ => Operand::Value { copy: true },
                }
            }
            N::PermExpr => {
                let word = child_tokens(e)
                    .next()
                    .map(|t| self.text(t).to_string())
                    .unwrap_or_default();
                let inner = child_nodes(e).next().map(|i| self.expr(i));
                let Some(op) = inner else {
                    return Operand::Value { copy: true };
                };
                match word.as_str() {
                    "read" => self.borrow(op, BorrowKind::Read),
                    "write" => self.borrow(op, BorrowKind::Write),
                    _ => match op {
                        // explicit `own x`: always a move
                        Operand::Place(p) => {
                            self.push(Stmt::Move { src: p, dst: None });
                            Operand::Value { copy: false }
                        }
                        other => other,
                    },
                }
            }
            N::BinExpr => self.bin_expr(e),
            N::CallExpr => self.call(e),
            N::StructLit => {
                // every field value is moved into the new struct
                for f in child_nodes(e).filter(|n| n.kind == N::StructLitField) {
                    let op = match child_nodes(f).next() {
                        Some(v) => self.expr(v),
                        None => {
                            // shorthand `Point { x }`
                            let name = child_tokens(f).next().map(|t| self.text(t).to_string());
                            match name.and_then(|n| self.scope.get(&n).copied()) {
                                Some(l) if self.locals[l].is_ref => Operand::Ref(l),
                                Some(l) => Operand::Place(Place::local(l)),
                                None => Operand::Value { copy: true },
                            }
                        }
                    };
                    self.span = start_offset(f);
                    self.consume(op);
                }
                Operand::Value { copy: false }
            }
            N::Block => {
                self.block(e);
                Operand::Value { copy: true }
            }
            N::IfExpr => self.if_expr(e),
            N::WhileExpr => self.while_expr(e),
            _ => Operand::Value { copy: true },
        }
    }

    fn borrow(&mut self, op: Operand, kind: BorrowKind) -> Operand {
        match op {
            Operand::Place(place) => {
                let t = self.temp(true, true);
                self.push(Stmt::Borrow {
                    dst: t,
                    kind,
                    place,
                });
                Operand::Ref(t)
            }
            // re-borrow of a reference: keep the same loans
            Operand::Ref(r) => Operand::Ref(r),
            Operand::Value { .. } => Operand::Value { copy: true },
        }
    }

    fn bin_expr(&mut self, e: &Node) -> Operand {
        let kids: Vec<&Node> = child_nodes(e).collect();
        let op = child_tokens(e).next().map(|t| t.kind);
        let (Some(lhs), Some(rhs)) = (kids.first(), kids.get(1)) else {
            return Operand::Value { copy: true };
        };
        match op {
            Some(T::Eq) => {
                let r = self.expr(rhs);
                let l = self.expr(lhs);
                self.span = start_offset(e);
                match l {
                    Operand::Place(p) => {
                        // `x = y` moves y into x
                        match r {
                            Operand::Place(src) if !self.place_is_copy(&src) => {
                                self.push(Stmt::Move { src, dst: Some(p) })
                            }
                            other => {
                                self.read(other);
                                self.push(Stmt::Init(p));
                            }
                        }
                    }
                    Operand::Ref(dst) => {
                        if let Operand::Ref(src) = r {
                            self.push(Stmt::CopyRef { dst, src });
                        } else {
                            self.read(r);
                        }
                    }
                    Operand::Value { .. } => self.read(r),
                }
                Operand::Value { copy: true }
            }
            Some(T::PlusEq | T::MinusEq | T::StarEq | T::SlashEq) => {
                let r = self.expr(rhs);
                self.read(r);
                let l = self.expr(lhs);
                self.span = start_offset(e);
                match l {
                    Operand::Place(p) => self.push(Stmt::Write(p)),
                    other => self.read(other),
                }
                Operand::Value { copy: true }
            }
            Some(T::PipeGt) => {
                // `x |> f` is `f(x)`
                let arg = self.expr(lhs);
                let callee = child_tokens(rhs).next().map(|t| self.text(t).to_string());
                self.call_named(callee.as_deref(), vec![arg])
            }
            _ => {
                let l = self.expr(lhs);
                self.read(l);
                let r = self.expr(rhs);
                self.read(r);
                Operand::Value { copy: true }
            }
        }
    }

    fn call(&mut self, e: &Node) -> Operand {
        let kids: Vec<&Node> = child_nodes(e).collect();
        let Some(callee) = kids.first() else {
            return Operand::Value { copy: true };
        };
        let args_node = kids.iter().find(|n| n.kind == N::ArgList);
        let arg_nodes: Vec<&Node> = args_node
            .map(|a| child_nodes(a).collect())
            .unwrap_or_default();

        match callee.kind {
            N::FieldExpr if self.typed.methods.contains_key(&start_offset(e)) => {
                // resolved method call: the receiver is the first argument,
                // and its mode (read / write / own) comes from the method
                let name = self.typed.methods[&start_offset(e)].clone();
                let mut args = Vec::new();
                if let Some(r) = child_nodes(callee).next() {
                    args.push(self.expr(r));
                }
                args.extend(arg_nodes.iter().map(|a| self.expr(a)));
                self.span = start_offset(e);
                self.call_named(Some(&name), args)
            }
            N::FieldExpr => {
                // unresolved method call (no type info): the receiver is read
                let recv = child_nodes(callee).next().map(|r| self.expr(r));
                let args: Vec<Operand> = arg_nodes.iter().map(|a| self.expr(a)).collect();
                if let Some(r) = recv {
                    self.read(r);
                }
                for a in args {
                    self.read(a);
                }
                Operand::Value { copy: false }
            }
            N::NameRef => {
                let segs: Vec<&str> = child_tokens(callee)
                    .filter(|t| t.kind == T::Ident)
                    .map(|t| self.text(t))
                    .collect();
                let name = (!segs.is_empty()).then(|| segs.join("::"));
                let args: Vec<Operand> = arg_nodes.iter().map(|a| self.expr(a)).collect();
                self.span = start_offset(e);
                self.call_named(name.as_deref(), args)
            }
            _ => {
                let c = self.expr(callee);
                self.read(c);
                for a in &arg_nodes {
                    let op = self.expr(a);
                    self.read(op);
                }
                Operand::Value { copy: false }
            }
        }
    }

    fn call_named(&mut self, name: Option<&str>, args: Vec<Operand>) -> Operand {
        let sig = name.and_then(|n| self.sigs.get(n));
        let Some(sig) = sig else {
            // unknown function: arguments are only read
            for a in args {
                self.read(a);
            }
            return Operand::Value { copy: false };
        };
        let (index, param_copy, returns_copy) =
            (sig.index, sig.param_copy.clone(), sig.returns_copy);
        let mut ir_args = Vec::new();
        for (i, a) in args.into_iter().enumerate() {
            if param_copy.get(i).copied().unwrap_or(false) {
                self.read(a);
            } else {
                ir_args.push(self.as_place(a));
            }
        }
        self.push(Stmt::Call {
            callee: index,
            args: ir_args,
        });
        Operand::Value { copy: returns_copy }
    }

    fn if_expr(&mut self, e: &Node) -> Operand {
        let kids: Vec<&Node> = child_nodes(e).collect();
        if let Some(cond) = kids.first() {
            let c = self.expr(cond);
            self.read(c);
        }
        let then_b = self.new_block();
        let else_b = self.new_block();
        let join = self.new_block();
        self.goto(vec![then_b, else_b]);

        self.cur = then_b;
        if let Some(b) = kids.get(1) {
            self.expr(b);
        }
        self.goto(vec![join]);

        self.cur = else_b;
        if let Some(b) = kids.get(2) {
            self.expr(b);
        }
        self.goto(vec![join]);

        self.cur = join;
        Operand::Value { copy: true }
    }

    fn while_expr(&mut self, e: &Node) -> Operand {
        let kids: Vec<&Node> = child_nodes(e).collect();
        let head = self.new_block();
        let body = self.new_block();
        let exit = self.new_block();
        self.goto(vec![head]);

        self.cur = head;
        if let Some(cond) = kids.first() {
            let c = self.expr(cond);
            self.read(c);
        }
        self.goto(vec![body, exit]);

        self.cur = body;
        if let Some(b) = kids.get(1) {
            self.expr(b);
        }
        self.goto(vec![head]);

        self.cur = exit;
        Operand::Value { copy: true }
    }
}

#[cfg(test)]
mod tests;
