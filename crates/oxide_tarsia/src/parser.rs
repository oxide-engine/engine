//! Recursive-descent + Pratt parser with error recovery for Tarsia (`.ox`).

use crate::ast::*;
use crate::diagnostic::Diagnostic;
use crate::lexer::{Comment, Keyword, LexResult, Token, TokenKind};
use crate::span::{FileId, Span};

pub struct ParseResult {
    pub module: Module,
    pub diagnostics: Vec<Diagnostic>,
}

pub fn parse(file: FileId, lex: &LexResult) -> ParseResult {
    let mut parser = Parser {
        file,
        tokens: &lex.tokens,
        comments: &lex.comments,
        pos: 0,
        diagnostics: lex.diagnostics.clone(),
    };
    let module = parser.parse_module();
    ParseResult {
        module,
        diagnostics: parser.diagnostics,
    }
}

struct Parser<'a> {
    file: FileId,
    tokens: &'a [Token],
    comments: &'a [Comment],
    pos: usize,
    diagnostics: Vec<Diagnostic>,
}

impl<'a> Parser<'a> {
    fn cur(&self) -> &'a Token {
        self.tokens
            .get(self.pos)
            .unwrap_or_else(|| self.tokens.last().expect("EOF token"))
    }

    fn peek(&self, offset: usize) -> &'a Token {
        self.tokens
            .get(self.pos + offset)
            .unwrap_or_else(|| self.tokens.last().expect("EOF token"))
    }

    fn at_eof(&self) -> bool {
        matches!(self.cur().kind, TokenKind::Eof)
    }

    fn at(&self, kind: &TokenKind) -> bool {
        &self.cur().kind == kind
    }

    fn at_kw(&self, kw: Keyword) -> bool {
        matches!(self.cur().kind, TokenKind::Keyword(k) if k == kw)
    }

    fn advance(&mut self) -> &'a Token {
        let tok = self.cur();
        if !self.at_eof() {
            self.pos += 1;
        }
        tok
    }

    fn eat(&mut self, kind: &TokenKind) -> bool {
        if self.at(kind) {
            self.advance();
            true
        } else {
            false
        }
    }

    fn eat_kw(&mut self, kw: Keyword) -> bool {
        if self.at_kw(kw) {
            self.advance();
            true
        } else {
            false
        }
    }

    fn expect(&mut self, kind: &TokenKind, msg: &str) -> bool {
        if self.at(kind) {
            self.advance();
            true
        } else {
            let span = self.cur().span;
            self.diagnostics.push(Diagnostic::error("T0100", msg, span));
            false
        }
    }

    fn expect_ident(&mut self, what: &str) -> Ident {
        match &self.cur().kind {
            TokenKind::Ident(name) => {
                let span = self.cur().span;
                let name = name.clone();
                self.advance();
                Ident { name, span }
            }
            _ => {
                let span = self.cur().span;
                self.diagnostics
                    .push(Diagnostic::error("T0101", format!("Expected {what}"), span));
                Ident {
                    name: "<error>".to_string(),
                    span,
                }
            }
        }
    }

    /// Extracts any `///` doc comments immediately preceding the byte `target_start`.
    fn doc_before(&self, target_start: u32) -> Option<String> {
        let mut docs: Vec<&str> = Vec::new();
        let mut cursor = target_start;
        for c in self.comments.iter().rev() {
            if c.span.end > cursor {
                continue;
            }
            if c.is_doc && cursor.saturating_sub(c.span.end) <= 6 {
                docs.push(c.text.as_str());
                cursor = c.span.start;
            } else if c.span.end < cursor.saturating_sub(6) {
                break;
            }
        }
        if docs.is_empty() {
            None
        } else {
            docs.reverse();
            Some(docs.join("\n"))
        }
    }

    fn synchronize_to_item(&mut self) {
        while !self.at_eof() {
            if matches!(
                self.cur().kind,
                TokenKind::Keyword(
                    Keyword::Component
                        | Keyword::System
                        | Keyword::Patch
                        | Keyword::Interface
                        | Keyword::Struct
                        | Keyword::Enum
                        | Keyword::Event
                        | Keyword::Request
                        | Keyword::Pub
                        | Keyword::Fn
                        | Keyword::Task
                        | Keyword::Use
                )
            ) {
                return;
            }
            if self.eat(&TokenKind::RBrace) {
                return;
            }
            self.advance();
        }
    }

    fn synchronize_to_stmt(&mut self) {
        while !self.at_eof() {
            if self.at(&TokenKind::RBrace) {
                return;
            }
            if self.eat(&TokenKind::Semi) {
                return;
            }
            if matches!(
                self.cur().kind,
                TokenKind::Keyword(
                    Keyword::Let
                        | Keyword::If
                        | Keyword::Loop
                        | Keyword::While
                        | Keyword::For
                        | Keyword::When
                        | Keyword::Sustained
                        | Keyword::Wait
                        | Keyword::Become
                        | Keyword::Race
                        | Keyword::Sync
                        | Keyword::Defer
                        | Keyword::Send
                        | Keyword::Return
                        | Keyword::Break
                        | Keyword::Continue
                        | Keyword::Despawn
                )
            ) {
                return;
            }
            self.advance();
        }
    }

    fn parse_module(&mut self) -> Module {
        let mut uses = Vec::new();
        let mut items = Vec::new();

        while !self.at_eof() {
            while self.eat(&TokenKind::Semi) {}
            if self.at_eof() {
                break;
            }
            if self.at_kw(Keyword::Use) {
                uses.push(self.parse_use());
            } else {
                items.push(self.parse_item());
            }
        }

        Module {
            file: self.file,
            uses,
            items,
        }
    }

    fn parse_use(&mut self) -> UseDecl {
        let start = self.cur().span;
        self.advance(); // use
        let mut path = Vec::new();
        let mut names = Vec::new();

        path.push(self.expect_ident("module name"));
        while self.eat(&TokenKind::Dot) {
            if self.eat(&TokenKind::LBrace) {
                while !self.at(&TokenKind::RBrace) && !self.at_eof() {
                    names.push(self.expect_ident("imported symbol"));
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
                self.expect(&TokenKind::RBrace, "Expected `}` at the end of the `use` list");
                break;
            } else {
                path.push(self.expect_ident("module segment or symbol"));
            }
        }

        let end = self.tokens[self.pos.saturating_sub(1)].span;
        UseDecl {
            path,
            names,
            span: start.merge(end),
        }
    }

    fn parse_item(&mut self) -> Item {
        let start_span = self.cur().span;
        let doc = self.doc_before(start_span.start);
        // Item attributes: today only `@persistent` on a `patch`.
        let attrs = self.parse_attributes();
        let is_pub = self.eat_kw(Keyword::Pub);
        if !attrs.is_empty() && !self.at_kw(Keyword::Patch) {
            let span = attrs[0].span;
            self.diagnostics.push(Diagnostic::error(
                "T0106",
                "Attributes before a declaration are only allowed on `patch` (for example `@persistent patch Club { … }`)",
                span,
            ));
        }

        if self.at_kw(Keyword::Component) {
            Item::Component(self.parse_component(is_pub, doc, start_span))
        } else if self.at_kw(Keyword::System) {
            Item::System(self.parse_system(is_pub, doc, start_span))
        } else if self.at_kw(Keyword::Patch) {
            Item::Patch(self.parse_patch(is_pub, doc, attrs, start_span))
        } else if self.at_kw(Keyword::Interface) {
            Item::Interface(self.parse_interface(is_pub, doc, start_span))
        } else if self.at_kw(Keyword::Struct) {
            Item::Struct(self.parse_struct(is_pub, doc, start_span))
        } else if self.at_kw(Keyword::Enum) {
            Item::Enum(self.parse_enum(is_pub, doc, start_span))
        } else if self.at_kw(Keyword::Event) {
            Item::Event(self.parse_event(is_pub, doc, start_span))
        } else if self.at_kw(Keyword::Request) {
            Item::Request(self.parse_request(is_pub, doc, start_span))
        } else if self.at_kw(Keyword::Fn) {
            Item::Fn(self.parse_fn(is_pub, doc, start_span))
        } else if self.at_kw(Keyword::Task) {
            Item::Task(self.parse_task(is_pub, doc, start_span))
        } else {
            let err_span = self.cur().span;
            self.diagnostics.push(Diagnostic::error(
                "T0102",
                "Expected a declaration (`component`, `system`, `interface`, `struct`, `enum`, `event`, `request`, `fn` or `task`)",
                err_span,
            ));
            self.advance();
            self.synchronize_to_item();
            Item::Error(err_span)
        }
    }

    fn parse_ident_list(&mut self, what: &str) -> Vec<Ident> {
        let mut list = Vec::new();
        list.push(self.expect_ident(what));
        while self.eat(&TokenKind::Comma) {
            list.push(self.expect_ident(what));
        }
        list
    }

    fn parse_component(&mut self, is_pub: bool, doc: Option<String>, start: Span) -> ComponentDecl {
        self.advance(); // component
        let name = self.expect_ident("component name");
        let requires = if self.eat_kw(Keyword::Requires) {
            self.parse_ident_list("required component")
        } else {
            Vec::new()
        };
        let implements = if self.eat_kw(Keyword::Implements) {
            self.parse_ident_list("implemented interface")
        } else {
            Vec::new()
        };
        let members = self.parse_member_block();
        let end = self.tokens[self.pos.saturating_sub(1)].span;
        ComponentDecl {
            is_pub,
            doc,
            name,
            requires,
            implements,
            members,
            span: start.merge(end),
        }
    }

    fn parse_system(&mut self, is_pub: bool, doc: Option<String>, start: Span) -> SystemDecl {
        self.advance(); // system
        let name = self.expect_ident("system name");
        let members = self.parse_member_block();
        let end = self.tokens[self.pos.saturating_sub(1)].span;
        SystemDecl {
            is_pub,
            doc,
            name,
            members,
            span: start.merge(end),
        }
    }

    fn parse_patch(&mut self, is_pub: bool, doc: Option<String>, attrs: Vec<Attribute>, start: Span) -> PatchDecl {
        self.advance(); // patch
        let name = self.expect_ident("patch name");
        let members = self.parse_member_block();
        let end = self.tokens[self.pos.saturating_sub(1)].span;
        PatchDecl {
            is_pub,
            doc,
            attrs,
            name,
            members,
            span: start.merge(end),
        }
    }

    fn parse_interface(&mut self, is_pub: bool, doc: Option<String>, start: Span) -> InterfaceDecl {
        self.advance(); // interface
        let name = self.expect_ident("interface name");
        self.expect(&TokenKind::LBrace, "Expected `{` after the interface name");
        let mut items = Vec::new();
        while !self.at(&TokenKind::RBrace) && !self.at_eof() {
            let item_start = self.cur().span;
            let item_doc = self.doc_before(item_start.start);
            if self.at_kw(Keyword::Event) {
                items.push(InterfaceItem::Event(self.parse_event(true, item_doc, item_start)));
            } else if self.at_kw(Keyword::Request) {
                items.push(InterfaceItem::Request(
                    self.parse_request(true, item_doc, item_start),
                ));
            } else {
                self.diagnostics.push(Diagnostic::error(
                    "T0103",
                    "Only `event` and `request` are allowed in an interface",
                    self.cur().span,
                ));
                self.advance();
            }
        }
        self.expect(&TokenKind::RBrace, "Expected `}` at the end of the interface");
        let end = self.tokens[self.pos.saturating_sub(1)].span;
        InterfaceDecl {
            is_pub,
            doc,
            name,
            items,
            span: start.merge(end),
        }
    }

    fn parse_struct(&mut self, is_pub: bool, doc: Option<String>, start: Span) -> StructDecl {
        self.advance(); // struct
        let name = self.expect_ident("struct name");
        self.expect(&TokenKind::LBrace, "Expected `{` in the struct");
        let mut fields = Vec::new();
        while !self.at(&TokenKind::RBrace) && !self.at_eof() {
            let f_start = self.cur().span;
            let f_doc = self.doc_before(f_start.start);
            let attrs = self.parse_attributes();
            let is_private = self.eat_kw(Keyword::Private);
            fields.push(self.parse_field(is_private, f_doc, attrs, f_start));
            self.eat(&TokenKind::Comma);
        }
        self.expect(&TokenKind::RBrace, "Expected `}` at the end of the struct");
        let end = self.tokens[self.pos.saturating_sub(1)].span;
        StructDecl {
            is_pub,
            doc,
            name,
            fields,
            span: start.merge(end),
        }
    }

    fn parse_enum(&mut self, is_pub: bool, doc: Option<String>, start: Span) -> EnumDecl {
        self.advance(); // enum
        let name = self.expect_ident("enum name");
        self.expect(&TokenKind::LBrace, "Expected `{` in the enum");
        let mut variants = Vec::new();
        while !self.at(&TokenKind::RBrace) && !self.at_eof() {
            let v_start = self.cur().span;
            let v_name = self.expect_ident("enum variant name");
            let fields = if self.at(&TokenKind::LParen) {
                self.parse_param_list()
            } else {
                Vec::new()
            };
            let v_end = self.tokens[self.pos.saturating_sub(1)].span;
            variants.push(EnumVariant {
                name: v_name,
                fields,
                span: v_start.merge(v_end),
            });
            self.eat(&TokenKind::Comma);
        }
        self.expect(&TokenKind::RBrace, "Expected `}` at the end of the enum");
        let end = self.tokens[self.pos.saturating_sub(1)].span;
        EnumDecl {
            is_pub,
            doc,
            name,
            variants,
            span: start.merge(end),
        }
    }

    fn parse_event(&mut self, is_pub: bool, doc: Option<String>, start: Span) -> EventDecl {
        self.advance(); // event
        let name = self.expect_ident("event name");
        let params = if self.at(&TokenKind::LParen) {
            self.parse_param_list()
        } else {
            Vec::new()
        };
        let end = self.tokens[self.pos.saturating_sub(1)].span;
        EventDecl {
            is_pub,
            doc,
            name,
            params,
            span: start.merge(end),
        }
    }

    fn parse_request(&mut self, is_pub: bool, doc: Option<String>, start: Span) -> RequestDecl {
        self.advance(); // request
        let name = self.expect_ident("request name");
        let params = if self.at(&TokenKind::LParen) {
            self.parse_param_list()
        } else {
            Vec::new()
        };
        let ret_ty = if self.eat(&TokenKind::Arrow) {
            self.parse_type()
        } else {
            let s = self.cur().span;
            self.diagnostics.push(Diagnostic::error(
                "T0104",
                "A `request` must declare its return type with `-> Type`",
                s,
            ));
            TypeExpr::Error(s)
        };
        let end = self.tokens[self.pos.saturating_sub(1)].span;
        RequestDecl {
            is_pub,
            doc,
            name,
            params,
            ret_ty,
            span: start.merge(end),
        }
    }

    fn parse_member_block(&mut self) -> Vec<Member> {
        self.expect(&TokenKind::LBrace, "Expected `{`");
        let mut members = Vec::new();
        while !self.at(&TokenKind::RBrace) && !self.at_eof() {
            while self.eat(&TokenKind::Semi) {}
            if self.at(&TokenKind::RBrace) || self.at_eof() {
                break;
            }
            members.push(self.parse_member());
        }
        self.expect(&TokenKind::RBrace, "Expected `}`");
        members
    }

    fn parse_attributes(&mut self) -> Vec<Attribute> {
        let mut attrs = Vec::new();
        while self.at(&TokenKind::At) {
            let start = self.cur().span;
            self.advance();
            let name = self.expect_ident("attribute name");
            let mut args = Vec::new();
            if self.eat(&TokenKind::LParen) {
                while !self.at(&TokenKind::RParen) && !self.at_eof() {
                    args.push(self.parse_expr());
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
                self.expect(&TokenKind::RParen, "Expected `)` after the attribute arguments");
            }
            let end = self.tokens[self.pos.saturating_sub(1)].span;
            attrs.push(Attribute {
                name,
                args,
                span: start.merge(end),
            });
        }
        attrs
    }

    fn parse_member(&mut self) -> Member {
        let start = self.cur().span;
        let doc = self.doc_before(start.start);
        let attrs = self.parse_attributes();

        if self.at_kw(Keyword::Signal) {
            return Member::Signal(self.parse_signal(doc, attrs, start));
        }
        if self.at_kw(Keyword::Bind) {
            return Member::Bind(self.parse_bind(doc, attrs, start));
        }

        if attrs.is_empty() {
            if self.at_kw(Keyword::Initial) || self.at_kw(Keyword::State) {
                return Member::State(self.parse_state(doc, start));
            }
            if self.at_kw(Keyword::On) {
                return Member::Handler(self.parse_handler(doc, start));
            }
            if self.at_kw(Keyword::Fn) {
                return Member::Fn(self.parse_fn(false, doc, start));
            }
            if self.at_kw(Keyword::Task) {
                return Member::Task(self.parse_task(false, doc, start));
            }
            if self.at_kw(Keyword::Pub) {
                self.advance();
                if self.at_kw(Keyword::Fn) {
                    return Member::Fn(self.parse_fn(true, doc, start));
                }
                if self.at_kw(Keyword::Task) {
                    return Member::Task(self.parse_task(true, doc, start));
                }
            }
        }

        let is_private = self.eat_kw(Keyword::Private);
        if matches!(self.cur().kind, TokenKind::Ident(_)) {
            return Member::Field(self.parse_field(is_private, doc, attrs, start));
        }

        let err = self.cur().span;
        self.diagnostics.push(Diagnostic::error(
            "T0105",
            "Unrecognized member (expected a field, `state`, `on`, `fn` or `task`)",
            err,
        ));
        self.advance();
        Member::Error(err)
    }

    fn parse_field(
        &mut self,
        is_private: bool,
        doc: Option<String>,
        attrs: Vec<Attribute>,
        start: Span,
    ) -> FieldDecl {
        let name = self.expect_ident("field name");
        self.expect(&TokenKind::Colon, "Expected `:` after the field name");
        let ty = self.parse_type();
        let default = if self.eat(&TokenKind::Eq) {
            Some(self.parse_expr())
        } else {
            None
        };
        let end = self.tokens[self.pos.saturating_sub(1)].span;
        FieldDecl {
            is_private,
            doc,
            attrs,
            name,
            ty,
            default,
            span: start.merge(end),
        }
    }

    fn parse_signal(&mut self, doc: Option<String>, attrs: Vec<Attribute>, start: Span) -> SignalDecl {
        self.advance(); // signal
        let name = self.expect_ident("signal name");
        let ty = if self.eat(&TokenKind::Colon) {
            Some(self.parse_type())
        } else {
            None
        };
        self.expect(&TokenKind::Eq, "Expected `=` in the `signal` declaration");
        let expr = self.parse_expr();
        let end = expr.span();
        SignalDecl {
            doc,
            attrs,
            name,
            ty,
            expr,
            span: start.merge(end),
        }
    }

    fn parse_bind(&mut self, doc: Option<String>, attrs: Vec<Attribute>, start: Span) -> BindDecl {
        self.advance(); // bind
        let target = self.parse_expr();
        self.expect(&TokenKind::LeftArrow, "Expected `<-` after the target of `bind`");
        let expr = self.parse_expr();
        let end = expr.span();
        BindDecl {
            doc,
            attrs,
            target,
            expr,
            span: start.merge(end),
        }
    }

    fn parse_state(&mut self, doc: Option<String>, start: Span) -> StateDecl {
        let is_initial = self.eat_kw(Keyword::Initial);
        self.eat_kw(Keyword::State);
        let name = self.expect_ident("state name");
        let params = if self.at(&TokenKind::LParen) {
            self.parse_param_list()
        } else {
            Vec::new()
        };
        let body = self.parse_block();
        let end = body.span;
        StateDecl {
            is_initial,
            doc,
            name,
            params,
            body,
            span: start.merge(end),
        }
    }

    fn parse_handler(&mut self, doc: Option<String>, start: Span) -> HandlerDecl {
        self.advance(); // on
        // Accepts both Ident and the `tick` keyword after `on`
        let event = match &self.cur().kind {
            TokenKind::Keyword(Keyword::Tick) => {
                let span = self.cur().span;
                self.advance();
                Ident {
                    name: "tick".to_string(),
                    span,
                }
            }
            _ => self.expect_ident("event name"),
        };
        let mut params = Vec::new();
        if self.eat(&TokenKind::LParen) {
            while !self.at(&TokenKind::RParen) && !self.at_eof() {
                params.push(self.expect_ident("parameter name"));
                if self.eat(&TokenKind::Colon) {
                    // Consuma tipo opzionale (es. `on tick(dt: Duration)`)
                    let _ = self.parse_type();
                }
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
            }
            self.expect(&TokenKind::RParen, "Expected `)` in the handler parameters");
        }
        let ret_ty = if self.eat(&TokenKind::Arrow) {
            Some(self.parse_type())
        } else {
            None
        };
        let body = self.parse_block();
        let end = body.span;
        HandlerDecl {
            doc,
            event,
            params,
            ret_ty,
            body,
            span: start.merge(end),
        }
    }

    fn parse_fn(&mut self, is_pub: bool, doc: Option<String>, start: Span) -> FnDecl {
        self.advance(); // fn
        let name = self.expect_ident("function name");
        let params = self.parse_param_list();
        let ret_ty = if self.eat(&TokenKind::Arrow) {
            Some(self.parse_type())
        } else {
            None
        };
        let requires = if self.eat_kw(Keyword::Requires) {
            self.parse_ident_list("required component")
        } else {
            Vec::new()
        };
        let body = self.parse_block();
        let end = body.span;
        FnDecl {
            is_pub,
            doc,
            name,
            params,
            ret_ty,
            requires,
            body,
            span: start.merge(end),
        }
    }

    fn parse_task(&mut self, is_pub: bool, doc: Option<String>, start: Span) -> TaskDecl {
        self.advance(); // task
        let name = self.expect_ident("task name");
        let params = self.parse_param_list();
        let ret_ty = if self.eat(&TokenKind::Arrow) {
            Some(self.parse_type())
        } else {
            None
        };
        let requires = if self.eat_kw(Keyword::Requires) {
            self.parse_ident_list("required component")
        } else {
            Vec::new()
        };
        let body = self.parse_block();
        let end = body.span;
        TaskDecl {
            is_pub,
            doc,
            name,
            params,
            ret_ty,
            requires,
            body,
            span: start.merge(end),
        }
    }

    fn parse_param_list(&mut self) -> Vec<Param> {
        self.expect(&TokenKind::LParen, "Expected `(`");
        let mut params = Vec::new();
        while !self.at(&TokenKind::RParen) && !self.at_eof() {
            let p_start = self.cur().span;
            let name = self.expect_ident("parameter name");
            self.expect(&TokenKind::Colon, "Expected `:` after the parameter name");
            let ty = self.parse_type();
            let p_end = ty.span();
            params.push(Param {
                name,
                ty,
                span: p_start.merge(p_end),
            });
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        self.expect(&TokenKind::RParen, "Expected `)`");
        params
    }

    fn parse_type(&mut self) -> TypeExpr {
        let start = self.cur().span;
        let mut base = if self.eat(&TokenKind::LBracket) {
            let inner = self.parse_type();
            self.expect(&TokenKind::RBracket, "Expected `]` in the list type");
            let end = self.tokens[self.pos.saturating_sub(1)].span;
            TypeExpr::List {
                inner: Box::new(inner),
                span: start.merge(end),
            }
        } else if self.eat(&TokenKind::LBrace) {
            let key = self.parse_type();
            self.expect(&TokenKind::Colon, "Expected `:` in the map type `{K: V}`");
            let value = self.parse_type();
            self.expect(&TokenKind::RBrace, "Expected `}` in the map type");
            let end = self.tokens[self.pos.saturating_sub(1)].span;
            TypeExpr::Map {
                key: Box::new(key),
                value: Box::new(value),
                span: start.merge(end),
            }
        } else if matches!(self.cur().kind, TokenKind::Ident(_)) {
            let name = self.expect_ident("type");
            let mut generics = Vec::new();
            if self.eat(&TokenKind::Lt) {
                while !self.at(&TokenKind::Gt) && !self.at_eof() {
                    generics.push(self.parse_type());
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
                self.expect(&TokenKind::Gt, "Expected `>` at the end of the generics");
            }
            let end = self.tokens[self.pos.saturating_sub(1)].span;
            TypeExpr::Named {
                name,
                generics,
                span: start.merge(end),
            }
        } else {
            let err = self.cur().span;
            self.diagnostics
                .push(Diagnostic::error("T0106", "Expected a type", err));
            return TypeExpr::Error(err);
        };

        while self.eat(&TokenKind::Question) {
            let end = self.tokens[self.pos.saturating_sub(1)].span;
            base = TypeExpr::Optional {
                inner: Box::new(base),
                span: start.merge(end),
            };
        }

        base
    }

    fn parse_block(&mut self) -> Block {
        let start = self.cur().span;
        if !self.expect(&TokenKind::LBrace, "Expected `{`") {
            return Block {
                stmts: Vec::new(),
                tail_expr: None,
                span: start,
            };
        }

        let mut stmts = Vec::new();
        let mut tail_expr = None;

        while !self.at(&TokenKind::RBrace) && !self.at_eof() {
            while self.eat(&TokenKind::Semi) {}
            if self.at(&TokenKind::RBrace) || self.at_eof() {
                break;
            }
            let stmt = self.parse_stmt();
            // The last expression before `}` can act as the return value of the block
            if self.at(&TokenKind::RBrace) {
                if let Stmt::Expr { expr, .. } = stmt {
                    tail_expr = Some(Box::new(expr));
                    break;
                }
            }
            stmts.push(stmt);
        }

        self.expect(&TokenKind::RBrace, "Expected `}`");
        let end = self.tokens[self.pos.saturating_sub(1)].span;
        Block {
            stmts,
            tail_expr,
            span: start.merge(end),
        }
    }

    fn parse_stmt(&mut self) -> Stmt {
        let start = self.cur().span;

        if self.at_kw(Keyword::Let) {
            return self.parse_let(start);
        }
        if self.at_kw(Keyword::If) {
            return self.parse_if_stmt(start);
        }
        if self.at_kw(Keyword::Loop) {
            self.advance();
            let body = self.parse_block();
            let end = body.span;
            return Stmt::Loop {
                body,
                span: start.merge(end),
            };
        }
        if self.at_kw(Keyword::While) {
            self.advance();
            let cond = self.parse_expr();
            let body = self.parse_block();
            let end = body.span;
            return Stmt::While {
                cond,
                body,
                span: start.merge(end),
            };
        }
        if self.at_kw(Keyword::For) {
            return self.parse_for(ForMode::Seq, start);
        }
        if self.at_kw(Keyword::Sync) && matches!(self.peek(1).kind, TokenKind::Keyword(Keyword::For)) {
            self.advance(); // sync
            return self.parse_for(ForMode::Sync(None), start);
        }
        if self.at_kw(Keyword::Race) && matches!(self.peek(1).kind, TokenKind::Keyword(Keyword::For)) {
            self.advance(); // race
            return self.parse_for(ForMode::Race(None), start);
        }
        if self.at_kw(Keyword::When) {
            return self.parse_when(start);
        }
        if self.at_kw(Keyword::Sustained) {
            self.advance();
            let cond = self.parse_expr();
            let body = self.parse_block();
            let end = body.span;
            return Stmt::Sustained {
                cond,
                body,
                span: start.merge(end),
            };
        }
        if self.at_kw(Keyword::Wait) {
            return self.parse_wait(start);
        }
        if self.at_kw(Keyword::Become) {
            self.advance();
            let state = self.expect_ident("state name");
            let args = if self.at(&TokenKind::LParen) {
                self.parse_call_args()
            } else {
                Vec::new()
            };
            let end = self.tokens[self.pos.saturating_sub(1)].span;
            return Stmt::Become {
                state,
                args,
                span: start.merge(end),
            };
        }
        if self.at_kw(Keyword::Race) {
            self.advance();
            let branches = self.parse_branch_blocks();
            let end = self.tokens[self.pos.saturating_sub(1)].span;
            return Stmt::Race {
                branches,
                span: start.merge(end),
            };
        }
        if self.at_kw(Keyword::Sync) {
            self.advance();
            let branches = self.parse_branch_blocks();
            let end = self.tokens[self.pos.saturating_sub(1)].span;
            return Stmt::Sync {
                branches,
                span: start.merge(end),
            };
        }
        if self.at_kw(Keyword::Defer) {
            self.advance();
            let body = self.parse_block();
            let end = body.span;
            return Stmt::Defer {
                body,
                span: start.merge(end),
            };
        }
        if self.at_kw(Keyword::Send) {
            self.advance();
            let event = self.parse_expr();
            let target = if self.eat_kw(Keyword::To) {
                Some(self.parse_expr())
            } else {
                None
            };
            let end = self.tokens[self.pos.saturating_sub(1)].span;
            return Stmt::Send {
                event,
                target,
                span: start.merge(end),
            };
        }
        if self.at_kw(Keyword::Return) {
            self.advance();
            let value = if !self.at(&TokenKind::RBrace) && !self.at(&TokenKind::Semi) && !self.at_eof() {
                Some(self.parse_expr())
            } else {
                None
            };
            let end = self.tokens[self.pos.saturating_sub(1)].span;
            return Stmt::Return {
                value,
                span: start.merge(end),
            };
        }
        if self.eat_kw(Keyword::Break) {
            return Stmt::Break(start);
        }
        if self.eat_kw(Keyword::Continue) {
            return Stmt::Continue(start);
        }
        if self.at_kw(Keyword::Despawn) {
            self.advance();
            self.expect(&TokenKind::LParen, "Expected `(` after `despawn`");
            let target = self.parse_expr();
            self.expect(&TokenKind::RParen, "Expected `)` after `despawn`");
            let end = self.tokens[self.pos.saturating_sub(1)].span;
            return Stmt::Despawn {
                target,
                span: start.merge(end),
            };
        }

        // Expression or assignment
        let expr = self.parse_expr();
        if let Some(op) = self.peek_assign_op() {
            self.advance();
            let value = self.parse_expr();
            let end = value.span();
            return Stmt::Assign {
                target: expr,
                op,
                value,
                span: start.merge(end),
            };
        }

        if matches!(expr, Expr::Error(_)) {
            self.synchronize_to_stmt();
            return Stmt::Error(expr.span());
        }

        let end = expr.span();
        Stmt::Expr {
            expr,
            span: start.merge(end),
        }
    }

    fn peek_assign_op(&self) -> Option<AssignOp> {
        match self.cur().kind {
            TokenKind::Eq => Some(AssignOp::Assign),
            TokenKind::PlusEq => Some(AssignOp::AddAssign),
            TokenKind::MinusEq => Some(AssignOp::SubAssign),
            TokenKind::StarEq => Some(AssignOp::MulAssign),
            TokenKind::SlashEq => Some(AssignOp::DivAssign),
            _ => None,
        }
    }

    fn parse_let(&mut self, start: Span) -> Stmt {
        self.advance(); // let
        let is_mut = self.eat_kw(Keyword::Mut);
        let name = self.expect_ident("variable name");
        let ty = if self.eat(&TokenKind::Colon) {
            Some(self.parse_type())
        } else {
            None
        };
        self.expect(&TokenKind::Eq, "Expected `=` in `let`");
        let value = self.parse_expr();
        let else_block = if self.eat_kw(Keyword::Else) {
            Some(self.parse_block())
        } else {
            None
        };
        let end = self.tokens[self.pos.saturating_sub(1)].span;
        Stmt::Let {
            is_mut,
            name,
            ty,
            value,
            else_block,
            span: start.merge(end),
        }
    }

    fn parse_if_stmt(&mut self, start: Span) -> Stmt {
        self.advance(); // if
        if self.eat_kw(Keyword::Let) {
            let name = self.expect_ident("variable name");
            self.expect(&TokenKind::Eq, "Expected `=` in `if let`");
            let mut value = self.parse_expr();
            if self.eat(&TokenKind::Comma) {
                // `if let x = expr, guard_cond { ... }` -> we keep the guard in the combined cond only if needed;
                // for now we parse any guard as an additional expression
                let guard = self.parse_expr();
                let s = value.span().merge(guard.span());
                value = Expr::Binary {
                    left: Box::new(value),
                    op: BinaryOp::And,
                    right: Box::new(guard),
                    span: s,
                };
            }
            let then_block = self.parse_block();
            let else_block = if self.eat_kw(Keyword::Else) {
                if self.at_kw(Keyword::If) {
                    let nested = self.parse_if_stmt(self.cur().span);
                    let s = match &nested {
                        Stmt::If { span, .. } | Stmt::IfLet { span, .. } => *span,
                        _ => self.cur().span,
                    };
                    Some(Block {
                        stmts: vec![nested],
                        tail_expr: None,
                        span: s,
                    })
                } else {
                    Some(self.parse_block())
                }
            } else {
                None
            };
            let end = self.tokens[self.pos.saturating_sub(1)].span;
            return Stmt::IfLet {
                name,
                value,
                then_block,
                else_block,
                span: start.merge(end),
            };
        }

        let cond = self.parse_expr();
        let then_block = self.parse_block();
        let else_block = if self.eat_kw(Keyword::Else) {
            if self.at_kw(Keyword::If) {
                let nested = self.parse_if_stmt(self.cur().span);
                let s = match &nested {
                    Stmt::If { span, .. } | Stmt::IfLet { span, .. } => *span,
                    _ => self.cur().span,
                };
                Some(Block {
                    stmts: vec![nested],
                    tail_expr: None,
                    span: s,
                })
            } else {
                Some(self.parse_block())
            }
        } else {
            None
        };
        let end = self.tokens[self.pos.saturating_sub(1)].span;
        Stmt::If {
            cond,
            then_block,
            else_block,
            span: start.merge(end),
        }
    }

    fn parse_when(&mut self, start: Span) -> Stmt {
        self.advance(); // when
        let binding = if self.eat_kw(Keyword::Let) {
            let name = self.expect_ident("variable name");
            self.expect(&TokenKind::Eq, "Expected `=` in `when let`");
            Some(name)
        } else {
            None
        };
        let cond = self.parse_expr();
        let body = self.parse_block();
        let end = body.span;
        Stmt::When {
            binding,
            cond,
            body,
            span: start.merge(end),
        }
    }

    fn parse_wait(&mut self, start: Span) -> Stmt {
        self.advance(); // wait
        let kind = if self.eat_kw(Keyword::Tick) {
            WaitKind::Tick
        } else if self.eat_kw(Keyword::Forever) {
            WaitKind::Forever
        } else if self.eat_kw(Keyword::Until) {
            WaitKind::Until(self.parse_expr())
        } else {
            WaitKind::Duration(self.parse_expr())
        };
        let end = self.tokens[self.pos.saturating_sub(1)].span;
        Stmt::Wait {
            kind,
            span: start.merge(end),
        }
    }

    fn parse_branch_blocks(&mut self) -> Vec<Block> {
        self.expect(&TokenKind::LBrace, "Expected `{`");
        let mut branches = Vec::new();
        while !self.at(&TokenKind::RBrace) && !self.at_eof() {
            if self.at(&TokenKind::LBrace) {
                branches.push(self.parse_block());
            } else {
                let s = self.parse_stmt();
                let span = self.cur().span;
                branches.push(Block {
                    stmts: vec![s],
                    tail_expr: None,
                    span,
                });
            }
        }
        self.expect(&TokenKind::RBrace, "Expected `}`");
        branches
    }

    fn parse_for(&mut self, mut mode: ForMode, start: Span) -> Stmt {
        self.advance(); // for
        let pattern = if self.eat(&TokenKind::LParen) {
            let p_start = self.tokens[self.pos.saturating_sub(1)].span;
            let mut bindings = Vec::new();
            while !self.at(&TokenKind::RParen) && !self.at_eof() {
                let b_start = self.cur().span;
                let is_mut = self.eat_kw(Keyword::Mut);
                let name = self.expect_ident("variable name");
                self.expect(&TokenKind::Colon, "Expected `:` in the `for` destructuring");
                let ty = self.parse_type();
                let b_end = ty.span();
                bindings.push(ForBinding {
                    is_mut,
                    name,
                    ty,
                    span: b_start.merge(b_end),
                });
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
            }
            self.expect(&TokenKind::RParen, "Expected `)` in the `for` pattern");
            let p_end = self.tokens[self.pos.saturating_sub(1)].span;
            ForPattern::Tuple(bindings, p_start.merge(p_end))
        } else {
            ForPattern::Ident(self.expect_ident("loop variable name"))
        };

        self.expect(&TokenKind::Keyword(Keyword::In), "Expected `in` in the `for` loop");

        let iter = if self.at_kw(Keyword::Over) {
            let o_start = self.cur().span;
            self.advance();
            self.expect(&TokenKind::LParen, "Expected `(` after `over`");
            let duration = self.parse_expr();
            let mut ease = None;
            if self.eat(&TokenKind::Comma) {
                if matches!(self.cur().kind, TokenKind::Ident(ref s) if s == "ease") {
                    self.advance();
                    self.expect(&TokenKind::Colon, "Expected `:` after `ease`");
                }
                ease = Some(self.parse_expr());
            }
            self.expect(&TokenKind::RParen, "Expected `)` at the end of `over(...)`");
            let o_end = self.tokens[self.pos.saturating_sub(1)].span;
            ForIter::Over {
                duration,
                ease,
                span: o_start.merge(o_end),
            }
        } else if self.is_entities_query_start() {
            ForIter::Query(self.parse_entities_query())
        } else {
            ForIter::Expr(self.parse_expr())
        };

        // Optional `(max: N)` for `sync for` / `race for`
        if matches!(mode, ForMode::Sync(_) | ForMode::Race(_)) && self.eat(&TokenKind::LParen) {
            if matches!(self.cur().kind, TokenKind::Ident(ref s) if s == "max") {
                self.advance();
                self.expect(&TokenKind::Colon, "Expected `:` after `max`");
                if let TokenKind::Int(n) = self.cur().kind {
                    self.advance();
                    let cap = Some(n.max(1) as u32);
                    mode = match mode {
                        ForMode::Sync(_) => ForMode::Sync(cap),
                        ForMode::Race(_) => ForMode::Race(cap),
                        ForMode::Seq => ForMode::Seq,
                    };
                } else {
                    self.diagnostics.push(Diagnostic::error(
                        "T0107",
                        "Expected a positive integer for `max:`",
                        self.cur().span,
                    ));
                }
            }
            self.expect(&TokenKind::RParen, "Expected `)` after `(max: ...)`");
        }

        let body = self.parse_block();
        let else_block = if self.eat_kw(Keyword::Else) {
            Some(self.parse_block())
        } else {
            None
        };
        let end = self.tokens[self.pos.saturating_sub(1)].span;
        Stmt::For {
            mode,
            pattern,
            iter,
            body,
            else_block,
            span: start.merge(end),
        }
    }

    fn is_entities_query_start(&self) -> bool {
        matches!(self.cur().kind, TokenKind::Ident(ref s) if s == "entities")
            && matches!(self.peek(1).kind, TokenKind::Keyword(Keyword::With))
    }

    fn parse_entities_query(&mut self) -> EntityQuery {
        let start = self.cur().span;
        self.advance(); // entities
        self.expect(&TokenKind::Keyword(Keyword::With), "Expected `with` after `entities`");
        let mut terms = Vec::new();
        loop {
            let t_start = self.cur().span;
            let is_mut = self.eat_kw(Keyword::Mut);
            let component = self.expect_ident("component name");
            let t_end = component.span;
            terms.push(QueryTerm {
                is_mut,
                component,
                span: t_start.merge(t_end),
            });
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        let without = if self.eat_kw(Keyword::Without) {
            self.parse_ident_list("excluded component")
        } else {
            Vec::new()
        };
        let within = if self.eat_kw(Keyword::Within) {
            let radius = self.parse_expr();
            self.expect(&TokenKind::Keyword(Keyword::Of), "Expected `of` after the radius in `within`");
            let origin = self.parse_expr();
            Some((Box::new(radius), Box::new(origin)))
        } else {
            None
        };
        let end = self.tokens[self.pos.saturating_sub(1)].span;
        EntityQuery {
            terms,
            without,
            within,
            span: start.merge(end),
        }
    }

    fn parse_expr(&mut self) -> Expr {
        self.parse_expr_bp(0)
    }

    fn parse_expr_bp(&mut self, min_bp: u8) -> Expr {
        let mut lhs = self.parse_prefix();

        loop {
            // Postfix: `?`, `.field`, `(args)`
            if self.at(&TokenKind::Question) {
                let q_span = self.cur().span;
                self.advance();
                let span = lhs.span().merge(q_span);
                lhs = Expr::Try {
                    expr: Box::new(lhs),
                    span,
                };
                continue;
            }

            if self.at(&TokenKind::Dot) {
                self.advance();
                let field = self.expect_ident("field or method name");
                let span = lhs.span().merge(field.span);
                lhs = Expr::Field {
                    base: Box::new(lhs),
                    field,
                    span,
                };
                continue;
            }

            if self.at(&TokenKind::LParen) {
                let args = self.parse_call_args();
                let end = self.tokens[self.pos.saturating_sub(1)].span;
                let span = lhs.span().merge(end);
                lhs = Expr::Call {
                    callee: Box::new(lhs),
                    args,
                    span,
                };
                continue;
            }

            // Infix
            let Some((l_bp, r_bp, kind)) = self.infix_bp() else {
                break;
            };
            if l_bp < min_bp {
                break;
            }

            self.advance();
            let rhs = self.parse_expr_bp(r_bp);
            let span = lhs.span().merge(rhs.span());

            lhs = match kind {
                InfixKind::Binary(op) => Expr::Binary {
                    left: Box::new(lhs),
                    op,
                    right: Box::new(rhs),
                    span,
                },
                InfixKind::Coalesce => Expr::Coalesce {
                    left: Box::new(lhs),
                    right: Box::new(rhs),
                    span,
                },
                InfixKind::Range(inclusive) => Expr::Range {
                    start: Box::new(lhs),
                    end: Box::new(rhs),
                    inclusive,
                    span,
                },
            };
        }

        lhs
    }

    fn infix_bp(&self) -> Option<(u8, u8, InfixKind)> {
        match self.cur().kind {
            TokenKind::QuestionQuestion => Some((1, 2, InfixKind::Coalesce)),
            TokenKind::DotDot => Some((3, 4, InfixKind::Range(false))),
            TokenKind::DotDotEq => Some((3, 4, InfixKind::Range(true))),
            TokenKind::PipePipe | TokenKind::Keyword(Keyword::Or) => {
                Some((5, 6, InfixKind::Binary(BinaryOp::Or)))
            }
            TokenKind::AmpAmp | TokenKind::Keyword(Keyword::And) => {
                Some((7, 8, InfixKind::Binary(BinaryOp::And)))
            }
            TokenKind::EqEq => Some((9, 10, InfixKind::Binary(BinaryOp::Eq))),
            TokenKind::BangEq => Some((9, 10, InfixKind::Binary(BinaryOp::Ne))),
            TokenKind::Lt => Some((11, 12, InfixKind::Binary(BinaryOp::Lt))),
            TokenKind::LtEq => Some((11, 12, InfixKind::Binary(BinaryOp::Le))),
            TokenKind::Gt => Some((11, 12, InfixKind::Binary(BinaryOp::Gt))),
            TokenKind::GtEq => Some((11, 12, InfixKind::Binary(BinaryOp::Ge))),
            TokenKind::Plus => Some((13, 14, InfixKind::Binary(BinaryOp::Add))),
            TokenKind::Minus => Some((13, 14, InfixKind::Binary(BinaryOp::Sub))),
            TokenKind::Star => Some((15, 16, InfixKind::Binary(BinaryOp::Mul))),
            TokenKind::Slash => Some((15, 16, InfixKind::Binary(BinaryOp::Div))),
            TokenKind::Percent => Some((15, 16, InfixKind::Binary(BinaryOp::Rem))),
            _ => None,
        }
    }

    fn parse_prefix(&mut self) -> Expr {
        let start = self.cur().span;
        match &self.cur().kind {
            TokenKind::Int(v) => {
                let v = *v;
                self.advance();
                Expr::Int(v, start)
            }
            TokenKind::Float(v) => {
                let v = *v;
                self.advance();
                Expr::Float(v, start)
            }
            TokenKind::Duration(v) => {
                let v = *v;
                self.advance();
                Expr::Duration(v, start)
            }
            TokenKind::Angle(v) => {
                let v = *v;
                self.advance();
                Expr::Angle(v, start)
            }
            TokenKind::String(s) => {
                let s = s.clone();
                self.advance();
                Expr::String(s, start)
            }
            TokenKind::Keyword(Keyword::True) => {
                self.advance();
                Expr::Bool(true, start)
            }
            TokenKind::Keyword(Keyword::False) => {
                self.advance();
                Expr::Bool(false, start)
            }
            TokenKind::Keyword(Keyword::None) => {
                self.advance();
                Expr::None(start)
            }
            TokenKind::Keyword(Keyword::Tick) => {
                self.advance();
                Expr::Ident(Ident {
                    name: "tick".to_string(),
                    span: start,
                })
            }
            TokenKind::Ident(_) => {
                if self.is_entities_query_start() {
                    Expr::EntitiesQuery(self.parse_entities_query())
                } else {
                    let id = self.expect_ident("identifier");
                    Expr::Ident(id)
                }
            }
            TokenKind::Minus => {
                self.advance();
                let inner = self.parse_expr_bp(17);
                let span = start.merge(inner.span());
                Expr::Unary {
                    op: UnaryOp::Neg,
                    expr: Box::new(inner),
                    span,
                }
            }
            TokenKind::Bang | TokenKind::Keyword(Keyword::Not) => {
                self.advance();
                let inner = self.parse_expr_bp(17);
                let span = start.merge(inner.span());
                Expr::Unary {
                    op: UnaryOp::Not,
                    expr: Box::new(inner),
                    span,
                }
            }
            TokenKind::LParen => {
                self.advance();
                let inner = self.parse_expr();
                self.expect(&TokenKind::RParen, "Expected `)`");
                inner
            }
            TokenKind::LBracket => {
                self.advance();
                let mut items = Vec::new();
                while !self.at(&TokenKind::RBracket) && !self.at_eof() {
                    items.push(self.parse_expr());
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
                self.expect(&TokenKind::RBracket, "Expected `]`");
                let end = self.tokens[self.pos.saturating_sub(1)].span;
                Expr::List(items, start.merge(end))
            }
            TokenKind::Keyword(Keyword::Ask) => {
                self.advance();
                let request = self.parse_expr();
                self.expect(&TokenKind::Keyword(Keyword::From), "Expected `from` after `ask`");
                let target = self.parse_expr();
                let span = start.merge(target.span());
                Expr::Ask {
                    request: Box::new(request),
                    target: Box::new(target),
                    span,
                }
            }
            TokenKind::Keyword(Keyword::Spawn) => self.parse_spawn(start),
            TokenKind::Keyword(Keyword::If) => {
                self.advance();
                let cond = self.parse_expr();
                let then_block = self.parse_block();
                let else_block = if self.eat_kw(Keyword::Else) {
                    Some(self.parse_block())
                } else {
                    None
                };
                let end = self.tokens[self.pos.saturating_sub(1)].span;
                Expr::If {
                    cond: Box::new(cond),
                    then_block,
                    else_block,
                    span: start.merge(end),
                }
            }
            TokenKind::LBrace => Expr::Block(self.parse_block()),
            _ => {
                self.diagnostics.push(Diagnostic::error(
                    "T0108",
                    "Expected an expression",
                    start,
                ));
                self.advance();
                Expr::Error(start)
            }
        }
    }

    fn parse_spawn(&mut self, start: Span) -> Expr {
        self.advance(); // spawn
        let mut fields = Vec::new();
        let mut components = Vec::new();

        let what = match self.cur().kind.clone() {
            TokenKind::Ident(_) => Some(SpawnWhat::Name(self.expect_ident("name of an actor"))),
            TokenKind::String(path) => {
                let span = self.cur().span;
                self.advance();
                Some(SpawnWhat::Path(path, span))
            }
            TokenKind::LParen => {
                self.advance();
                let value = self.parse_expr();
                self.expect(&TokenKind::RParen, "Expected `)` after the actor to spawn");
                Some(SpawnWhat::Value(Box::new(value)))
            }
            _ => None,
        };

        if self.eat(&TokenKind::LBrace) {
            while !self.at(&TokenKind::RBrace) && !self.at_eof() {
                if what.is_none() {
                    components.push(self.parse_expr());
                } else {
                    let f_start = self.cur().span;
                    let mut path = vec![self.expect_ident("field of what is spawned")];
                    while self.eat(&TokenKind::Dot) {
                        path.push(self.expect_ident("field of the component"));
                    }
                    self.expect(&TokenKind::Colon, "Expected `:` between a field and its value");
                    let value = self.parse_expr();
                    let span = f_start.merge(value.span());
                    fields.push(SpawnField { path, value, span });
                }
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
            }
            self.expect(&TokenKind::RBrace, "Expected `}` at the end of `spawn`");
        }

        let end = self.tokens[self.pos.saturating_sub(1)].span;
        Expr::Spawn { what, fields, components, span: start.merge(end) }
    }

    fn parse_call_args(&mut self) -> Vec<CallArg> {
        self.advance(); // (
        let mut args = Vec::new();
        while !self.at(&TokenKind::RParen) && !self.at_eof() {
            let a_start = self.cur().span;
            let name = if matches!(self.cur().kind, TokenKind::Ident(_))
                && matches!(self.peek(1).kind, TokenKind::Colon)
            {
                let id = self.expect_ident("argument name");
                self.advance(); // :
                Some(id)
            } else {
                None
            };
            let value = self.parse_expr();
            let a_end = value.span();
            args.push(CallArg {
                name,
                value,
                span: a_start.merge(a_end),
            });
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        self.expect(&TokenKind::RParen, "Expected `)` after the arguments");
        args
    }
}

enum InfixKind {
    Binary(BinaryOp),
    Coalesce,
    Range(bool),
}
