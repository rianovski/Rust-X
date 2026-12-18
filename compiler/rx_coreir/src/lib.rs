//! Core IR for Rust-X (blueprint §3.2).
//!
//! A typed, explicit intermediate representation that backends consume
//! instead of the syntax tree:
//!
//! - every local lives in a **slot** with a concrete type;
//! - memory access is explicit (`Load` / `Store` on a slot + field path);
//! - non-`Copy` values are passed **by pointer** (`Arg::Ptr`), matching the
//!   inferred `read` / `write` / `own` modes, so a `write` parameter really
//!   mutates the caller's value;
//! - end of a value's life is an explicit `Drop` (a no-op until types with
//!   destructors exist);
//! - control flow is a CFG of basic blocks.
//!
//! Lowering is done from the CST plus `rx_types` information. Anything the
//! backend cannot handle yet is reported as an "unsupported" diagnostic.

use rx_lexer::{Token, TokenKind as T};
use rx_syntax::{Element, Node, NodeKind as N, Parse};
use rx_types::{Ty, Typed};
use std::collections::HashMap;
use std::fmt;

// ---------------------------------------------------------------------------
// IR definition
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CTy {
    Int { bits: u8, signed: bool },
    Float(u8),
    Bool,
    Unit,
    Struct(String),
}

impl CTy {
    pub const I32: CTy = CTy::Int {
        bits: 32,
        signed: true,
    };

    pub fn is_float(&self) -> bool {
        matches!(self, CTy::Float(_))
    }
    pub fn is_signed(&self) -> bool {
        matches!(self, CTy::Int { signed: true, .. })
    }
}

impl fmt::Display for CTy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CTy::Int { bits, signed } => write!(f, "{}{bits}", if *signed { "i" } else { "u" }),
            CTy::Float(b) => write!(f, "f{b}"),
            CTy::Bool => write!(f, "bool"),
            CTy::Unit => write!(f, "()"),
            CTy::Struct(n) => write!(f, "{n}"),
        }
    }
}

pub type Temp = u32;
pub type SlotId = usize;

#[derive(Debug, Clone, PartialEq)]
pub enum Operand {
    Temp(Temp),
    Int(i128),
    Float(f64),
    Bool(bool),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CmpOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Arg {
    Val(Operand, CTy),
    /// Pointer to a slot (+ field path).
    Ptr(SlotId, Vec<u32>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum PrintPart {
    Text(String),
    Val(Operand, CTy),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Inst {
    Load {
        dst: Temp,
        slot: SlotId,
        path: Vec<u32>,
        ty: CTy,
    },
    Store {
        slot: SlotId,
        path: Vec<u32>,
        val: Operand,
        ty: CTy,
    },
    Bin {
        dst: Temp,
        op: BinOp,
        ty: CTy,
        a: Operand,
        b: Operand,
    },
    Cmp {
        dst: Temp,
        op: CmpOp,
        ty: CTy,
        a: Operand,
        b: Operand,
    },
    Neg {
        dst: Temp,
        ty: CTy,
        a: Operand,
    },
    Not {
        dst: Temp,
        a: Operand,
    },
    Call {
        dst: Option<Temp>,
        func: String,
        args: Vec<Arg>,
        ret: CTy,
    },
    Print {
        parts: Vec<PrintPart>,
        newline: bool,
    },
    Drop {
        slot: SlotId,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Term {
    Br(usize),
    CondBr(Operand, usize, usize),
    Ret(Option<(Operand, CTy)>),
    /// Placeholder for a block that has not been terminated yet.
    Open,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BasicBlock {
    pub insts: Vec<Inst>,
    pub term: Term,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Slot {
    pub name: String,
    pub ty: CTy,
    /// For parameters: index of the parameter this slot holds.
    pub param: Option<usize>,
    /// Parameter passed by pointer: the slot *is* the caller's memory.
    pub by_ptr: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Func {
    pub name: String,
    pub ret: CTy,
    /// Slots of the parameters, in order.
    pub params: Vec<SlotId>,
    pub slots: Vec<Slot>,
    pub blocks: Vec<BasicBlock>,
    pub temps: u32,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Module {
    /// Structs in dependency order (fields before users).
    pub structs: Vec<(String, Vec<CTy>)>,
    pub funcs: Vec<Func>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub offset: usize,
    pub message: String,
}

// ---------------------------------------------------------------------------
// CST helpers
// ---------------------------------------------------------------------------

fn nodes(n: &Node) -> impl Iterator<Item = &Node> {
    n.children.iter().filter_map(|c| match c {
        Element::Node(n) => Some(n),
        _ => None,
    })
}

fn tokens(n: &Node) -> impl Iterator<Item = &Token> {
    n.children.iter().filter_map(|c| match c {
        Element::Token(t) if !t.kind.is_trivia() && t.kind != T::Newline => Some(t),
        _ => None,
    })
}

fn first(n: &Node, kind: N) -> Option<&Node> {
    nodes(n).find(|c| c.kind == kind)
}

fn start(n: &Node) -> usize {
    for c in &n.children {
        match c {
            Element::Token(t) if !t.kind.is_trivia() && t.kind != T::Newline => return t.start,
            Element::Node(n) => return start(n),
            _ => {}
        }
    }
    0
}

// ---------------------------------------------------------------------------
// Lowering
// ---------------------------------------------------------------------------

pub fn lower(parse: &Parse, typed: &Typed) -> Result<Module, Vec<Diagnostic>> {
    let mut m = Module::default();
    let mut diags = Vec::new();

    // structs, in dependency order
    let mut done: Vec<String> = Vec::new();
    let mut names: Vec<&String> = typed.structs.keys().collect();
    names.sort();
    fn visit(
        name: &str,
        typed: &Typed,
        done: &mut Vec<String>,
        out: &mut Vec<(String, Vec<CTy>)>,
        diags: &mut Vec<Diagnostic>,
        depth: usize,
    ) {
        if done.iter().any(|d| d == name) || depth > 64 {
            return;
        }
        let Some(def) = typed.structs.get(name) else {
            return;
        };
        let mut fields = vec![];
        for (fname, fty) in &def.fields {
            if let Ty::Named(n, _) = fty {
                visit(n, typed, done, out, diags, depth + 1);
            }
            match cty(fty, typed) {
                Some(t) => fields.push(t),
                None => diags.push(Diagnostic {
                    offset: 0,
                    message: format!(
                        "codegen: field `{name}.{fname}` has type `{fty}`, which is not supported by the backend yet"
                    ),
                }),
            }
        }
        done.push(name.to_string());
        out.push((name.to_string(), fields));
    }
    for n in names {
        visit(n, typed, &mut done, &mut m.structs, &mut diags, 0);
    }

    for d in parse.fn_decls() {
        match FnLowerer::lower(d.node, d.name, &parse.src, typed) {
            Ok(func) => m.funcs.push(func),
            Err(mut d) => diags.append(&mut d),
        }
    }
    if diags.is_empty() {
        Ok(m)
    } else {
        diags.sort_by_key(|d| d.offset);
        Err(diags)
    }
}

/// Maps a checker type to a Core IR type, if the backend supports it.
pub fn cty(t: &Ty, typed: &Typed) -> Option<CTy> {
    Some(match t {
        Ty::Prim(p) => match *p {
            "bool" => CTy::Bool,
            "f32" => CTy::Float(32),
            "f64" => CTy::Float(64),
            "isize" => CTy::Int {
                bits: 64,
                signed: true,
            },
            "usize" => CTy::Int {
                bits: 64,
                signed: false,
            },
            "char" => CTy::Int {
                bits: 32,
                signed: false,
            },
            s if s.starts_with('i') => CTy::Int {
                bits: s[1..].parse().ok()?,
                signed: true,
            },
            s if s.starts_with('u') => CTy::Int {
                bits: s[1..].parse().ok()?,
                signed: false,
            },
            _ => return None,
        },
        Ty::IntLit => CTy::I32,
        Ty::FloatLit => CTy::Float(64),
        Ty::Unit => CTy::Unit,
        Ty::Named(n, args) if args.is_empty() && typed.structs.contains_key(n) => {
            CTy::Struct(n.clone())
        }
        // references are passed as pointers; the slot type is the target type
        Ty::Ref { inner, .. } => return cty(inner, typed),
        _ => return None,
    })
}

struct FnLowerer<'a> {
    src: &'a str,
    typed: &'a Typed,
    func: Func,
    cur: usize,
    scopes: Vec<HashMap<String, SlotId>>,
    diags: Vec<Diagnostic>,
}

/// Result of lowering an expression.
enum Val {
    /// A scalar value.
    Op(Operand, CTy),
    /// A place in memory (slot + field path), of struct or scalar type.
    Place(SlotId, Vec<u32>, CTy),
    Unit,
}

impl<'a> FnLowerer<'a> {
    fn lower(
        f: &Node,
        name: String,
        src: &'a str,
        typed: &'a Typed,
    ) -> Result<Func, Vec<Diagnostic>> {
        let sig = typed.fns.get(&name).cloned();
        let mut lw = FnLowerer {
            src,
            typed,
            func: Func {
                name: name.clone(),
                ret: CTy::Unit,
                params: vec![],
                slots: vec![],
                blocks: vec![BasicBlock {
                    insts: vec![],
                    term: Term::Open,
                }],
                temps: 0,
            },
            cur: 0,
            scopes: vec![HashMap::new()],
            diags: vec![],
        };
        let Some(sig) = sig else { return Ok(lw.func) };
        lw.func.ret = match cty(&sig.ret, typed) {
            Some(t) => t,
            None => {
                lw.unsupported(start(f), format!("return type `{}`", sig.ret));
                CTy::Unit
            }
        };
        for (i, (pname, pty)) in sig.params.iter().enumerate() {
            let Some(ct) = cty(pty, typed) else {
                lw.unsupported(start(f), format!("parameter `{pname}: {pty}`"));
                continue;
            };
            let by_ptr = matches!(pty, Ty::Ref { .. }) || !pty.is_copy();
            let s = lw.func.slots.len();
            lw.func.slots.push(Slot {
                name: pname.clone(),
                ty: ct,
                param: Some(i),
                by_ptr,
            });
            lw.func.params.push(s);
            lw.scopes[0].insert(pname.clone(), s);
        }
        if let Some(b) = first(f, N::Block) {
            lw.block(b);
        }
        // drop owned locals at the end of the body (explicit in Core IR)
        for s in (0..lw.func.slots.len()).rev() {
            if !lw.func.slots[s].by_ptr && matches!(lw.func.slots[s].ty, CTy::Struct(_)) {
                lw.emit(Inst::Drop { slot: s });
            }
        }
        if lw.func.blocks[lw.cur].term == Term::Open {
            lw.func.blocks[lw.cur].term = Term::Ret(None);
        }
        for b in &mut lw.func.blocks {
            if b.term == Term::Open {
                b.term = Term::Ret(None);
            }
        }
        if lw.diags.is_empty() {
            Ok(lw.func)
        } else {
            Err(lw.diags)
        }
    }

    fn unsupported(&mut self, offset: usize, what: String) {
        self.diags.push(Diagnostic {
            offset,
            message: format!("codegen: {what} is not supported by the backend yet"),
        });
    }

    fn text(&self, t: &Token) -> &'a str {
        let src: &'a str = self.src;
        &src[t.start..t.end]
    }

    fn temp(&mut self) -> Temp {
        self.func.temps += 1;
        self.func.temps - 1
    }

    fn emit(&mut self, i: Inst) {
        self.func.blocks[self.cur].insts.push(i);
    }

    fn new_block(&mut self) -> usize {
        self.func.blocks.push(BasicBlock {
            insts: vec![],
            term: Term::Open,
        });
        self.func.blocks.len() - 1
    }

    fn terminate(&mut self, t: Term) {
        if self.func.blocks[self.cur].term == Term::Open {
            self.func.blocks[self.cur].term = t;
        }
    }

    fn lookup(&self, name: &str) -> Option<SlotId> {
        self.scopes.iter().rev().find_map(|s| s.get(name).copied())
    }

    fn field_index(&self, sname: &str, field: &str) -> Option<(u32, CTy)> {
        let def = self.typed.structs.get(sname)?;
        let i = def.fields.iter().position(|(n, _)| n == field)?;
        Some((i as u32, cty(&def.fields[i].1, self.typed)?))
    }

    /// Loads a value as a scalar operand.
    fn operand(&mut self, v: Val, offset: usize) -> Option<(Operand, CTy)> {
        match v {
            Val::Op(o, t) => Some((o, t)),
            Val::Place(slot, path, ty) => {
                if let CTy::Struct(_) = ty {
                    // whole-struct values are moved via memory, not registers
                    let dst = self.temp();
                    self.emit(Inst::Load {
                        dst,
                        slot,
                        path,
                        ty: ty.clone(),
                    });
                    return Some((Operand::Temp(dst), ty));
                }
                let dst = self.temp();
                self.emit(Inst::Load {
                    dst,
                    slot,
                    path,
                    ty: ty.clone(),
                });
                Some((Operand::Temp(dst), ty))
            }
            Val::Unit => {
                self.unsupported(offset, "using `()` as a value".into());
                None
            }
        }
    }

    // ---- statements ----

    fn block(&mut self, b: &Node) {
        self.scopes.push(HashMap::new());
        for s in nodes(b) {
            match s.kind {
                N::LetStmt => self.let_stmt(s),
                N::ReturnStmt => {
                    let v = match nodes(s).next() {
                        Some(e) => {
                            let ret = self.func.ret.clone();
                            let v = self.expr(e, Some(&ret));
                            match v {
                                Val::Unit => None,
                                v => self.operand(v, start(e)),
                            }
                        }
                        None => None,
                    };
                    self.terminate(Term::Ret(v));
                    self.cur = self.new_block();
                }
                N::ExprStmt => {
                    if let Some(e) = nodes(s).next() {
                        self.expr(e, None);
                    }
                }
                _ => {}
            }
        }
        self.scopes.pop();
    }

    fn let_stmt(&mut self, s: &Node) {
        let Some(nt) = tokens(s).find(|t| t.kind == T::Ident) else {
            return;
        };
        let name = self.text(nt);
        let ty = self
            .typed
            .bindings
            .get(&nt.start)
            .cloned()
            .unwrap_or(Ty::Unknown);
        let Some(ct) = cty(&ty, self.typed) else {
            self.unsupported(nt.start, format!("local `{name}` of type `{ty}`"));
            return;
        };
        if matches!(ty, Ty::Ref { .. }) {
            self.unsupported(nt.start, format!("reference local `{name}`"));
            return;
        }
        let init = nodes(s).find(|n| !matches!(n.kind, N::TypePath | N::RefType));
        // evaluate the initialiser before the new name is in scope
        let slot = self.func.slots.len();
        self.func.slots.push(Slot {
            name: name.to_string(),
            ty: ct.clone(),
            param: None,
            by_ptr: false,
        });
        if let Some(e) = init {
            self.expr_into(e, slot, vec![], &ct);
        }
        self.scopes
            .last_mut()
            .unwrap()
            .insert(name.to_string(), slot);
    }

    /// Evaluates `e` and stores the result at `slot.path`.
    fn expr_into(&mut self, e: &Node, slot: SlotId, path: Vec<u32>, ty: &CTy) {
        if e.kind == N::StructLit {
            let sname = match ty {
                CTy::Struct(n) => n.clone(),
                _ => return,
            };
            for f in nodes(e).filter(|n| n.kind == N::StructLitField) {
                let Some(ft) = tokens(f).find(|t| t.kind == T::Ident) else {
                    continue;
                };
                let fname = self.text(ft);
                let Some((idx, fty)) = self.field_index(&sname, fname) else {
                    continue;
                };
                let mut p = path.clone();
                p.push(idx);
                match nodes(f).next() {
                    Some(v) => self.expr_into(v, slot, p, &fty),
                    None => {
                        // shorthand `Point { x }`
                        if let Some(src) = self.lookup(fname) {
                            let v = Val::Place(src, vec![], self.func.slots[src].ty.clone());
                            if let Some((o, t)) = self.operand(v, ft.start) {
                                self.emit(Inst::Store {
                                    slot,
                                    path: p,
                                    val: o,
                                    ty: t,
                                });
                            }
                        }
                    }
                }
            }
            return;
        }
        let v = self.expr(e, Some(ty));
        if let Some((o, t)) = self.operand(v, start(e)) {
            self.emit(Inst::Store {
                slot,
                path,
                val: o,
                ty: t,
            });
        }
    }

    // ---- expressions ----

    /// Best-effort type of an expression without emitting code.
    fn peek_ty(&self, e: &Node) -> Option<CTy> {
        let kids: Vec<&Node> = nodes(e).collect();
        match e.kind {
            N::Literal => match tokens(e).next()?.kind {
                T::True | T::False => Some(CTy::Bool),
                _ => None,
            },
            N::NameRef => {
                let t = tokens(e).next()?;
                let s = self.lookup(self.text(t))?;
                Some(self.func.slots[s].ty.clone())
            }
            N::FieldExpr => {
                let base = self.peek_ty(kids.first()?)?;
                let fname = tokens(e).filter(|t| t.kind == T::Ident).last()?;
                match base {
                    CTy::Struct(n) => self.field_index(&n, self.text(fname)).map(|(_, t)| t),
                    _ => None,
                }
            }
            N::ParenExpr | N::PrefixExpr => self.peek_ty(kids.first()?),
            N::CallExpr => {
                let name = self.callee_name(e)?;
                let sig = self.typed.fns.get(&name)?;
                cty(&sig.ret, self.typed)
            }
            N::BinExpr => match tokens(e).next()?.kind {
                T::EqEq
                | T::BangEq
                | T::Lt
                | T::LtEq
                | T::Gt
                | T::GtEq
                | T::AmpAmp
                | T::PipePipe => Some(CTy::Bool),
                _ => self
                    .peek_ty(kids.first()?)
                    .or_else(|| self.peek_ty(kids.get(1)?)),
            },
            _ => None,
        }
    }

    fn expr(&mut self, e: &Node, expect: Option<&CTy>) -> Val {
        let kids: Vec<&Node> = nodes(e).collect();
        let off = start(e);
        match e.kind {
            N::Literal => {
                let Some(t) = tokens(e).next() else {
                    return Val::Unit;
                };
                let text = self.text(t).replace('_', "");
                match t.kind {
                    T::Int => {
                        let ty = match expect {
                            Some(t @ (CTy::Int { .. } | CTy::Float(_))) => t.clone(),
                            _ => CTy::I32,
                        };
                        if ty.is_float() {
                            return Val::Op(Operand::Float(text.parse().unwrap_or(0.0)), ty);
                        }
                        Val::Op(Operand::Int(text.parse().unwrap_or(0)), ty)
                    }
                    T::Float => {
                        let ty = match expect {
                            Some(t @ CTy::Float(_)) => t.clone(),
                            _ => CTy::Float(64),
                        };
                        Val::Op(Operand::Float(text.parse().unwrap_or(0.0)), ty)
                    }
                    T::True => Val::Op(Operand::Bool(true), CTy::Bool),
                    T::False => Val::Op(Operand::Bool(false), CTy::Bool),
                    _ => {
                        self.unsupported(off, "string values outside `println`".into());
                        Val::Unit
                    }
                }
            }
            N::NameRef => {
                let name = tokens(e).next().map(|t| self.text(t)).unwrap_or("");
                match self.lookup(name) {
                    Some(s) => Val::Place(s, vec![], self.func.slots[s].ty.clone()),
                    None => {
                        self.unsupported(off, format!("value `{name}`"));
                        Val::Unit
                    }
                }
            }
            N::ParenExpr => match kids.first() {
                Some(k) => self.expr(k, expect),
                None => Val::Unit,
            },
            // `own x` / `read x` / `write x` markers do not change codegen:
            // by-pointer passing is decided by the parameter type
            N::PermExpr => match kids.first() {
                Some(k) => self.expr(k, expect),
                None => Val::Unit,
            },
            N::FieldExpr => {
                let base = kids.first().map(|k| self.expr(k, None));
                let fname = tokens(e)
                    .filter(|t| t.kind == T::Ident)
                    .last()
                    .map(|t| self.text(t));
                match (base, fname) {
                    (Some(Val::Place(slot, mut path, CTy::Struct(sname))), Some(f)) => {
                        match self.field_index(&sname, f) {
                            Some((i, fty)) => {
                                path.push(i);
                                Val::Place(slot, path, fty)
                            }
                            None => {
                                self.unsupported(off, format!("field `{f}`"));
                                Val::Unit
                            }
                        }
                    }
                    _ => {
                        self.unsupported(off, "this field access".into());
                        Val::Unit
                    }
                }
            }
            N::PrefixExpr => {
                let op = tokens(e).next().map(|t| t.kind);
                let Some(inner) = kids.first() else {
                    return Val::Unit;
                };
                let v = self.expr(inner, expect);
                let Some((a, ty)) = self.operand(v, off) else {
                    return Val::Unit;
                };
                let dst = self.temp();
                match op {
                    Some(T::Minus) => {
                        if let Operand::Int(n) = a {
                            return Val::Op(Operand::Int(-n), ty);
                        }
                        if let Operand::Float(x) = a {
                            return Val::Op(Operand::Float(-x), ty);
                        }
                        self.emit(Inst::Neg {
                            dst,
                            ty: ty.clone(),
                            a,
                        });
                        Val::Op(Operand::Temp(dst), ty)
                    }
                    Some(T::Bang) => {
                        self.emit(Inst::Not { dst, a });
                        Val::Op(Operand::Temp(dst), CTy::Bool)
                    }
                    _ => {
                        self.unsupported(off, "this prefix operator".into());
                        Val::Unit
                    }
                }
            }
            N::BinExpr => self.bin(e, expect),
            N::CallExpr => self.call(e),
            N::Block => {
                self.block(e);
                Val::Unit
            }
            N::IfExpr => {
                let cond = kids.first().map(|c| self.expr(c, Some(&CTy::Bool)));
                let Some((c, _)) = cond.and_then(|v| self.operand(v, off)) else {
                    return Val::Unit;
                };
                let then_b = self.new_block();
                let else_b = self.new_block();
                let join = self.new_block();
                self.terminate(Term::CondBr(c, then_b, else_b));
                self.cur = then_b;
                if let Some(b) = kids.get(1) {
                    self.expr(b, None);
                }
                self.terminate(Term::Br(join));
                self.cur = else_b;
                if let Some(b) = kids.get(2) {
                    self.expr(b, None);
                }
                self.terminate(Term::Br(join));
                self.cur = join;
                Val::Unit
            }
            N::WhileExpr => {
                let head = self.new_block();
                let body = self.new_block();
                let exit = self.new_block();
                self.terminate(Term::Br(head));
                self.cur = head;
                let cond = kids.first().map(|c| self.expr(c, Some(&CTy::Bool)));
                let Some((c, _)) = cond.and_then(|v| self.operand(v, off)) else {
                    return Val::Unit;
                };
                self.terminate(Term::CondBr(c, body, exit));
                self.cur = body;
                if let Some(b) = kids.get(1) {
                    self.expr(b, None);
                }
                self.terminate(Term::Br(head));
                self.cur = exit;
                Val::Unit
            }
            N::StructLit => {
                // a struct literal used as a value: build it in a temporary slot
                let name = first(e, N::NameRef)
                    .and_then(|n| tokens(n).next())
                    .map(|t| self.text(t).to_string())
                    .unwrap_or_default();
                let ty = CTy::Struct(name);
                let s = self.func.slots.len();
                self.func.slots.push(Slot {
                    name: format!("<tmp{s}>"),
                    ty: ty.clone(),
                    param: None,
                    by_ptr: false,
                });
                self.expr_into(e, s, vec![], &ty);
                Val::Place(s, vec![], ty)
            }
            _ => {
                self.unsupported(off, format!("{:?}", e.kind));
                Val::Unit
            }
        }
    }

    fn bin(&mut self, e: &Node, expect: Option<&CTy>) -> Val {
        let kids: Vec<&Node> = nodes(e).collect();
        let off = start(e);
        let op = tokens(e).next().map(|t| t.kind);
        let (Some(l), Some(r)) = (kids.first(), kids.get(1)) else {
            return Val::Unit;
        };

        match op {
            Some(T::Eq) => {
                let lv = self.expr(l, None);
                let Val::Place(slot, path, ty) = lv else {
                    self.unsupported(off, "assignment target".into());
                    return Val::Unit;
                };
                self.expr_into(r, slot, path, &ty);
                return Val::Unit;
            }
            Some(T::PlusEq | T::MinusEq | T::StarEq | T::SlashEq) => {
                let lv = self.expr(l, None);
                let Val::Place(slot, path, ty) = lv else {
                    self.unsupported(off, "assignment target".into());
                    return Val::Unit;
                };
                let cur = self.temp();
                self.emit(Inst::Load {
                    dst: cur,
                    slot,
                    path: path.clone(),
                    ty: ty.clone(),
                });
                let rv = self.expr(r, Some(&ty));
                let Some((b, _)) = self.operand(rv, off) else {
                    return Val::Unit;
                };
                let bop = match op {
                    Some(T::PlusEq) => BinOp::Add,
                    Some(T::MinusEq) => BinOp::Sub,
                    Some(T::StarEq) => BinOp::Mul,
                    _ => BinOp::Div,
                };
                let dst = self.temp();
                self.emit(Inst::Bin {
                    dst,
                    op: bop,
                    ty: ty.clone(),
                    a: Operand::Temp(cur),
                    b,
                });
                self.emit(Inst::Store {
                    slot,
                    path,
                    val: Operand::Temp(dst),
                    ty,
                });
                return Val::Unit;
            }
            Some(T::AmpAmp | T::PipePipe) => {
                // short-circuit evaluation through a bool slot
                let res = self.func.slots.len();
                self.func.slots.push(Slot {
                    name: format!("<sc{res}>"),
                    ty: CTy::Bool,
                    param: None,
                    by_ptr: false,
                });
                let lv = self.expr(l, Some(&CTy::Bool));
                let Some((a, _)) = self.operand(lv, off) else {
                    return Val::Unit;
                };
                self.emit(Inst::Store {
                    slot: res,
                    path: vec![],
                    val: a.clone(),
                    ty: CTy::Bool,
                });
                let rhs_b = self.new_block();
                let join = self.new_block();
                if op == Some(T::AmpAmp) {
                    self.terminate(Term::CondBr(a, rhs_b, join));
                } else {
                    self.terminate(Term::CondBr(a, join, rhs_b));
                }
                self.cur = rhs_b;
                let rv = self.expr(r, Some(&CTy::Bool));
                if let Some((b, _)) = self.operand(rv, off) {
                    self.emit(Inst::Store {
                        slot: res,
                        path: vec![],
                        val: b,
                        ty: CTy::Bool,
                    });
                }
                self.terminate(Term::Br(join));
                self.cur = join;
                let dst = self.temp();
                self.emit(Inst::Load {
                    dst,
                    slot: res,
                    path: vec![],
                    ty: CTy::Bool,
                });
                return Val::Op(Operand::Temp(dst), CTy::Bool);
            }
            Some(T::PipeGt) => {
                self.unsupported(off, "`|>`".into());
                return Val::Unit;
            }
            _ => {}
        }

        let is_cmp = matches!(
            op,
            Some(T::EqEq | T::BangEq | T::Lt | T::LtEq | T::Gt | T::GtEq)
        );
        let operand_ty = self
            .peek_ty(l)
            .or_else(|| self.peek_ty(r))
            .or_else(|| if is_cmp { None } else { expect.cloned() })
            .unwrap_or(CTy::I32);
        let lv = self.expr(l, Some(&operand_ty));
        let Some((a, ty)) = self.operand(lv, off) else {
            return Val::Unit;
        };
        let rv = self.expr(r, Some(&ty));
        let Some((b, _)) = self.operand(rv, off) else {
            return Val::Unit;
        };
        let dst = self.temp();
        if is_cmp {
            let cop = match op {
                Some(T::EqEq) => CmpOp::Eq,
                Some(T::BangEq) => CmpOp::Ne,
                Some(T::Lt) => CmpOp::Lt,
                Some(T::LtEq) => CmpOp::Le,
                Some(T::Gt) => CmpOp::Gt,
                _ => CmpOp::Ge,
            };
            self.emit(Inst::Cmp {
                dst,
                op: cop,
                ty,
                a,
                b,
            });
            return Val::Op(Operand::Temp(dst), CTy::Bool);
        }
        let bop = match op {
            Some(T::Plus) => BinOp::Add,
            Some(T::Minus) => BinOp::Sub,
            Some(T::Star) => BinOp::Mul,
            Some(T::Slash) => BinOp::Div,
            Some(T::Percent) => BinOp::Rem,
            _ => {
                self.unsupported(off, "this operator".into());
                return Val::Unit;
            }
        };
        self.emit(Inst::Bin {
            dst,
            op: bop,
            ty: ty.clone(),
            a,
            b,
        });
        Val::Op(Operand::Temp(dst), ty)
    }

    /// The function a call resolves to: `f`, `Type::f`, or a method
    /// resolved by the type checker. `None` for unresolved method calls.
    fn callee_name(&self, e: &Node) -> Option<String> {
        let callee = nodes(e).next()?;
        match callee.kind {
            N::FieldExpr => self.typed.methods.get(&start(e)).cloned(),
            N::NameRef => {
                let segs: Vec<&str> = tokens(callee)
                    .filter(|t| t.kind == T::Ident)
                    .map(|t| self.text(t))
                    .collect();
                (!segs.is_empty()).then(|| segs.join("::"))
            }
            _ => None,
        }
    }

    fn call(&mut self, e: &Node) -> Val {
        let kids: Vec<&Node> = nodes(e).collect();
        let off = start(e);
        let Some(callee) = kids.first() else {
            return Val::Unit;
        };
        let mut arg_nodes: Vec<&Node> = kids
            .iter()
            .find(|n| n.kind == N::ArgList)
            .map(|a| nodes(a).collect())
            .unwrap_or_default();
        let Some(name) = self.callee_name(e) else {
            self.unsupported(off, "calls through this kind of expression".into());
            return Val::Unit;
        };
        if callee.kind == N::FieldExpr {
            // method call: the receiver is the first argument
            match nodes(callee).next() {
                Some(r) => arg_nodes.insert(0, r),
                None => return Val::Unit,
            }
        }
        let name = name.as_str();

        if name == "println" || name == "print" {
            return self.print(&arg_nodes, name == "println", off);
        }

        let Some(sig) = self.typed.fns.get(name).cloned() else {
            self.unsupported(off, format!("call to `{name}`"));
            return Val::Unit;
        };
        let mut args = vec![];
        for (a, (_, pty)) in arg_nodes.iter().zip(&sig.params) {
            let Some(pt) = cty(pty, self.typed) else {
                return Val::Unit;
            };
            let by_ptr = matches!(pty, Ty::Ref { .. }) || !pty.is_copy();
            if by_ptr {
                match self.expr(a, Some(&pt)) {
                    Val::Place(s, p, _) => args.push(Arg::Ptr(s, p)),
                    Val::Op(o, t) => {
                        // materialise an rvalue so it can be passed by pointer
                        let s = self.func.slots.len();
                        self.func.slots.push(Slot {
                            name: format!("<arg{s}>"),
                            ty: t.clone(),
                            param: None,
                            by_ptr: false,
                        });
                        self.emit(Inst::Store {
                            slot: s,
                            path: vec![],
                            val: o,
                            ty: t,
                        });
                        args.push(Arg::Ptr(s, vec![]));
                    }
                    Val::Unit => return Val::Unit,
                }
            } else {
                let v = self.expr(a, Some(&pt));
                let Some((o, t)) = self.operand(v, start(a)) else {
                    return Val::Unit;
                };
                args.push(Arg::Val(o, t));
            }
        }
        let ret = cty(&sig.ret, self.typed).unwrap_or(CTy::Unit);
        if ret == CTy::Unit {
            self.emit(Inst::Call {
                dst: None,
                func: name.to_string(),
                args,
                ret,
            });
            return Val::Unit;
        }
        let dst = self.temp();
        self.emit(Inst::Call {
            dst: Some(dst),
            func: name.to_string(),
            args,
            ret: ret.clone(),
        });
        if let CTy::Struct(_) = ret {
            // keep struct results in memory
            let s = self.func.slots.len();
            self.func.slots.push(Slot {
                name: format!("<ret{s}>"),
                ty: ret.clone(),
                param: None,
                by_ptr: false,
            });
            self.emit(Inst::Store {
                slot: s,
                path: vec![],
                val: Operand::Temp(dst),
                ty: ret.clone(),
            });
            return Val::Place(s, vec![], ret);
        }
        Val::Op(Operand::Temp(dst), ret)
    }

    /// `println("text {name} more")`: string interpolation of locals and
    /// fields (`{p.x}`), or `println(expr)` for a single scalar.
    fn print(&mut self, args: &[&Node], newline: bool, off: usize) -> Val {
        let mut parts = vec![];
        for a in args {
            let lit = (a.kind == N::Literal)
                .then(|| tokens(a).next().copied())
                .flatten()
                .filter(|t| t.kind == T::Str);
            if let Some(t) = lit {
                let raw = self.text(&t);
                let body = &raw[1..raw.len().saturating_sub(1)];
                self.interpolate(body, &mut parts, t.start);
            } else {
                let v = self.expr(a, None);
                if let Some((o, t)) = self.operand(v, off) {
                    if let CTy::Struct(_) = t {
                        self.unsupported(off, "printing a struct".into());
                    } else {
                        parts.push(PrintPart::Val(o, t));
                    }
                }
            }
        }
        self.emit(Inst::Print { parts, newline });
        Val::Unit
    }

    fn interpolate(&mut self, body: &str, parts: &mut Vec<PrintPart>, off: usize) {
        let mut text = String::new();
        let mut chars = body.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '\\' => match chars.next() {
                    Some('n') => text.push('\n'),
                    Some('t') => text.push('\t'),
                    Some(o) => text.push(o),
                    None => {}
                },
                '{' if chars.peek() == Some(&'{') => {
                    chars.next();
                    text.push('{');
                }
                '{' => {
                    let mut name = String::new();
                    for c in chars.by_ref() {
                        if c == '}' {
                            break;
                        }
                        name.push(c);
                    }
                    if !text.is_empty() {
                        parts.push(PrintPart::Text(std::mem::take(&mut text)));
                    }
                    let mut segs = name.trim().split('.');
                    let base = segs.next().unwrap_or("");
                    let Some(slot) = self.lookup(base) else {
                        self.unsupported(off, format!("interpolating `{{{name}}}` (unknown name)"));
                        continue;
                    };
                    let mut ty = self.func.slots[slot].ty.clone();
                    let mut path = vec![];
                    for f in segs {
                        let CTy::Struct(sn) = &ty else { break };
                        match self.field_index(&sn.clone(), f) {
                            Some((i, ft)) => {
                                path.push(i);
                                ty = ft;
                            }
                            None => break,
                        }
                    }
                    if let CTy::Struct(_) = ty {
                        self.unsupported(off, format!("interpolating struct `{{{name}}}`"));
                        continue;
                    }
                    let dst = self.temp();
                    self.emit(Inst::Load {
                        dst,
                        slot,
                        path,
                        ty: ty.clone(),
                    });
                    parts.push(PrintPart::Val(Operand::Temp(dst), ty));
                }
                '}' if chars.peek() == Some(&'}') => {
                    chars.next();
                    text.push('}');
                }
                c => text.push(c),
            }
        }
        if !text.is_empty() {
            parts.push(PrintPart::Text(text));
        }
    }
}
