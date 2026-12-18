//! Lowering from the Rust-X CST to the ownership IR of `rx_ownership`, and
//! user-facing ownership diagnostics.
//!
//! This is a prototype bridge until HIR and the type checker exist. Without
//! types it uses these approximations (documented in RFC-001 status notes):
//!
//! - A local is `Copy` if it is annotated with a primitive type, or bound to a
//!   literal / arithmetic expression / another `Copy` local.
//! - Field accesses (`p.x`) are read, never moved.
//! - Method calls (`v.push(1)`) only read their receiver.
//! - Calls to unknown functions (e.g. `println`) only read their arguments.
//! - A reference returned from a call carries no loans yet.

use rx_lexer::{Token, TokenKind as T};
use rx_ownership::{
    analyze, Block, BorrowKind, ErrorKind, Function, Local, Mode, Place, Program, Stmt, Terminator,
};
use rx_syntax::{Element, Node, NodeKind as N, Parse};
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
    let lowered = lower(parse);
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
    sigs: &'a HashMap<String, FnSig>,
    fields: &'a mut Vec<String>,
    locals: Vec<LocalInfo>,
    scope: HashMap<String, Local>,
    blocks: Vec<Block>,
    cur: usize,
    spans: HashMap<(usize, usize), usize>,
    span: usize,
}

pub fn lower(parse: &Parse) -> Vec<LoweredFn> {
    let src = parse.src.as_str();
    let fns: Vec<&Node> = child_nodes(&parse.root)
        .filter(|n| n.kind == N::FnItem)
        .collect();

    let mut sigs = HashMap::new();
    for (index, f) in fns.iter().enumerate() {
        let name = child_tokens(f)
            .find(|t| t.kind == T::Ident)
            .map(|t| t.text(src).to_string())
            .unwrap_or_default();
        let param_copy = first_node(f, N::ParamList)
            .map(|pl| {
                child_nodes(pl)
                    .filter(|p| p.kind == N::Param)
                    .map(|p| {
                        child_nodes(p)
                            .find(|n| is_type(n))
                            .is_some_and(|t| type_is_copy(t, src))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let returns_copy = first_node(f, N::RetType)
            .and_then(|r| child_nodes(r).find(|n| is_type(n)))
            .is_none_or(|t| type_is_copy(t, src));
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
    fns.iter()
        .map(|f| lower_fn(f, src, &sigs, &mut fields))
        .collect()
}

fn lower_fn(
    f: &Node,
    src: &str,
    sigs: &HashMap<String, FnSig>,
    fields: &mut Vec<String>,
) -> LoweredFn {
    let name = child_tokens(f)
        .find(|t| t.kind == T::Ident)
        .map(|t| t.text(src).to_string())
        .unwrap_or_default();
    let mut lw = Lowerer {
        src,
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
            let copy = ty.is_some_and(|t| type_is_copy(t, src));
            let is_ref = ty.is_some_and(|t| t.kind == N::RefType);
            let local = lw.new_local(name_tok.text(src), copy, is_ref);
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
    fn new_local(&mut self, name: &str, copy: bool, is_ref: bool) -> Local {
        let l = self.locals.len();
        self.locals.push(LocalInfo {
            name: name.to_string(),
            copy,
            is_ref,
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
        let name = child_tokens(s)
            .find(|t| t.kind == T::Ident)
            .map(|t| self.text(t).to_string())
            .unwrap_or_default();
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
        let is_ref =
            matches!(op, Some(Operand::Ref(_))) || ty.is_some_and(|t| t.kind == N::RefType);
        self.span = start_offset(s);
        let dst = self.new_local(&name, ty_copy || op_copy, is_ref);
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
        // fields are treated as Copy until the type checker exists
        !p.path.is_empty() || self.locals[p.local].copy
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
            N::FieldExpr => {
                // method call: the receiver is read (no types yet)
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
                let name = child_tokens(callee)
                    .last()
                    .map(|t| self.text(t).to_string());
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
