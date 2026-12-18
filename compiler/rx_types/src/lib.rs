//! Basic type checker for Rust-X (week 2 prototype).
//!
//! Supports primitive types, structs, generic type applications such as
//! `Vec[i32]` (opaque, from the standard library), `read T` / `write T`
//! references, function signatures and struct literals. Types the checker
//! does not model yet (method calls, standard library paths like `Vec::new()`)
//! are `Unknown`, which is compatible with everything, so the checker never
//! rejects a program because of a missing feature.

use rx_lexer::{Token, TokenKind as T};
use rx_syntax::{Element, Node, NodeKind as N, Parse};
use std::collections::HashMap;
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ty {
    Prim(&'static str),
    /// Integer literal: compatible with every integer type, defaults to `i32`.
    IntLit,
    /// Float literal: compatible with `f32`/`f64`, defaults to `f64`.
    FloatLit,
    Unit,
    Named(String, Vec<Ty>),
    Ref {
        write: bool,
        inner: Box<Ty>,
    },
    Unknown,
}

const INTS: &[&str] = &[
    "i8", "i16", "i32", "i64", "i128", "isize", "u8", "u16", "u32", "u64", "u128", "usize",
];
const PRIMS: &[&str] = &[
    "i8", "i16", "i32", "i64", "i128", "isize", "u8", "u16", "u32", "u64", "u128", "usize", "f32",
    "f64", "bool", "char", "str",
];
/// Standard library types that are known by name but not modelled yet.
const STD_TYPES: &[&str] = &["Vec", "Option", "Result", "Map", "Set", "Box", "String"];
/// Built-in functions: variadic, accept anything, return unit.
const PRELUDE_FNS: &[&str] = &["println", "print", "eprintln", "assert", "panic"];

impl Ty {
    pub fn is_copy(&self) -> bool {
        match self {
            Ty::Prim(_) | Ty::IntLit | Ty::FloatLit | Ty::Unit => true,
            Ty::Ref { write, .. } => !write,
            Ty::Named(..) | Ty::Unknown => false,
        }
    }

    fn is_int(&self) -> bool {
        matches!(self, Ty::IntLit) || matches!(self, Ty::Prim(p) if INTS.contains(p))
    }

    fn is_numeric(&self) -> bool {
        self.is_int()
            || matches!(self, Ty::FloatLit | Ty::Unknown)
            || matches!(self, Ty::Prim("f32" | "f64"))
    }

    /// Literal types get their default concrete type.
    pub fn defaulted(self) -> Ty {
        match self {
            Ty::IntLit => Ty::Prim("i32"),
            Ty::FloatLit => Ty::Prim("f64"),
            t => t,
        }
    }

    /// Type of a field path inside this type.
    pub fn field<'a>(&self, structs: &'a HashMap<String, StructDef>, name: &str) -> Option<&'a Ty> {
        match self {
            Ty::Named(n, _) => structs
                .get(n)?
                .fields
                .iter()
                .find(|(f, _)| f == name)
                .map(|(_, t)| t),
            Ty::Ref { inner, .. } => inner.field(structs, name),
            _ => None,
        }
    }
}

impl fmt::Display for Ty {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Ty::Prim(p) => write!(f, "{p}"),
            Ty::IntLit => write!(f, "{{integer}}"),
            Ty::FloatLit => write!(f, "{{float}}"),
            Ty::Unit => write!(f, "()"),
            Ty::Named(n, args) if args.is_empty() => write!(f, "{n}"),
            Ty::Named(n, args) => {
                let a: Vec<String> = args.iter().map(|t| t.to_string()).collect();
                write!(f, "{n}[{}]", a.join(", "))
            }
            Ty::Ref { write, inner } => {
                write!(f, "{} {inner}", if *write { "write" } else { "read" })
            }
            Ty::Unknown => write!(f, "_"),
        }
    }
}

/// Whether a value of type `got` can be used where `want` is expected.
pub fn compatible(got: &Ty, want: &Ty) -> bool {
    use Ty::*;
    match (got, want) {
        (Unknown, _) | (_, Unknown) => true,
        (IntLit, w) => w.is_int(),
        (g, IntLit) => g.is_int(),
        (FloatLit, Prim("f32" | "f64") | FloatLit) | (Prim("f32" | "f64"), FloatLit) => true,
        (Prim(a), Prim(b)) => a == b,
        (Unit, Unit) => true,
        (Named(a, aa), Named(b, ba)) => {
            a == b && aa.len() == ba.len() && aa.iter().zip(ba).all(|(x, y)| compatible(x, y))
        }
        (
            Ref {
                write: gw,
                inner: gi,
            },
            Ref {
                write: ww,
                inner: wi,
            },
        ) => (*gw || !*ww) && compatible(gi, wi),
        // passing a value where a reference parameter is expected: the
        // borrow is created automatically (RFC-001 §4.2)
        (g, Ref { inner, .. }) => compatible(g, inner),
        _ => false,
    }
}

#[derive(Debug, Clone)]
pub struct StructDef {
    pub fields: Vec<(String, Ty)>,
}

#[derive(Debug, Clone)]
pub struct FnSig {
    pub params: Vec<(String, Ty)>,
    pub ret: Ty,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub offset: usize,
    pub message: String,
}

#[derive(Debug, Default)]
pub struct Typed {
    pub diagnostics: Vec<Diagnostic>,
    pub structs: HashMap<String, StructDef>,
    pub fns: HashMap<String, FnSig>,
    /// Type of every binding (let or parameter), keyed by the byte offset of
    /// its name token.
    pub bindings: HashMap<usize, Ty>,
    /// Resolved method calls: byte offset of the `CallExpr` → function name
    /// (`Owner::method`). The receiver is passed as the first argument.
    pub methods: HashMap<usize, String>,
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

fn is_type_node(n: &Node) -> bool {
    matches!(n.kind, N::TypePath | N::RefType)
}

fn name_token(n: &Node) -> Option<&Token> {
    tokens(n).find(|t| t.kind == T::Ident)
}

// ---------------------------------------------------------------------------
// Checker
// ---------------------------------------------------------------------------

pub fn check(parse: &Parse) -> Typed {
    let mut c = Checker {
        src: &parse.src,
        out: Typed::default(),
        scopes: vec![],
        ret: Ty::Unit,
    };
    let items: Vec<&Node> = nodes(&parse.root).collect();

    // 1. struct names (so fields can refer to other structs)
    for it in items.iter().filter(|n| n.kind == N::StructItem) {
        if let Some(t) = name_token(it) {
            let name = c.text(t).to_string();
            c.out.structs.insert(name, StructDef { fields: vec![] });
        }
    }
    // 2. struct fields
    for it in items.iter().filter(|n| n.kind == N::StructItem) {
        let Some(t) = name_token(it) else { continue };
        let name = c.text(t).to_string();
        let mut fields = vec![];
        if let Some(fl) = first(it, N::FieldList) {
            for f in nodes(fl).filter(|f| f.kind == N::Field) {
                let fname = tokens(f)
                    .filter(|t| t.kind == T::Ident)
                    .last()
                    .map(|t| c.text(t).to_string())
                    .unwrap_or_default();
                let ty = nodes(f)
                    .find(|n| is_type_node(n))
                    .map(|t| c.ty(t))
                    .unwrap_or(Ty::Unknown);
                fields.push((fname, ty));
            }
        }
        c.out.structs.insert(name, StructDef { fields });
    }
    // 3. function and method signatures
    let decls = parse.fn_decls();
    for d in &decls {
        if let Some(owner) = &d.owner {
            if !c.out.structs.contains_key(owner) {
                c.error(
                    start(d.node),
                    format!("`impl` for unknown struct `{owner}`"),
                );
            }
        }
        let sig = c.signature(d.node, d.owner.as_deref());
        if c.out.fns.insert(d.name.clone(), sig).is_some() {
            c.error(start(d.node), format!("`{}` is defined twice", d.name));
        }
    }
    // 4. bodies
    for d in &decls {
        c.fn_body(d.node, &d.name);
    }
    c.out.diagnostics.sort_by_key(|d| d.offset);
    c.out
}

struct Checker<'a> {
    src: &'a str,
    out: Typed,
    scopes: Vec<HashMap<String, Ty>>,
    ret: Ty,
}

impl Checker<'_> {
    fn text(&self, t: &Token) -> &str {
        t.text(self.src)
    }

    fn error(&mut self, offset: usize, message: String) {
        let d = Diagnostic { offset, message };
        if !self.out.diagnostics.contains(&d) {
            self.out.diagnostics.push(d);
        }
    }

    fn ty(&mut self, n: &Node) -> Ty {
        match n.kind {
            N::RefType => {
                let write = tokens(n)
                    .next()
                    .is_some_and(|t| t.kind == T::Var || self.text(t) == "write")
                    || tokens(n).any(|t| t.kind == T::Var);
                let inner = nodes(n).next().map(|i| self.ty(i)).unwrap_or(Ty::Unknown);
                Ty::Ref {
                    write,
                    inner: Box::new(inner),
                }
            }
            N::TypePath => {
                let name: Vec<String> = tokens(n)
                    .filter(|t| t.kind == T::Ident)
                    .map(|t| self.text(t).to_string())
                    .collect();
                let name = name.join("::");
                let args: Vec<Ty> = first(n, N::TypeArgs)
                    .map(|a| nodes(a).collect::<Vec<_>>())
                    .unwrap_or_default()
                    .into_iter()
                    .map(|a| self.ty(a))
                    .collect();
                if let Some(p) = PRIMS.iter().find(|p| **p == name) {
                    return Ty::Prim(p);
                }
                if !self.out.structs.contains_key(&name) && !STD_TYPES.contains(&name.as_str()) {
                    self.error(start(n), format!("unknown type `{name}`"));
                    return Ty::Unknown;
                }
                Ty::Named(name, args)
            }
            _ => Ty::Unknown,
        }
    }

    fn signature(&mut self, f: &Node, owner: Option<&str>) -> FnSig {
        let mut params = vec![];
        if let Some(pl) = first(f, N::ParamList) {
            for (i, p) in nodes(pl).filter(|p| p.kind == N::Param).enumerate() {
                if rx_syntax::is_self_param(p, self.src) {
                    match owner {
                        Some(o) if i == 0 => {
                            params.push(("self".to_string(), Ty::Named(o.to_string(), vec![])));
                        }
                        _ => {
                            self.error(
                                start(p),
                                "`self` is only allowed as the first parameter of a method"
                                    .to_string(),
                            );
                            params.push(("self".to_string(), Ty::Unknown));
                        }
                    }
                    continue;
                }
                let name = tokens(p)
                    .filter(|t| t.kind == T::Ident)
                    .last()
                    .map(|t| self.text(t).to_string())
                    .unwrap_or_default();
                let ty = nodes(p)
                    .find(|n| is_type_node(n))
                    .map(|t| self.ty(t))
                    .unwrap_or(Ty::Unknown);
                params.push((name, ty));
            }
        }
        let ret = first(f, N::RetType)
            .and_then(|r| nodes(r).find(|n| is_type_node(n)))
            .map(|t| self.ty(t))
            .unwrap_or(Ty::Unit);
        FnSig { params, ret }
    }

    fn fn_body(&mut self, f: &Node, name: &str) {
        let Some(sig) = self.out.fns.get(name).cloned() else {
            return;
        };
        self.ret = sig.ret.clone();
        self.scopes = vec![HashMap::new()];
        if let Some(pl) = first(f, N::ParamList) {
            for (p, (pname, ty)) in nodes(pl).filter(|p| p.kind == N::Param).zip(&sig.params) {
                if let Some(t) = tokens(p).filter(|t| t.kind == T::Ident).last() {
                    self.out.bindings.insert(t.start, ty.clone());
                }
                self.scopes[0].insert(pname.clone(), ty.clone());
            }
        }
        if let Some(b) = first(f, N::Block) {
            self.block(b);
        }
    }

    fn lookup(&self, name: &str) -> Option<Ty> {
        self.scopes.iter().rev().find_map(|s| s.get(name).cloned())
    }

    fn block(&mut self, b: &Node) {
        self.scopes.push(HashMap::new());
        for s in nodes(b) {
            match s.kind {
                N::LetStmt => self.let_stmt(s),
                N::ReturnStmt => {
                    let got = nodes(s).next().map(|e| self.expr(e)).unwrap_or(Ty::Unit);
                    let want = self.ret.clone();
                    if !compatible(&got, &want) {
                        self.error(
                            start(s),
                            format!("expected return type `{want}`, found `{got}`"),
                        );
                    }
                }
                N::ExprStmt => {
                    if let Some(e) = nodes(s).next() {
                        self.expr(e);
                    }
                }
                _ => {}
            }
        }
        self.scopes.pop();
    }

    fn let_stmt(&mut self, s: &Node) {
        let Some(name_tok) = name_token(s) else {
            return;
        };
        let name = self.text(name_tok).to_string();
        let ann = nodes(s).find(|n| is_type_node(n)).map(|t| self.ty(t));
        let init = nodes(s)
            .find(|n| !is_type_node(n))
            .map(|e| (start(e), self.expr(e)));
        let ty = match (ann, init) {
            (Some(a), Some((off, i))) => {
                if !compatible(&i, &a) {
                    self.error(off, format!("expected `{a}`, found `{i}`"));
                }
                a
            }
            (Some(a), None) => a,
            (None, Some((_, i))) => i.defaulted(),
            (None, None) => Ty::Unknown,
        };
        self.out.bindings.insert(name_tok.start, ty.clone());
        self.scopes.last_mut().unwrap().insert(name, ty);
    }

    fn expect(&mut self, e: &Node, want: &Ty) -> Ty {
        let got = self.expr(e);
        if !compatible(&got, want) {
            self.error(start(e), format!("expected `{want}`, found `{got}`"));
        }
        got
    }

    fn expr(&mut self, e: &Node) -> Ty {
        let kids: Vec<&Node> = nodes(e).collect();
        match e.kind {
            N::Literal => match tokens(e).next().map(|t| t.kind) {
                Some(T::Int) => Ty::IntLit,
                Some(T::Float) => Ty::FloatLit,
                Some(T::Str) => Ty::Ref {
                    write: false,
                    inner: Box::new(Ty::Prim("str")),
                },
                Some(T::True | T::False) => Ty::Prim("bool"),
                _ => Ty::Unknown,
            },
            N::NameRef => {
                let toks: Vec<&Token> = tokens(e).filter(|t| t.kind == T::Ident).collect();
                if toks.len() != 1 {
                    return Ty::Unknown; // paths like `Vec::new` are not modelled yet
                }
                let name = self.text(toks[0]).to_string();
                if let Some(t) = self.lookup(&name) {
                    return t;
                }
                if self.out.fns.contains_key(&name) || PRELUDE_FNS.contains(&name.as_str()) {
                    return Ty::Unknown;
                }
                self.error(
                    start(e),
                    format!("cannot find value `{name}` in this scope"),
                );
                Ty::Unknown
            }
            N::ParenExpr | N::TryExpr => kids.first().map(|k| self.expr(k)).unwrap_or(Ty::Unknown),
            N::PermExpr => {
                let word = tokens(e)
                    .next()
                    .map(|t| self.text(t).to_string())
                    .unwrap_or_default();
                let inner = kids.first().map(|k| self.expr(k)).unwrap_or(Ty::Unknown);
                match word.as_str() {
                    "read" => Ty::Ref {
                        write: false,
                        inner: Box::new(inner),
                    },
                    "write" => Ty::Ref {
                        write: true,
                        inner: Box::new(inner),
                    },
                    _ => inner,
                }
            }
            N::PrefixExpr => {
                let op = tokens(e).next().map(|t| t.kind);
                let inner = kids.first().map(|k| self.expr(k)).unwrap_or(Ty::Unknown);
                match op {
                    Some(T::Minus) => {
                        if !inner.is_numeric() {
                            self.error(start(e), format!("cannot negate `{inner}`"));
                        }
                        inner
                    }
                    Some(T::Bang) => {
                        if !compatible(&inner, &Ty::Prim("bool")) {
                            self.error(start(e), format!("expected `bool`, found `{inner}`"));
                        }
                        Ty::Prim("bool")
                    }
                    Some(T::Amp) => {
                        let write = tokens(e).any(|t| t.kind == T::Var);
                        Ty::Ref {
                            write,
                            inner: Box::new(inner),
                        }
                    }
                    _ => Ty::Unknown,
                }
            }
            N::FieldExpr => {
                let base = kids.first().map(|k| self.expr(k)).unwrap_or(Ty::Unknown);
                let fname = tokens(e)
                    .filter(|t| matches!(t.kind, T::Ident | T::Int))
                    .last()
                    .map(|t| self.text(t).to_string())
                    .unwrap_or_default();
                let target = match &base {
                    Ty::Ref { inner, .. } => inner.as_ref(),
                    t => t,
                };
                match target {
                    Ty::Named(n, _) if self.out.structs.contains_key(n) => {
                        match target.field(&self.out.structs, &fname) {
                            Some(t) => t.clone(),
                            None => {
                                self.error(
                                    start(e),
                                    format!("no field `{fname}` on type `{target}`"),
                                );
                                Ty::Unknown
                            }
                        }
                    }
                    Ty::Unknown | Ty::Named(..) => Ty::Unknown,
                    other => {
                        let other = other.clone();
                        self.error(start(e), format!("no field `{fname}` on type `{other}`"));
                        Ty::Unknown
                    }
                }
            }
            N::BinExpr => self.bin_expr(e),
            N::CallExpr => self.call(e),
            N::StructLit => self.struct_lit(e),
            N::Block => {
                self.block(e);
                Ty::Unit
            }
            N::IfExpr => {
                if let Some(c) = kids.first() {
                    self.expect(c, &Ty::Prim("bool"));
                }
                for k in kids.iter().skip(1) {
                    self.expr(k);
                }
                Ty::Unit
            }
            N::WhileExpr => {
                if let Some(c) = kids.first() {
                    self.expect(c, &Ty::Prim("bool"));
                }
                if let Some(b) = kids.get(1) {
                    self.expr(b);
                }
                Ty::Unit
            }
            _ => Ty::Unknown,
        }
    }

    fn bin_expr(&mut self, e: &Node) -> Ty {
        let kids: Vec<&Node> = nodes(e).collect();
        let op = tokens(e).next().map(|t| t.kind);
        let (Some(l), Some(r)) = (kids.first(), kids.get(1)) else {
            return Ty::Unknown;
        };
        if op == Some(T::PipeGt) {
            let arg = self.expr(l);
            let callee = tokens(r).next().map(|t| self.text(t).to_string());
            return self.call_named(callee.as_deref(), start(e), vec![(start(l), arg)]);
        }
        let lt = self.expr(l);
        let rt = self.expr(r);
        let off = start(e);
        let unify = |a: Ty, b: Ty| match (&a, &b) {
            (Ty::IntLit | Ty::FloatLit | Ty::Unknown, _) => b,
            _ => a,
        };
        match op {
            Some(T::Eq) => {
                if !compatible(&rt, &lt) {
                    self.error(start(r), format!("expected `{lt}`, found `{rt}`"));
                }
                Ty::Unit
            }
            Some(T::PlusEq | T::MinusEq | T::StarEq | T::SlashEq) => {
                if !lt.is_numeric() || !compatible(&rt, &lt) {
                    self.error(off, format!("cannot apply arithmetic to `{lt}` and `{rt}`"));
                }
                Ty::Unit
            }
            Some(T::Plus | T::Minus | T::Star | T::Slash | T::Percent) => {
                if !lt.is_numeric() || !rt.is_numeric() || !compatible(&rt, &lt) {
                    self.error(off, format!("cannot apply arithmetic to `{lt}` and `{rt}`"));
                    return Ty::Unknown;
                }
                unify(lt, rt)
            }
            Some(T::EqEq | T::BangEq | T::Lt | T::LtEq | T::Gt | T::GtEq) => {
                if !compatible(&rt, &lt) {
                    self.error(off, format!("cannot compare `{lt}` with `{rt}`"));
                }
                Ty::Prim("bool")
            }
            Some(T::AmpAmp | T::PipePipe) => {
                let b = Ty::Prim("bool");
                if !compatible(&lt, &b) || !compatible(&rt, &b) {
                    self.error(
                        off,
                        format!("expected `bool` operands, found `{lt}` and `{rt}`"),
                    );
                }
                b
            }
            _ => Ty::Unknown,
        }
    }

    fn call(&mut self, e: &Node) -> Ty {
        let kids: Vec<&Node> = nodes(e).collect();
        let Some(callee) = kids.first() else {
            return Ty::Unknown;
        };
        let arg_nodes: Vec<&Node> = kids
            .iter()
            .find(|n| n.kind == N::ArgList)
            .map(|a| nodes(a).collect())
            .unwrap_or_default();
        let args: Vec<(usize, Ty)> = arg_nodes.iter().map(|a| (start(a), self.expr(a))).collect();
        match callee.kind {
            N::NameRef if tokens(callee).filter(|t| t.kind == T::Ident).count() == 1 => {
                let name = tokens(callee).next().map(|t| self.text(t).to_string());
                self.call_named(name.as_deref(), start(e), args)
            }
            N::NameRef => {
                // `Point::new(..)`: an associated function of a user struct.
                // Other paths (`Vec::new()`) are standard library, not modelled yet.
                let segs: Vec<String> = tokens(callee)
                    .filter(|t| t.kind == T::Ident)
                    .map(|t| self.text(t).to_string())
                    .collect();
                let path = segs.join("::");
                if self.out.fns.contains_key(&path) {
                    self.call_named(Some(&path), start(e), args)
                } else if segs.len() == 2 && self.out.structs.contains_key(&segs[0]) {
                    self.error(
                        start(e),
                        format!("no function `{}` on type `{}`", segs[1], segs[0]),
                    );
                    Ty::Unknown
                } else {
                    Ty::Unknown
                }
            }
            N::FieldExpr => {
                let Some(recv) = nodes(callee).next() else {
                    return Ty::Unknown;
                };
                let rt = self.expr(recv);
                let mname = tokens(callee)
                    .filter(|t| t.kind == T::Ident)
                    .last()
                    .map(|t| self.text(t).to_string())
                    .unwrap_or_default();
                let target = match &rt {
                    Ty::Ref { inner, .. } => inner.as_ref().clone(),
                    t => t.clone(),
                };
                let Ty::Named(owner, _) = &target else {
                    return Ty::Unknown;
                };
                if !self.out.structs.contains_key(owner) {
                    // standard library types: methods not modelled yet
                    return Ty::Unknown;
                }
                let full = format!("{owner}::{mname}");
                let Some(sig) = self.out.fns.get(&full).cloned() else {
                    self.error(start(e), format!("no method `{mname}` on type `{owner}`"));
                    return Ty::Unknown;
                };
                if sig.params.first().map(|p| p.0.as_str()) != Some("self") {
                    self.error(
                        start(e),
                        format!("`{full}` has no `self` parameter; call it as `{full}(..)`"),
                    );
                    return Ty::Unknown;
                }
                self.out.methods.insert(start(e), full.clone());
                let mut all = vec![(start(recv), target)];
                all.extend(args);
                self.call_named(Some(&full), start(e), all)
            }
            _ => Ty::Unknown,
        }
    }

    fn call_named(&mut self, name: Option<&str>, off: usize, args: Vec<(usize, Ty)>) -> Ty {
        let Some(name) = name else { return Ty::Unknown };
        if PRELUDE_FNS.contains(&name) {
            return Ty::Unit;
        }
        let Some(sig) = self.out.fns.get(name).cloned() else {
            self.error(off, format!("cannot find function `{name}`"));
            return Ty::Unknown;
        };
        if sig.params.len() != args.len() {
            self.error(
                off,
                format!(
                    "`{name}` takes {} argument(s) but {} were given",
                    sig.params.len(),
                    args.len()
                ),
            );
        }
        for ((aoff, got), (pname, want)) in args.iter().zip(&sig.params) {
            if !compatible(got, want) {
                self.error(
                    *aoff,
                    format!("argument `{pname}` of `{name}`: expected `{want}`, found `{got}`"),
                );
            }
        }
        sig.ret
    }

    fn struct_lit(&mut self, e: &Node) -> Ty {
        let name = first(e, N::NameRef)
            .and_then(|n| tokens(n).next())
            .map(|t| self.text(t).to_string())
            .unwrap_or_default();
        let Some(def) = self.out.structs.get(&name).cloned() else {
            self.error(start(e), format!("unknown struct `{name}`"));
            return Ty::Unknown;
        };
        let mut seen = vec![];
        for f in nodes(e).filter(|n| n.kind == N::StructLitField) {
            let Some(ft) = tokens(f).find(|t| t.kind == T::Ident) else {
                continue;
            };
            let fname = self.text(ft).to_string();
            let got = match nodes(f).next() {
                Some(v) => self.expr(v),
                // shorthand `Point { x }`
                None => self.lookup(&fname).unwrap_or_else(|| {
                    self.error(
                        ft.start,
                        format!("cannot find value `{fname}` in this scope"),
                    );
                    Ty::Unknown
                }),
            };
            match def.fields.iter().find(|(n, _)| *n == fname) {
                Some((_, want)) => {
                    if !compatible(&got, want) {
                        self.error(
                            ft.start,
                            format!("field `{fname}`: expected `{want}`, found `{got}`"),
                        );
                    }
                }
                None => self.error(ft.start, format!("struct `{name}` has no field `{fname}`")),
            }
            seen.push(fname);
        }
        let missing: Vec<&str> = def
            .fields
            .iter()
            .map(|(n, _)| n.as_str())
            .filter(|n| !seen.iter().any(|s| s == n))
            .collect();
        if !missing.is_empty() {
            self.error(
                start(e),
                format!("missing field(s) in `{name}`: {}", missing.join(", ")),
            );
        }
        Ty::Named(name, vec![])
    }
}

#[cfg(test)]
mod tests;
