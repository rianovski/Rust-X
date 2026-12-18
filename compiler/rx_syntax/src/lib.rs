//! Lossless concrete syntax tree (CST) and parser for Rust-X.
//!
//! The parser never fails: unexpected input is wrapped in `Error` nodes and
//! reported as diagnostics, and every token (trivia included) ends up in the
//! tree, so `tree.text()` always reproduces the input exactly.

use rx_lexer::{tokenize, Token, TokenKind as T};
use std::fmt::Write as _;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeKind {
    SourceFile,
    FnItem,
    StructItem,
    /// `impl Point { fn len(self) -> i64 { ... } }`
    ImplItem,
    ParamList,
    Param,
    FieldList,
    Field,
    RetType,
    TypePath,
    TypeArgs,
    RefType,
    Block,
    LetStmt,
    ReturnStmt,
    WhileExpr,
    IfExpr,
    ExprStmt,
    Literal,
    NameRef,
    BinExpr,
    PrefixExpr,
    CallExpr,
    ArgList,
    FieldExpr,
    TryExpr,
    ParenExpr,
    /// `read e`, `write e`, `own e`: explicit borrow / move marker.
    PermExpr,
    /// `Point { x: 1, y }`
    StructLit,
    StructLitField,
    Error,
}

#[derive(Debug, Clone)]
pub enum Element {
    Node(Node),
    Token(Token),
}

#[derive(Debug, Clone)]
pub struct Node {
    pub kind: NodeKind,
    pub children: Vec<Element>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub start: usize,
    pub end: usize,
    pub message: String,
}

pub struct Parse {
    pub src: String,
    pub root: Node,
    pub errors: Vec<Diagnostic>,
}

impl Parse {
    /// Reconstructs the source text from the tree.
    pub fn text(&self) -> String {
        let mut s = String::new();
        fn go(n: &Node, src: &str, out: &mut String) {
            for c in &n.children {
                match c {
                    Element::Node(n) => go(n, src, out),
                    Element::Token(t) => out.push_str(t.text(src)),
                }
            }
        }
        go(&self.root, &self.src, &mut s);
        s
    }

    /// Debug dump of the tree, one element per line, trivia omitted.
    pub fn debug_tree(&self) -> String {
        let mut s = String::new();
        fn go(n: &Node, src: &str, depth: usize, out: &mut String) {
            let _ = writeln!(out, "{}{:?}", "  ".repeat(depth), n.kind);
            for c in &n.children {
                match c {
                    Element::Node(n) => go(n, src, depth + 1, out),
                    Element::Token(t) if t.kind.is_trivia() || t.kind == T::Newline => {}
                    Element::Token(t) => {
                        let _ = writeln!(
                            out,
                            "{}{:?} {:?}",
                            "  ".repeat(depth + 1),
                            t.kind,
                            t.text(src)
                        );
                    }
                }
            }
        }
        go(&self.root, &self.src, 0, &mut s);
        s
    }
}

/// A function declaration: a free `fn`, or a method inside `impl Owner`.
pub struct FnDecl<'a> {
    pub node: &'a Node,
    /// The `impl` type for methods.
    pub owner: Option<String>,
    /// `name` for free functions, `Owner::name` for methods.
    pub name: String,
}

impl Parse {
    /// All functions in source order, methods included.
    pub fn fn_decls(&self) -> Vec<FnDecl<'_>> {
        fn ident<'a>(n: &Node, src: &'a str) -> Option<&'a str> {
            n.children.iter().find_map(|c| match c {
                Element::Token(t) if t.kind == T::Ident => Some(t.text(src)),
                _ => None,
            })
        }
        let mut out = vec![];
        for c in &self.root.children {
            let Element::Node(n) = c else { continue };
            match n.kind {
                NodeKind::FnItem => {
                    if let Some(name) = ident(n, &self.src) {
                        out.push(FnDecl {
                            node: n,
                            owner: None,
                            name: name.to_string(),
                        });
                    }
                }
                NodeKind::ImplItem => {
                    let Some(owner) = ident(n, &self.src) else {
                        continue;
                    };
                    for c in &n.children {
                        let Element::Node(f) = c else { continue };
                        if f.kind != NodeKind::FnItem {
                            continue;
                        }
                        if let Some(name) = ident(f, &self.src) {
                            out.push(FnDecl {
                                node: f,
                                owner: Some(owner.to_string()),
                                name: format!("{owner}::{name}"),
                            });
                        }
                    }
                }
                _ => {}
            }
        }
        out
    }
}

/// True for the `self` parameter of a method (written without a type).
pub fn is_self_param(p: &Node, src: &str) -> bool {
    p.kind == NodeKind::Param
        && p.children
            .iter()
            .any(|c| matches!(c, Element::Token(t) if t.kind == T::Ident && t.text(src) == "self"))
        && !p
            .children
            .iter()
            .any(|c| matches!(c, Element::Token(t) if t.kind == T::Colon))
}

pub fn parse(src: &str) -> Parse {
    let tokens = tokenize(src);
    let mut p = Parser {
        src: src.to_string(),
        tokens,
        pos: 0,
        stack: vec![],
        errors: vec![],
        nl_sensitive: vec![true],
        no_struct: false,
    };
    p.start(NodeKind::SourceFile);
    p.source_file();
    let root = p.finish_root();
    Parse {
        src: src.to_string(),
        root,
        errors: p.errors,
    }
}

struct Parser {
    src: String,
    tokens: Vec<Token>,
    pos: usize,
    stack: Vec<Node>,
    errors: Vec<Diagnostic>,
    /// Whether newlines end statements in the current context.
    /// Inside `()` and `[]` they are treated as trivia.
    nl_sensitive: Vec<bool>,
    /// Struct literals are not allowed directly in `if`/`while` conditions,
    /// where `{` starts the body.
    no_struct: bool,
}

impl Parser {
    // ---- tree building ----

    fn start(&mut self, kind: NodeKind) {
        self.stack.push(Node {
            kind,
            children: vec![],
        });
    }

    fn finish(&mut self) {
        let n = self.stack.pop().unwrap();
        self.stack
            .last_mut()
            .unwrap()
            .children
            .push(Element::Node(n));
    }

    /// Wraps the last `n_children` children of the current node into a new node.
    fn wrap_last(&mut self, kind: NodeKind, from: usize) {
        let cur = self.stack.last_mut().unwrap();
        let children = cur.children.split_off(from);
        cur.children.push(Element::Node(Node { kind, children }));
    }

    fn checkpoint(&self) -> usize {
        self.stack.last().unwrap().children.len()
    }

    fn finish_root(&mut self) -> Node {
        // attach any remaining tokens
        while self.pos < self.tokens.len() {
            let t = self.tokens[self.pos];
            self.stack
                .last_mut()
                .unwrap()
                .children
                .push(Element::Token(t));
            self.pos += 1;
        }
        self.stack.pop().unwrap()
    }

    // ---- token access ----

    fn is_skippable(&self, k: T) -> bool {
        k.is_trivia() || (k == T::Newline && !*self.nl_sensitive.last().unwrap())
    }

    fn skip_trivia(&mut self) {
        while self.pos < self.tokens.len() && self.is_skippable(self.tokens[self.pos].kind) {
            let t = self.tokens[self.pos];
            self.stack
                .last_mut()
                .unwrap()
                .children
                .push(Element::Token(t));
            self.pos += 1;
        }
    }

    fn skip_newlines(&mut self) {
        loop {
            self.skip_trivia();
            if self.at_raw(T::Newline) || self.at_raw(T::Semi) {
                self.bump_raw();
            } else {
                break;
            }
        }
    }

    fn at_raw(&self, k: T) -> bool {
        self.tokens.get(self.pos).map(|t| t.kind) == Some(k)
    }

    fn bump_raw(&mut self) {
        let t = self.tokens[self.pos];
        self.stack
            .last_mut()
            .unwrap()
            .children
            .push(Element::Token(t));
        self.pos += 1;
    }

    fn current(&mut self) -> Option<T> {
        self.skip_trivia();
        self.tokens.get(self.pos).map(|t| t.kind)
    }

    fn at(&mut self, k: T) -> bool {
        self.current() == Some(k)
    }

    /// True if the current token is the contextual keyword `read`, `write`
    /// or `own` (an identifier) and the next non-trivia token can start an
    /// operand name, e.g. `read x`, `own self.buf`. `read(x)` stays a call.
    fn at_perm_word(&mut self) -> bool {
        if !self.at(T::Ident) {
            return false;
        }
        let t = self.tokens[self.pos];
        let text = &self.src[t.start..t.end];
        if !matches!(text, "read" | "write" | "own") {
            return false;
        }
        let next = self.tokens[self.pos + 1..]
            .iter()
            .find(|t| !t.kind.is_trivia())
            .map(|t| t.kind);
        matches!(next, Some(T::Ident))
    }

    fn at_eof(&mut self) -> bool {
        self.current().is_none()
    }

    fn bump(&mut self) {
        self.skip_trivia();
        if self.pos < self.tokens.len() {
            self.bump_raw();
        }
    }

    fn eat(&mut self, k: T) -> bool {
        if self.at(k) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn error_here(&mut self, msg: impl Into<String>) {
        self.skip_trivia();
        let (start, end) = match self.tokens.get(self.pos) {
            Some(t) => (t.start, t.end),
            None => {
                let e = self.tokens.last().map(|t| t.end).unwrap_or(0);
                (e, e)
            }
        };
        self.errors.push(Diagnostic {
            start,
            end,
            message: msg.into(),
        });
    }

    fn expect(&mut self, k: T) -> bool {
        if self.eat(k) {
            return true;
        }
        self.error_here(format!("expected {k:?}"));
        false
    }

    /// Reports an error and consumes one token into an `Error` node.
    fn error_bump(&mut self, msg: impl Into<String>) {
        self.error_here(msg);
        self.start(NodeKind::Error);
        self.bump();
        self.finish();
    }

    fn with_nl<R>(&mut self, sensitive: bool, f: impl FnOnce(&mut Self) -> R) -> R {
        self.nl_sensitive.push(sensitive);
        let r = f(self);
        self.nl_sensitive.pop();
        r
    }

    // ---- grammar ----

    fn source_file(&mut self) {
        loop {
            self.skip_newlines();
            if self.at_eof() {
                break;
            }
            self.item();
        }
    }

    fn item(&mut self) {
        let pub_cp = self.checkpoint();
        let has_pub = self.eat(T::Pub);
        match self.current() {
            Some(T::Fn) => self.fn_item(has_pub.then_some(pub_cp)),
            Some(T::Struct) => self.struct_item(has_pub.then_some(pub_cp)),
            Some(T::Impl) if !has_pub => self.impl_item(),
            _ => self.error_bump("expected an item (`fn`, `struct` or `impl`)"),
        }
    }

    fn begin_item(&mut self, kind: NodeKind, pub_cp: Option<usize>) {
        match pub_cp {
            Some(cp) => {
                // move the already-parsed `pub` token into the new node
                let cur = self.stack.last_mut().unwrap();
                let children = cur.children.split_off(cp);
                self.stack.push(Node { kind, children });
            }
            None => self.start(kind),
        }
    }

    fn fn_item(&mut self, pub_cp: Option<usize>) {
        self.begin_item(NodeKind::FnItem, pub_cp);
        self.bump(); // fn
        self.expect(T::Ident);
        self.with_nl(false, |p| {
            p.start(NodeKind::ParamList);
            if p.expect(T::LParen) {
                while !p.at(T::RParen) && !p.at_eof() {
                    p.start(NodeKind::Param);
                    if p.at_perm_word() {
                        p.bump(); // explicit mode
                    }
                    let is_self = p.at_self();
                    p.expect(T::Ident);
                    // `self` takes the type of the enclosing `impl`
                    if !(is_self && !p.at(T::Colon)) {
                        p.expect(T::Colon);
                        p.ty();
                    }
                    p.finish();
                    if !p.eat(T::Comma) {
                        break;
                    }
                }
                p.expect(T::RParen);
            }
            p.finish();
        });
        if self.at(T::Arrow) {
            self.start(NodeKind::RetType);
            self.bump();
            self.ty();
            self.finish();
        }
        self.block();
        self.finish();
    }

    fn impl_item(&mut self) {
        self.start(NodeKind::ImplItem);
        self.bump(); // impl
        self.expect(T::Ident);
        if self.expect(T::LBrace) {
            loop {
                self.skip_newlines();
                if self.at(T::RBrace) || self.at_eof() {
                    break;
                }
                let pub_cp = self.checkpoint();
                let has_pub = self.eat(T::Pub);
                if self.at(T::Fn) {
                    self.fn_item(has_pub.then_some(pub_cp));
                } else {
                    self.error_bump("expected `fn` inside `impl`");
                }
            }
            self.expect(T::RBrace);
        }
        self.finish();
    }

    fn at_self(&mut self) -> bool {
        if !self.at(T::Ident) {
            return false;
        }
        let t = self.tokens[self.pos];
        &self.src[t.start..t.end] == "self"
    }

    fn struct_item(&mut self, pub_cp: Option<usize>) {
        self.begin_item(NodeKind::StructItem, pub_cp);
        self.bump(); // struct
        self.expect(T::Ident);
        self.with_nl(false, |p| {
            p.start(NodeKind::FieldList);
            if p.expect(T::LBrace) {
                while !p.at(T::RBrace) && !p.at_eof() {
                    p.start(NodeKind::Field);
                    p.eat(T::Pub);
                    p.expect(T::Ident);
                    p.expect(T::Colon);
                    p.ty();
                    p.finish();
                    if !p.eat(T::Comma) {
                        break;
                    }
                }
                p.expect(T::RBrace);
            }
            p.finish();
        });
        self.finish();
    }

    fn ty(&mut self) {
        if self.at_perm_word() {
            self.start(NodeKind::RefType);
            self.bump();
            self.ty();
            self.finish();
            return;
        }
        match self.current() {
            Some(T::Amp) => {
                self.start(NodeKind::RefType);
                self.bump();
                self.eat(T::Var);
                self.ty();
                self.finish();
            }
            Some(T::Ident) => {
                self.start(NodeKind::TypePath);
                self.bump();
                while self.eat(T::ColonColon) {
                    self.expect(T::Ident);
                }
                if self.at(T::LBracket) {
                    self.with_nl(false, |p| {
                        p.start(NodeKind::TypeArgs);
                        p.bump();
                        while !p.at(T::RBracket) && !p.at_eof() {
                            p.ty();
                            if !p.eat(T::Comma) {
                                break;
                            }
                        }
                        p.expect(T::RBracket);
                        p.finish();
                    });
                }
                self.finish();
            }
            _ => {
                self.error_here("expected a type");
            }
        }
    }

    fn block(&mut self) {
        self.with_nl(true, |p| {
            p.start(NodeKind::Block);
            if p.expect(T::LBrace) {
                loop {
                    p.skip_newlines();
                    if p.at(T::RBrace) || p.at_eof() {
                        break;
                    }
                    p.stmt();
                    // a statement must end with newline, `;` or `}`
                    p.skip_trivia();
                    if !(p.at_raw(T::Newline) || p.at_raw(T::Semi) || p.at(T::RBrace) || p.at_eof())
                    {
                        p.error_bump("expected end of statement");
                    }
                }
                p.expect(T::RBrace);
            }
            p.finish();
        });
    }

    fn stmt(&mut self) {
        match self.current() {
            Some(T::Let) | Some(T::Var) => {
                self.start(NodeKind::LetStmt);
                self.bump();
                self.expect(T::Ident);
                if self.eat(T::Colon) {
                    self.ty();
                }
                if self.expect(T::Eq) {
                    self.expr();
                }
                self.finish();
            }
            Some(T::Return) => {
                self.start(NodeKind::ReturnStmt);
                self.bump();
                self.skip_trivia();
                if !(self.at_raw(T::Newline) || self.at_raw(T::Semi) || self.at(T::RBrace)) {
                    self.expr();
                }
                self.finish();
            }
            _ => {
                self.start(NodeKind::ExprStmt);
                self.expr();
                self.finish();
            }
        }
    }

    fn expr(&mut self) {
        self.expr_bp(0);
    }

    fn infix_bp(k: T) -> Option<(u8, u8)> {
        use T::*;
        Some(match k {
            Eq | PlusEq | MinusEq | StarEq | SlashEq => (2, 1),
            PipeGt => (3, 4),
            PipePipe => (5, 6),
            AmpAmp => (7, 8),
            EqEq | BangEq | Lt | LtEq | Gt | GtEq => (9, 10),
            Plus | Minus => (11, 12),
            Star | Slash | Percent => (13, 14),
            _ => return None,
        })
    }

    fn expr_bp(&mut self, min_bp: u8) {
        let cp = self.checkpoint();
        self.atom_or_prefix();
        while let Some(k) = self.current() {
            match k {
                T::LParen => {
                    self.with_nl(false, |p| {
                        p.start(NodeKind::ArgList);
                        p.bump();
                        while !p.at(T::RParen) && !p.at_eof() {
                            p.expr();
                            if !p.eat(T::Comma) {
                                break;
                            }
                        }
                        p.expect(T::RParen);
                        p.finish();
                    });
                    self.wrap_last(NodeKind::CallExpr, cp);
                    continue;
                }
                T::Dot => {
                    self.bump();
                    if !self.eat(T::Ident) {
                        self.expect(T::Int);
                    }
                    self.wrap_last(NodeKind::FieldExpr, cp);
                    continue;
                }
                T::Question => {
                    self.bump();
                    self.wrap_last(NodeKind::TryExpr, cp);
                    continue;
                }
                _ => {}
            }
            let Some((l, r)) = Self::infix_bp(k) else {
                break;
            };
            if l < min_bp {
                break;
            }
            self.bump();
            // an operator at end of line continues the expression
            self.with_nl(false, |p| p.skip_trivia());
            self.expr_bp(r);
            self.wrap_last(NodeKind::BinExpr, cp);
        }
    }

    fn atom_or_prefix(&mut self) {
        if self.at_perm_word() {
            self.start(NodeKind::PermExpr);
            self.bump();
            self.expr_bp(15);
            self.finish();
            return;
        }
        match self.current() {
            Some(T::Int | T::Float | T::Str | T::True | T::False) => {
                self.start(NodeKind::Literal);
                self.bump();
                self.finish();
            }
            Some(T::Ident) => {
                let cp = self.checkpoint();
                self.start(NodeKind::NameRef);
                let t = self.tokens[self.pos];
                let upper = self.src[t.start..t.end].starts_with(|c: char| c.is_ascii_uppercase());
                self.bump();
                while self.at(T::ColonColon) {
                    self.bump();
                    self.expect(T::Ident);
                }
                self.finish();
                if upper && !self.no_struct && self.at(T::LBrace) {
                    self.struct_lit_fields();
                    self.wrap_last(NodeKind::StructLit, cp);
                }
            }
            Some(T::Minus | T::Bang | T::Amp | T::Star) => {
                self.start(NodeKind::PrefixExpr);
                let is_amp = self.at(T::Amp);
                self.bump();
                if is_amp {
                    self.eat(T::Var);
                }
                self.expr_bp(15);
                self.finish();
            }
            Some(T::LParen) => {
                self.with_nl(false, |p| {
                    p.start(NodeKind::ParenExpr);
                    p.bump();
                    p.expr();
                    p.expect(T::RParen);
                    p.finish();
                });
            }
            Some(T::LBrace) => self.block(),
            Some(T::If) => {
                self.start(NodeKind::IfExpr);
                self.bump();
                self.expr_no_newline_cond();
                self.block();
                if self.at(T::Else) {
                    self.bump();
                    if self.at(T::If) {
                        self.atom_or_prefix();
                    } else {
                        self.block();
                    }
                }
                self.finish();
            }
            Some(T::While) => {
                self.start(NodeKind::WhileExpr);
                self.bump();
                self.expr_no_newline_cond();
                self.block();
                self.finish();
            }
            _ => self.error_bump("expected an expression"),
        }
    }

    /// Conditions of `if`/`while`. A block literal is not allowed directly as
    /// a condition, so the `{` always starts the body.
    fn expr_no_newline_cond(&mut self) {
        if self.at(T::LBrace) {
            self.error_here("expected a condition");
            return;
        }
        let old = std::mem::replace(&mut self.no_struct, true);
        self.expr();
        self.no_struct = old;
    }

    fn struct_lit_fields(&mut self) {
        self.with_nl(false, |p| {
            let old = std::mem::replace(&mut p.no_struct, false);
            p.bump(); // {
            while !p.at(T::RBrace) && !p.at_eof() {
                p.start(NodeKind::StructLitField);
                p.expect(T::Ident);
                if p.eat(T::Colon) {
                    p.expr();
                }
                p.finish();
                if !p.eat(T::Comma) {
                    break;
                }
            }
            p.expect(T::RBrace);
            p.no_struct = old;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"// contoh Rust-X
pub struct Point { x: i32, y: i32 }

fn add(a: i32, b: i32) -> i32 {
    return a + b * 2
}

fn main() {
    let p: Vec[i32] = make()
    var total = 0
    while total < 10 {
        total += add(total,
                     1)
    }
    if total == 10 { println("halo {total}") } else { fail()? }
    p.len() |> print
}
"#;

    #[test]
    fn roundtrip_is_lossless() {
        let p = parse(SAMPLE);
        assert_eq!(p.text(), SAMPLE);
    }

    #[test]
    fn sample_has_no_errors() {
        let p = parse(SAMPLE);
        assert!(p.errors.is_empty(), "{:?}\n{}", p.errors, p.debug_tree());
    }

    #[test]
    fn precedence() {
        let p = parse("fn f() { a + b * c }");
        let t = p.debug_tree();
        // `b * c` is nested inside the `+`
        let plus = t.find("Plus").unwrap();
        let star = t.find("Star").unwrap();
        assert!(plus < star, "{t}");
    }

    #[test]
    fn newline_ends_statement() {
        let p = parse("fn f() {\n  a\n  -b\n}");
        assert!(p.errors.is_empty());
        let t = p.debug_tree();
        assert_eq!(t.matches("ExprStmt").count(), 2, "{t}");
    }

    #[test]
    fn trailing_operator_continues() {
        let p = parse("fn f() {\n  a +\n    b\n}");
        assert!(p.errors.is_empty());
        assert_eq!(p.debug_tree().matches("ExprStmt").count(), 1);
    }

    #[test]
    fn permission_words() {
        let src = "fn f(read a: Vec[i32], b: write Buf) -> read i32 {\n  let r = read a.x\n  consume(own b)\n  read(1)\n}";
        let p = parse(src);
        assert!(p.errors.is_empty(), "{:?}", p.errors);
        let t = p.debug_tree();
        assert_eq!(t.matches("PermExpr").count(), 2, "{t}");
        assert_eq!(t.matches("RefType").count(), 2, "{t}");
        // `read(1)` is an ordinary call
        assert!(t.contains("CallExpr"), "{t}");
    }

    #[test]
    fn struct_literals() {
        let src = "fn f() {\n  let p = Point { x: 1, y }\n  if p == Point { x: 1, y: 2 } { g() }\n  while ok { h() }\n}";
        let p = parse(src);
        let t = p.debug_tree();
        // the literal in the `if` condition is not allowed (the `{` starts the body)
        assert_eq!(t.matches("StructLit\n").count(), 1, "{t}");
        assert_eq!(t.matches("StructLitField").count(), 2, "{t}");
        let p = parse("fn f() {\n  let p = Point { x: 1, y: 2 }\n  while ok { h() }\n}");
        assert!(p.errors.is_empty(), "{:?}", p.errors);
    }

    #[test]
    fn impl_blocks_and_self_params() {
        let src = "struct P { x: i64 }\nimpl P {\n    fn new(x: i64) -> P { return P { x } }\n    pub fn get(self) -> i64 { return self.x }\n    fn bump(write self, by: i64) { self.x += by }\n}\nfn main() { var p = P::new(1)\n p.bump(2) }";
        let p = parse(src);
        assert!(p.errors.is_empty(), "{:?}", p.errors);
        assert_eq!(p.text(), src);
        let names: Vec<String> = p.fn_decls().into_iter().map(|f| f.name).collect();
        assert_eq!(names, ["P::new", "P::get", "P::bump", "main"]);
    }

    #[test]
    fn recovers_from_errors() {
        let src = "fn f( { ) }\nfn g() { 1 }";
        let p = parse(src);
        assert!(!p.errors.is_empty());
        assert_eq!(p.text(), src);
        assert!(p.debug_tree().contains("Ident \"g\""));
    }
}
