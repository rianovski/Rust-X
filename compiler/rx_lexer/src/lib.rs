//! Lossless lexer for Rust-X.
//!
//! Every byte of the input belongs to exactly one token, including whitespace,
//! newlines and comments, so the original source can be reconstructed exactly.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TokenKind {
    // trivia
    Whitespace,
    Newline,
    LineComment,
    BlockComment,

    // literals and names
    Ident,
    Int,
    Float,
    Str,

    // keywords
    Fn,
    Let,
    Var,
    If,
    Else,
    While,
    For,
    In,
    Return,
    Struct,
    Enum,
    Match,
    Impl,
    Interface,
    Pub,
    Use,
    True,
    False,

    // delimiters
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBracket,
    RBracket,

    // punctuation
    Comma,
    Semi,
    Colon,
    ColonColon,
    Dot,
    Arrow,
    FatArrow,
    Pipe,
    PipeGt,
    Question,
    Bang,
    Amp,

    // operators
    Eq,
    EqEq,
    BangEq,
    Lt,
    LtEq,
    Gt,
    GtEq,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    PlusEq,
    MinusEq,
    StarEq,
    SlashEq,
    AmpAmp,
    PipePipe,

    /// A byte sequence the lexer does not understand, or an unterminated literal.
    Error,
}

impl TokenKind {
    pub fn is_trivia(self) -> bool {
        matches!(
            self,
            TokenKind::Whitespace | TokenKind::LineComment | TokenKind::BlockComment
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Token {
    pub kind: TokenKind,
    /// Byte range `start..end` in the source.
    pub start: usize,
    pub end: usize,
}

impl Token {
    pub fn text<'a>(&self, src: &'a str) -> &'a str {
        &src[self.start..self.end]
    }
}

fn keyword(s: &str) -> Option<TokenKind> {
    use TokenKind::*;
    Some(match s {
        "fn" => Fn,
        "let" => Let,
        "var" => Var,
        "if" => If,
        "else" => Else,
        "while" => While,
        "for" => For,
        "in" => In,
        "return" => Return,
        "struct" => Struct,
        "enum" => Enum,
        "match" => Match,
        "impl" => Impl,
        "interface" => Interface,
        "pub" => Pub,
        "use" => Use,
        "true" => True,
        "false" => False,
        _ => return None,
    })
}

pub fn tokenize(src: &str) -> Vec<Token> {
    let mut lx = Lexer {
        src: src.as_bytes(),
        pos: 0,
    };
    let mut out = Vec::new();
    while lx.pos < lx.src.len() {
        let start = lx.pos;
        let kind = lx.next_kind();
        out.push(Token {
            kind,
            start,
            end: lx.pos,
        });
    }
    out
}

struct Lexer<'a> {
    src: &'a [u8],
    pos: usize,
}

impl Lexer<'_> {
    fn peek(&self, n: usize) -> u8 {
        *self.src.get(self.pos + n).unwrap_or(&0)
    }

    fn eat_while(&mut self, f: impl Fn(u8) -> bool) {
        while self.pos < self.src.len() && f(self.src[self.pos]) {
            self.pos += 1;
        }
    }

    fn next_kind(&mut self) -> TokenKind {
        use TokenKind::*;
        let c = self.peek(0);
        let c1 = self.peek(1);

        match c {
            b'\n' => {
                self.pos += 1;
                Newline
            }
            b'\r' if c1 == b'\n' => {
                self.pos += 2;
                Newline
            }
            b' ' | b'\t' | b'\r' => {
                self.eat_while(|b| b == b' ' || b == b'\t' || b == b'\r');
                Whitespace
            }
            b'/' if c1 == b'/' => {
                self.eat_while(|b| b != b'\n');
                LineComment
            }
            b'/' if c1 == b'*' => self.block_comment(),
            b'"' => self.string(),
            b'0'..=b'9' => self.number(),
            b'_' | b'a'..=b'z' | b'A'..=b'Z' => {
                let start = self.pos;
                self.eat_while(|b| b == b'_' || b.is_ascii_alphanumeric());
                let s = std::str::from_utf8(&self.src[start..self.pos]).unwrap();
                keyword(s).unwrap_or(Ident)
            }
            _ if c >= 0x80 => {
                // Non-ASCII: consume one full UTF-8 char as an identifier char
                // if alphabetic, else as an error.
                let rest = std::str::from_utf8(&self.src[self.pos..]).unwrap_or("");
                let ch = rest.chars().next().unwrap_or('\u{FFFD}');
                if ch.is_alphabetic() {
                    let start = self.pos;
                    let s = std::str::from_utf8(&self.src[start..]).unwrap_or("");
                    let len: usize = s
                        .chars()
                        .take_while(|c| c.is_alphanumeric() || *c == '_')
                        .map(char::len_utf8)
                        .sum();
                    self.pos += len.max(1);
                    Ident
                } else {
                    self.pos += ch.len_utf8().max(1);
                    Error
                }
            }
            _ => self.punct(c, c1),
        }
    }

    fn block_comment(&mut self) -> TokenKind {
        self.pos += 2;
        let mut depth = 1;
        while self.pos < self.src.len() {
            if self.peek(0) == b'/' && self.peek(1) == b'*' {
                depth += 1;
                self.pos += 2;
            } else if self.peek(0) == b'*' && self.peek(1) == b'/' {
                depth -= 1;
                self.pos += 2;
                if depth == 0 {
                    return TokenKind::BlockComment;
                }
            } else {
                self.pos += 1;
            }
        }
        TokenKind::Error
    }

    fn string(&mut self) -> TokenKind {
        self.pos += 1;
        while self.pos < self.src.len() {
            match self.peek(0) {
                b'\\' => self.pos += 2,
                b'"' => {
                    self.pos += 1;
                    return TokenKind::Str;
                }
                _ => self.pos += 1,
            }
        }
        self.pos = self.src.len();
        TokenKind::Error
    }

    fn number(&mut self) -> TokenKind {
        self.eat_while(|b| b.is_ascii_digit() || b == b'_');
        if self.peek(0) == b'.' && self.peek(1).is_ascii_digit() {
            self.pos += 1;
            self.eat_while(|b| b.is_ascii_digit() || b == b'_');
            return TokenKind::Float;
        }
        TokenKind::Int
    }

    fn punct(&mut self, c: u8, c1: u8) -> TokenKind {
        use TokenKind::*;
        let (kind, len) = match (c, c1) {
            (b':', b':') => (ColonColon, 2),
            (b'-', b'>') => (Arrow, 2),
            (b'=', b'>') => (FatArrow, 2),
            (b'|', b'>') => (PipeGt, 2),
            (b'|', b'|') => (PipePipe, 2),
            (b'&', b'&') => (AmpAmp, 2),
            (b'=', b'=') => (EqEq, 2),
            (b'!', b'=') => (BangEq, 2),
            (b'<', b'=') => (LtEq, 2),
            (b'>', b'=') => (GtEq, 2),
            (b'+', b'=') => (PlusEq, 2),
            (b'-', b'=') => (MinusEq, 2),
            (b'*', b'=') => (StarEq, 2),
            (b'/', b'=') => (SlashEq, 2),
            (b'(', _) => (LParen, 1),
            (b')', _) => (RParen, 1),
            (b'{', _) => (LBrace, 1),
            (b'}', _) => (RBrace, 1),
            (b'[', _) => (LBracket, 1),
            (b']', _) => (RBracket, 1),
            (b',', _) => (Comma, 1),
            (b';', _) => (Semi, 1),
            (b':', _) => (Colon, 1),
            (b'.', _) => (Dot, 1),
            (b'|', _) => (Pipe, 1),
            (b'?', _) => (Question, 1),
            (b'!', _) => (Bang, 1),
            (b'&', _) => (Amp, 1),
            (b'=', _) => (Eq, 1),
            (b'<', _) => (Lt, 1),
            (b'>', _) => (Gt, 1),
            (b'+', _) => (Plus, 1),
            (b'-', _) => (Minus, 1),
            (b'*', _) => (Star, 1),
            (b'/', _) => (Slash, 1),
            (b'%', _) => (Percent, 1),
            _ => (Error, 1),
        };
        self.pos += len;
        kind
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use TokenKind::*;

    fn kinds(src: &str) -> Vec<TokenKind> {
        tokenize(src)
            .into_iter()
            .map(|t| t.kind)
            .filter(|k| !k.is_trivia())
            .collect()
    }

    #[test]
    fn lossless_roundtrip() {
        let src = "fn main() {\n  // hi\n  var x = 1 /* a /* nested */ */ + 2.5\n  println(\"halo {x}\")\n}\n";
        let joined: String = tokenize(src).iter().map(|t| t.text(src)).collect();
        assert_eq!(joined, src);
    }

    #[test]
    fn keywords_and_punct() {
        assert_eq!(
            kinds("let v: Vec[i32] = x |> f()?"),
            vec![
                Let, Ident, Colon, Ident, LBracket, Ident, RBracket, Eq, Ident, PipeGt, Ident,
                LParen, RParen, Question
            ]
        );
    }

    #[test]
    fn newlines_are_tokens() {
        assert_eq!(kinds("a\nb"), vec![Ident, Newline, Ident]);
    }

    #[test]
    fn unterminated_string_is_error() {
        assert_eq!(kinds("\"abc"), vec![Error]);
    }

    #[test]
    fn numbers() {
        assert_eq!(kinds("1_000 3.14 1.foo"), vec![Int, Float, Int, Dot, Ident]);
    }
}
