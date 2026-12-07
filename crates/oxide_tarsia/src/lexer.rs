//! Lexer per Tarsia (`.ox`) con supporto a commenti `///`, unità (`s`, `ms`, `deg`, `rad`) e recovery.

use crate::diagnostic::Diagnostic;
use crate::span::{FileId, Span};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Keyword {
    Component,
    System,
    Interface,
    Struct,
    Enum,
    Event,
    Request,
    Pub,
    Private,
    Requires,
    Implements,
    Use,
    Initial,
    State,
    Become,
    When,
    Sustained,
    Task,
    Fn,
    On,
    Let,
    Mut,
    If,
    Else,
    Loop,
    While,
    For,
    In,
    Within,
    Of,
    With,
    Without,
    Over,
    Sync,
    Race,
    Wait,
    Defer,
    Send,
    Ask,
    From,
    To,
    Spawn,
    Despawn,
    Return,
    Break,
    Continue,
    True,
    False,
    None,
    Tick,
    Forever,
    Until,
    And,
    Or,
    Not,
    Patch,
    Signal,
    Bind,
}

impl Keyword {
    pub fn from_str(s: &str) -> Option<Self> {
        match s {
            "component" => Some(Self::Component),
            "system" => Some(Self::System),
            "interface" => Some(Self::Interface),
            "struct" => Some(Self::Struct),
            "enum" => Some(Self::Enum),
            "event" => Some(Self::Event),
            "request" => Some(Self::Request),
            "pub" => Some(Self::Pub),
            "private" => Some(Self::Private),
            "requires" => Some(Self::Requires),
            "implements" => Some(Self::Implements),
            "use" => Some(Self::Use),
            "initial" => Some(Self::Initial),
            "state" => Some(Self::State),
            "become" => Some(Self::Become),
            "when" => Some(Self::When),
            "sustained" => Some(Self::Sustained),
            "task" => Some(Self::Task),
            "fn" => Some(Self::Fn),
            "on" => Some(Self::On),
            "let" => Some(Self::Let),
            "mut" => Some(Self::Mut),
            "if" => Some(Self::If),
            "else" => Some(Self::Else),
            "loop" => Some(Self::Loop),
            "while" => Some(Self::While),
            "for" => Some(Self::For),
            "in" => Some(Self::In),
            "within" => Some(Self::Within),
            "of" => Some(Self::Of),
            "with" => Some(Self::With),
            "without" => Some(Self::Without),
            "over" => Some(Self::Over),
            "sync" => Some(Self::Sync),
            "race" => Some(Self::Race),
            "wait" => Some(Self::Wait),
            "defer" => Some(Self::Defer),
            "send" => Some(Self::Send),
            "ask" => Some(Self::Ask),
            "from" => Some(Self::From),
            "to" => Some(Self::To),
            "spawn" => Some(Self::Spawn),
            "despawn" => Some(Self::Despawn),
            "return" => Some(Self::Return),
            "break" => Some(Self::Break),
            "continue" => Some(Self::Continue),
            "true" => Some(Self::True),
            "false" => Some(Self::False),
            "none" => Some(Self::None),
            "tick" => Some(Self::Tick),
            "forever" => Some(Self::Forever),
            "until" => Some(Self::Until),
            "and" => Some(Self::And),
            "or" => Some(Self::Or),
            "not" => Some(Self::Not),
            "patch" => Some(Self::Patch),
            "signal" => Some(Self::Signal),
            "bind" => Some(Self::Bind),
            _ => None,
        }
    }

    pub fn is_temporal(self) -> bool {
        matches!(
            self,
            Self::State
                | Self::Initial
                | Self::Become
                | Self::When
                | Self::Sustained
                | Self::Task
                | Self::Sync
                | Self::Race
                | Self::Wait
                | Self::Defer
                | Self::Over
                | Self::Tick
                | Self::Forever
                | Self::Until
                | Self::Send
                | Self::Ask
                | Self::Spawn
                | Self::Despawn
                | Self::Patch
                | Self::Signal
                | Self::Bind
        )
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum TokenKind {
    Ident(String),
    Keyword(Keyword),
    Int(i64),
    Float(f32),
    /// Durata espressa in secondi (`1.5s`, `200ms`).
    Duration(f32),
    /// Angolo espresso in radianti (`90deg`, `0.5rad`).
    Angle(f32),
    String(String),

    At,         // @
    LBrace,     // {
    RBrace,     // }
    LParen,     // (
    RParen,     // )
    LBracket,   // [
    RBracket,   // ]
    Comma,      // ,
    Colon,      // :
    Semi,       // ;
    Dot,        // .
    DotDot,     // ..
    DotDotEq,   // ..=
    Arrow,      // ->
    LeftArrow,  // <-
    FatArrow,   // =>
    Question,   // ?
    QuestionQuestion, // ??

    Eq,         // =
    PlusEq,     // +=
    MinusEq,    // -=
    StarEq,     // *=
    SlashEq,    // /=

    EqEq,       // ==
    BangEq,     // !=
    Lt,         // <
    LtEq,       // <=
    Gt,         // >
    GtEq,       // >=

    Plus,       // +
    Minus,      // -
    Star,       // *
    Slash,      // /
    Percent,    // %
    Bang,       // !
    AmpAmp,     // &&
    PipePipe,   // ||

    Eof,
}

#[derive(Debug, Clone)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct Comment {
    pub text: String,
    pub is_doc: bool,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct LexResult {
    pub tokens: Vec<Token>,
    pub comments: Vec<Comment>,
    pub diagnostics: Vec<Diagnostic>,
}

pub fn lex(file: FileId, source: &str) -> LexResult {
    let mut lexer = Lexer {
        file,
        src: source,
        bytes: source.as_bytes(),
        pos: 0,
        tokens: Vec::new(),
        comments: Vec::new(),
        diagnostics: Vec::new(),
    };
    lexer.run();
    LexResult {
        tokens: lexer.tokens,
        comments: lexer.comments,
        diagnostics: lexer.diagnostics,
    }
}

struct Lexer<'a> {
    file: FileId,
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
    tokens: Vec<Token>,
    comments: Vec<Comment>,
    diagnostics: Vec<Diagnostic>,
}

impl<'a> Lexer<'a> {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn peek_at(&self, offset: usize) -> Option<u8> {
        self.bytes.get(self.pos + offset).copied()
    }

    fn span(&self, start: usize, end: usize) -> Span {
        Span::new(self.file, start as u32, end as u32)
    }

    fn run(&mut self) {
        while let Some(b) = self.peek() {
            if b.is_ascii_whitespace() {
                self.pos += 1;
                continue;
            }

            if b == b'/' && self.peek_at(1) == Some(b'/') {
                self.lex_line_comment();
                continue;
            }

            if b == b'/' && self.peek_at(1) == Some(b'*') {
                self.lex_block_comment();
                continue;
            }

            if b == b'"' {
                self.lex_string();
                continue;
            }

            if b.is_ascii_digit() {
                self.lex_number();
                continue;
            }

            if is_ident_start(b) {
                self.lex_ident_or_keyword();
                continue;
            }

            self.lex_punct();
        }

        let eof = self.pos as u32;
        self.tokens.push(Token {
            kind: TokenKind::Eof,
            span: Span::new(self.file, eof, eof),
        });
    }

    fn lex_line_comment(&mut self) {
        let start = self.pos;
        self.pos += 2;
        let is_doc = self.peek() == Some(b'/') && self.peek_at(1) != Some(b'/');
        if is_doc {
            self.pos += 1;
        }
        let text_start = self.pos;
        while let Some(b) = self.peek() {
            if b == b'\n' {
                break;
            }
            self.pos += 1;
        }
        let raw = self.src[text_start..self.pos].trim().to_string();
        self.comments.push(Comment {
            text: raw,
            is_doc,
            span: self.span(start, self.pos),
        });
    }

    fn lex_block_comment(&mut self) {
        let start = self.pos;
        self.pos += 2;
        let mut depth = 1usize;
        while self.pos < self.bytes.len() && depth > 0 {
            if self.peek() == Some(b'/') && self.peek_at(1) == Some(b'*') {
                depth += 1;
                self.pos += 2;
            } else if self.peek() == Some(b'*') && self.peek_at(1) == Some(b'/') {
                depth -= 1;
                self.pos += 2;
            } else {
                self.pos += 1;
            }
        }
        if depth > 0 {
            self.diagnostics.push(Diagnostic::error(
                "T0001",
                "Commento a blocco non chiuso",
                self.span(start, self.pos),
            ));
        }
        let text = self.src[start..self.pos].to_string();
        self.comments.push(Comment {
            text,
            is_doc: false,
            span: self.span(start, self.pos),
        });
    }

    fn lex_string(&mut self) {
        let start = self.pos;
        self.pos += 1;
        let mut out = String::new();
        let mut closed = false;
        while let Some(b) = self.peek() {
            if b == b'"' {
                self.pos += 1;
                closed = true;
                break;
            }
            if b == b'\n' {
                break;
            }
            if b == b'\\' {
                self.pos += 1;
                match self.peek() {
                    Some(b'n') => {
                        out.push('\n');
                        self.pos += 1;
                    }
                    Some(b't') => {
                        out.push('\t');
                        self.pos += 1;
                    }
                    Some(b'r') => {
                        out.push('\r');
                        self.pos += 1;
                    }
                    Some(b'"') => {
                        out.push('"');
                        self.pos += 1;
                    }
                    Some(b'\\') => {
                        out.push('\\');
                        self.pos += 1;
                    }
                    Some(other) => {
                        out.push(other as char);
                        self.pos += 1;
                    }
                    None => break,
                }
            } else {
                let ch = self.src[self.pos..].chars().next().unwrap();
                out.push(ch);
                self.pos += ch.len_utf8();
            }
        }

        if !closed {
            self.diagnostics.push(Diagnostic::error(
                "T0002",
                "Stringa non chiusa",
                self.span(start, self.pos),
            ));
        }
        self.tokens.push(Token {
            kind: TokenKind::String(out),
            span: self.span(start, self.pos),
        });
    }

    fn lex_number(&mut self) {
        let start = self.pos;
        let mut is_float = false;

        if self.peek() == Some(b'0') && matches!(self.peek_at(1), Some(b'x' | b'X')) {
            self.pos += 2;
            let hex_start = self.pos;
            while let Some(b) = self.peek() {
                if b.is_ascii_hexdigit() || b == b'_' {
                    self.pos += 1;
                } else {
                    break;
                }
            }
            let cleaned: String = self.src[hex_start..self.pos].chars().filter(|&c| c != '_').collect();
            let val = i64::from_str_radix(&cleaned, 16).unwrap_or_else(|_| {
                self.diagnostics.push(Diagnostic::error(
                    "T0003",
                    "Letterale esadecimale non valido",
                    self.span(start, self.pos),
                ));
                0
            });
            self.tokens.push(Token {
                kind: TokenKind::Int(val),
                span: self.span(start, self.pos),
            });
            return;
        }

        while let Some(b) = self.peek() {
            if b.is_ascii_digit() || b == b'_' {
                self.pos += 1;
            } else {
                break;
            }
        }

        if self.peek() == Some(b'.') && self.peek_at(1).is_some_and(|c| c.is_ascii_digit()) {
            is_float = true;
            self.pos += 1;
            while let Some(b) = self.peek() {
                if b.is_ascii_digit() || b == b'_' {
                    self.pos += 1;
                } else {
                    break;
                }
            }
        }

        let num_end = self.pos;
        let cleaned: String = self.src[start..num_end].chars().filter(|&c| c != '_').collect();

        // Controllo suffisso unità: ms, s, deg, rad
        if self.peek().is_some_and(is_ident_start) {
            let unit_start = self.pos;
            while let Some(b) = self.peek() {
                if is_ident_continue(b) {
                    self.pos += 1;
                } else {
                    break;
                }
            }
            let unit = &self.src[unit_start..self.pos];
            let val: f64 = cleaned.parse().unwrap_or(0.0);
            let kind = match unit {
                "s" => TokenKind::Duration(val as f32),
                "ms" => TokenKind::Duration((val / 1000.0) as f32),
                "deg" => TokenKind::Angle((val as f32).to_radians()),
                "rad" => TokenKind::Angle(val as f32),
                _ => {
                    self.diagnostics.push(
                        Diagnostic::error(
                            "T0004",
                            format!("Unità sconosciuta `{unit}`"),
                            self.span(unit_start, self.pos),
                        )
                        .with_help("Unità supportate: `s`, `ms`, `deg`, `rad`"),
                    );
                    if is_float {
                        TokenKind::Float(val as f32)
                    } else {
                        TokenKind::Int(val as i64)
                    }
                }
            };
            self.tokens.push(Token {
                kind,
                span: self.span(start, self.pos),
            });
            return;
        }

        let kind = if is_float {
            let v = cleaned.parse::<f32>().unwrap_or(0.0);
            TokenKind::Float(v)
        } else {
            let v = cleaned.parse::<i64>().unwrap_or_else(|_| {
                self.diagnostics.push(Diagnostic::error(
                    "T0003",
                    "Intero fuori dall'intervallo a 64 bit",
                    self.span(start, self.pos),
                ));
                0
            });
            TokenKind::Int(v)
        };
        self.tokens.push(Token {
            kind,
            span: self.span(start, self.pos),
        });
    }

    fn lex_ident_or_keyword(&mut self) {
        let start = self.pos;
        while let Some(b) = self.peek() {
            if is_ident_continue(b) {
                self.pos += 1;
            } else {
                break;
            }
        }
        let text = &self.src[start..self.pos];
        let kind = match Keyword::from_str(text) {
            Some(kw) => TokenKind::Keyword(kw),
            None => TokenKind::Ident(text.to_string()),
        };
        self.tokens.push(Token {
            kind,
            span: self.span(start, self.pos),
        });
    }

    fn lex_punct(&mut self) {
        let start = self.pos;
        let b = self.bytes[self.pos];
        let next = self.peek_at(1);
        let next2 = self.peek_at(2);

        let (kind, len) = match (b, next, next2) {
            (b'.', Some(b'.'), Some(b'=')) => (TokenKind::DotDotEq, 3),
            (b'.', Some(b'.'), _) => (TokenKind::DotDot, 2),
            (b'-', Some(b'>'), _) => (TokenKind::Arrow, 2),
            (b'<', Some(b'-'), _) => (TokenKind::LeftArrow, 2),
            (b'=', Some(b'>'), _) => (TokenKind::FatArrow, 2),
            (b'?', Some(b'?'), _) => (TokenKind::QuestionQuestion, 2),
            (b'+', Some(b'='), _) => (TokenKind::PlusEq, 2),
            (b'-', Some(b'='), _) => (TokenKind::MinusEq, 2),
            (b'*', Some(b'='), _) => (TokenKind::StarEq, 2),
            (b'/', Some(b'='), _) => (TokenKind::SlashEq, 2),
            (b'=', Some(b'='), _) => (TokenKind::EqEq, 2),
            (b'!', Some(b'='), _) => (TokenKind::BangEq, 2),
            (b'<', Some(b'='), _) => (TokenKind::LtEq, 2),
            (b'>', Some(b'='), _) => (TokenKind::GtEq, 2),
            (b'&', Some(b'&'), _) => (TokenKind::AmpAmp, 2),
            (b'|', Some(b'|'), _) => (TokenKind::PipePipe, 2),
            (b'@', _, _) => (TokenKind::At, 1),
            (b'{', _, _) => (TokenKind::LBrace, 1),
            (b'}', _, _) => (TokenKind::RBrace, 1),
            (b'(', _, _) => (TokenKind::LParen, 1),
            (b')', _, _) => (TokenKind::RParen, 1),
            (b'[', _, _) => (TokenKind::LBracket, 1),
            (b']', _, _) => (TokenKind::RBracket, 1),
            (b',', _, _) => (TokenKind::Comma, 1),
            (b':', _, _) => (TokenKind::Colon, 1),
            (b';', _, _) => (TokenKind::Semi, 1),
            (b'.', _, _) => (TokenKind::Dot, 1),
            (b'?', _, _) => (TokenKind::Question, 1),
            (b'=', _, _) => (TokenKind::Eq, 1),
            (b'<', _, _) => (TokenKind::Lt, 1),
            (b'>', _, _) => (TokenKind::Gt, 1),
            (b'+', _, _) => (TokenKind::Plus, 1),
            (b'-', _, _) => (TokenKind::Minus, 1),
            (b'*', _, _) => (TokenKind::Star, 1),
            (b'/', _, _) => (TokenKind::Slash, 1),
            (b'%', _, _) => (TokenKind::Percent, 1),
            (b'!', _, _) => (TokenKind::Bang, 1),
            _ => {
                let ch = self.src[start..].chars().next().unwrap();
                self.pos += ch.len_utf8();
                self.diagnostics.push(Diagnostic::error(
                    "T0005",
                    format!("Carattere inatteso `{ch}`"),
                    self.span(start, self.pos),
                ));
                return;
            }
        };

        self.pos += len;
        self.tokens.push(Token {
            kind,
            span: self.span(start, self.pos),
        });
    }
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn is_ident_continue(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}
