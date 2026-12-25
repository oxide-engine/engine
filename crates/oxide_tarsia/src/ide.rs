//! Tarsia IDE engine (without Bevy): semantic syntax highlighting, autocompletion,
//! `Ctrl+Click` (go-to-definition), hover/tooltip, diagnostics/insights and state graph.

use crate::ast::*;
use crate::checker::{
    check_module_with_imports, CheckResult, ImportedSymbols, ReferenceTarget, Spawned, SymbolKind,
};
use crate::diagnostic::Diagnostic;
use crate::lexer::{lex, Keyword, LexResult, Token, TokenKind};
use crate::parser::parse;
use crate::span::{FileId, LineIndex, Span};
use crate::types::{ComponentSchema, WorldSchema};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SemanticKind {
    Keyword,
    TemporalKeyword,
    Type,
    Component,
    Function,
    Task,
    State,
    Field,
    Variable,
    Number,
    UnitLiteral,
    String,
    Comment,
    DocComment,
    Attribute,
    Operator,
}

#[derive(Debug, Clone)]
pub struct SemanticToken {
    pub span: Span,
    pub kind: SemanticKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompletionKind {
    Keyword,
    Component,
    State,
    Field,
    Function,
    Task,
    Event,
    Request,
    Actor,
    Entity,
    Variable,
    Attribute,
    Type,
}

#[derive(Debug, Clone)]
pub struct CompletionItem {
    pub label: String,
    pub kind: CompletionKind,
    pub detail: String,
    pub documentation: Option<String>,
    pub insert_text: String,
}

#[derive(Debug, Clone)]
pub struct HoverInfo {
    pub span: Span,
    pub title: String,
    pub type_sig: String,
    pub documentation: Option<String>,
}

#[derive(Debug, Clone)]
pub struct StateNode {
    pub name: String,
    pub is_initial: bool,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct StateEdge {
    pub from: String,
    pub to: String,
    pub label: Option<String>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct StateGraph {
    pub owner: String,
    pub nodes: Vec<StateNode>,
    pub edges: Vec<StateEdge>,
}

pub struct IdeAnalysis<'a> {
    pub file: FileId,
    pub source: &'a str,
    pub lines: LineIndex,
    pub lex: LexResult,
    pub module: Module,
    pub check: CheckResult,
    pub diagnostics: Vec<Diagnostic>,
    pub semantic_tokens: Vec<SemanticToken>,
    pub schema: &'a WorldSchema,
    imports: ImportedSymbols,
}

impl<'a> IdeAnalysis<'a> {
    pub fn analyze(file: FileId, source: &'a str, schema: &'a WorldSchema) -> Self {
        Self::analyze_with_imports(file, source, schema, &ImportedSymbols::default())
    }

    pub fn analyze_with_imports(
        file: FileId,
        source: &'a str,
        schema: &'a WorldSchema,
        imports: &ImportedSymbols,
    ) -> Self {
        let lines = LineIndex::new(source);
        let lex_res = lex(file, source);
        let parse_res = parse(file, &lex_res);
        let check_res = check_module_with_imports(&parse_res.module, schema, imports);

        let mut diagnostics = parse_res.diagnostics;
        diagnostics.extend(check_res.diagnostics.iter().cloned());

        let semantic_tokens = build_semantic_tokens(&lex_res, &check_res);

        Self {
            file,
            source,
            lines,
            lex: lex_res,
            module: parse_res.module,
            check: check_res,
            diagnostics,
            semantic_tokens,
            schema,
            imports: imports.clone(),
        }
    }

    pub fn hover_at(&self, offset: u32) -> Option<HoverInfo> {
        let best_ref = self
            .check
            .references
            .iter()
            .filter(|r| r.span.contains_inclusive(offset))
            .min_by_key(|r| r.span.len());

        if let Some(r) = best_ref {
            return Some(HoverInfo {
                span: r.span,
                title: r.title.clone(),
                type_sig: r.ty.to_string(),
                documentation: r.doc.clone(),
            });
        }

        let best_expr = self
            .check
            .expr_types
            .iter()
            .filter(|(s, _)| s.contains_inclusive(offset))
            .min_by_key(|(s, _)| s.len());

        best_expr.map(|(span, ty)| HoverInfo {
            span: *span,
            title: "Expression".to_string(),
            type_sig: ty.to_string(),
            documentation: None,
        })
    }

    pub fn goto_definition(&self, offset: u32) -> Option<ReferenceTarget> {
        self.check
            .references
            .iter()
            .filter(|r| r.span.contains_inclusive(offset))
            .min_by_key(|r| r.span.len())
            .and_then(|r| r.target.clone())
    }

    pub fn completions_at(&self, offset: u32) -> Vec<CompletionItem> {
        let prefix = &self.source[..(offset as usize).min(self.source.len())];
        let trimmed = prefix.trim_end_matches(|c: char| c.is_ascii_alphanumeric() || c == '_');
        let mut out = Vec::new();

        if trimmed.ends_with('@') {
            out.push(CompletionItem {
                label: "range".into(),
                kind: CompletionKind::Attribute,
                detail: "@range(min..max)".into(),
                documentation: Some("Limits the numeric field with a slider in the Inspector.".into()),
                insert_text: "range(0.0..100.0)".into(),
            });
            out.push(CompletionItem {
                label: "unit".into(),
                kind: CompletionKind::Attribute,
                detail: "@unit(\"m\")".into(),
                documentation: Some("Shows the unit of measure next to the field in the Inspector.".into()),
                insert_text: "unit(\"m\")".into(),
            });
            out.push(CompletionItem {
                label: "cvar".into(),
                kind: CompletionKind::Attribute,
                detail: "@cvar(\"game.key\")".into(),
                documentation: Some("Exposes the field as a console variable in `oxide_cvar` (console, CLI `--set`, `[cvars]`).".into()),
                insert_text: "cvar(\"game.\")".into(),
            });
            return out;
        }

        if let Some(items) = self.spawn_completions(trimmed) {
            return items;
        }

        if let Some(base_ident) = trailing_dot_ident(trimmed) {
            if let Some(cs) = self.schema.components.get(base_ident) {
                for f in &cs.fields {
                    out.push(CompletionItem {
                        label: f.name.clone(),
                        kind: CompletionKind::Field,
                        detail: f.ty.to_string(),
                        documentation: f.doc.clone(),
                        insert_text: f.name.clone(),
                    });
                }
                for m in &cs.methods {
                    out.push(CompletionItem {
                        label: m.name.clone(),
                        kind: if m.is_task { CompletionKind::Task } else { CompletionKind::Function },
                        detail: format!("fn({}) -> {}", m.params.iter().map(|p| format!("{}: {}", p.name, p.ty)).collect::<Vec<_>>().join(", "), m.ret),
                        documentation: m.doc.clone(),
                        insert_text: format!("{}()", m.name),
                    });
                }
                return out;
            }
            if let Some(ns) = self.schema.namespaces.get(base_ident) {
                for m in ns {
                    out.push(CompletionItem {
                        label: m.name.clone(),
                        kind: CompletionKind::Function,
                        detail: format!("-> {}", m.ret),
                        documentation: m.doc.clone(),
                        insert_text: format!("{}()", m.name),
                    });
                }
                return out;
            }
            // If it is a variable of type Entity or unknown, propose the real components
            for cs in self.schema.components.values() {
                out.push(CompletionItem {
                    label: cs.name.clone(),
                    kind: CompletionKind::Component,
                    detail: "component (Rust)".into(),
                    documentation: cs.doc.clone(),
                    insert_text: cs.name.clone(),
                });
            }
            for ci in self.check.components.values() {
                out.push(CompletionItem {
                    label: ci.name.clone(),
                    kind: CompletionKind::Component,
                    detail: "component (.ox)".into(),
                    documentation: ci.doc.clone(),
                    insert_text: ci.name.clone(),
                });
            }
            return out;
        }

        if ends_with_keyword(trimmed, "become") {
            for ci in self.check.components.values().chain(self.check.systems.values()) {
                if ci.span.contains_inclusive(offset) {
                    for (sname, (params, _, doc, _)) in &ci.states {
                        let sig = params
                            .iter()
                            .map(|(n, t)| format!("{n}: {t}"))
                            .collect::<Vec<_>>()
                            .join(", ");
                        out.push(CompletionItem {
                            label: sname.clone(),
                            kind: CompletionKind::State,
                            detail: format!("state {sname}({sig})"),
                            documentation: doc.clone(),
                            insert_text: if params.is_empty() {
                                sname.clone()
                            } else {
                                format!("{sname}()")
                            },
                        });
                    }
                }
            }
            return out;
        }

        if ends_with_keyword(trimmed, "requires")
            || ends_with_keyword(trimmed, "with")
            || ends_with_keyword(trimmed, "without")
        {
            for cs in self.schema.components.values() {
                out.push(CompletionItem {
                    label: cs.name.clone(),
                    kind: CompletionKind::Component,
                    detail: "component (Rust)".into(),
                    documentation: cs.doc.clone(),
                    insert_text: cs.name.clone(),
                });
            }
            for ci in self.check.components.values() {
                out.push(CompletionItem {
                    label: ci.name.clone(),
                    kind: CompletionKind::Component,
                    detail: "component (.ox)".into(),
                    documentation: ci.doc.clone(),
                    insert_text: ci.name.clone(),
                });
            }
            return out;
        }

        // Generic context: functions, components, events, scene entities and keywords
        for f in self.schema.functions.values().chain(self.check.functions.values()) {
            out.push(CompletionItem {
                label: f.name.clone(),
                kind: if f.is_task { CompletionKind::Task } else { CompletionKind::Function },
                detail: format!("-> {}", f.ret),
                documentation: f.doc.clone(),
                insert_text: format!("{}()", f.name),
            });
        }
        for cs in self.schema.components.values() {
            out.push(CompletionItem {
                label: cs.name.clone(),
                kind: CompletionKind::Component,
                detail: "component (Rust)".into(),
                documentation: cs.doc.clone(),
                insert_text: cs.name.clone(),
            });
        }
        for e_name in &self.schema.scene_entities {
            out.push(CompletionItem {
                label: e_name.clone(),
                kind: CompletionKind::Entity,
                detail: "Entity in the scene".into(),
                documentation: None,
                insert_text: e_name.clone(),
            });
        }
        for kw in [
            "component", "system", "patch", "signal", "bind", "interface", "initial state",
            "state", "become", "when", "sustained", "wait", "race", "sync", "defer",
            "send", "ask", "spawn", "despawn", "for", "over", "loop", "if", "let", "fn", "task",
        ] {
            out.push(CompletionItem {
                label: kw.into(),
                kind: CompletionKind::Keyword,
                detail: "keyword".into(),
                documentation: None,
                insert_text: kw.into(),
            });
        }

        out
    }

    /// What can follow `before`, if it ends in a `spawn`: what to spawn, or a
    /// field between its braces.
    fn spawn_completions(&self, before: &str) -> Option<Vec<CompletionItem>> {
        let line = before.rsplit('\n').next().unwrap_or(before);
        if let Some((code, path)) = line.rsplit_once('"')
            && ends_with_keyword(code, "spawn")
        {
            // Only the last word is replaced: what is before it stays.
            let rest = self.schema.actors.iter().filter_map(|actor| Some((actor, actor.actor.strip_prefix(path)?)));
            return Some(
                rest.map(|(actor, rest)| CompletionItem {
                    label: actor.actor.clone(),
                    kind: CompletionKind::Actor,
                    detail: "actor".into(),
                    documentation: actor.doc.clone(),
                    insert_text: rest.to_owned(),
                })
                .collect(),
            );
        }

        let tokens: Vec<&Token> =
            self.lex.tokens.iter().take_while(|token| (token.span.start as usize) < before.len() && token.kind != TokenKind::Eof).collect();
        if matches!(tokens.last()?.kind, TokenKind::Keyword(Keyword::Spawn)) {
            return Some(self.spawnable());
        }
        let (component, tokens) = match &tokens[..] {
            [rest @ .., Token { kind: TokenKind::Ident(name), .. }, Token { kind: TokenKind::Dot, .. }] => (Some(name), rest),
            all => (None, all),
        };
        let open = enclosing(tokens)?;
        if !matches!(tokens.last()?.kind, TokenKind::Comma) && open + 1 != tokens.len() {
            return None;
        }
        // `spawn { PointLight(…) }`
        if tokens[open].kind == TokenKind::LParen
            && let Some(TokenKind::Ident(name)) = tokens[..open].last().map(|token| &token.kind)
            && enclosing(&tokens[..open - 1]).is_some_and(|outer| tokens[outer].kind == TokenKind::LBrace && is_spawn(tokens[..outer].last()))
        {
            return Some(self.component_fields(name, &[]));
        }
        if tokens[open].kind != TokenKind::LBrace {
            return None;
        }
        let spawned = match &tokens[..open] {
            [.., last] if is_spawn(Some(last)) => return component.is_none().then(|| self.components_to_spawn()),
            [.., spawn, Token { kind: TokenKind::Ident(name) | TokenKind::String(name), .. }] if is_spawn(Some(spawn)) => {
                Spawned::named(name, self.schema, &self.imports, &self.check.components).unwrap_or_default()
            }
            [rest @ .., Token { kind: TokenKind::RParen, .. }] if is_spawn(enclosing(rest).and_then(|paren| rest[..paren].last())) => Spawned::default(),
            _ => return None,
        };
        if let Some(component) = component {
            if spawned.script.as_ref() == Some(component) {
                return Some(spawned.fields.iter().map(|field| field_item(&field.name, field.ty.to_string(), field.doc.clone())).collect());
            }
            return Some(self.component_fields(component, &spawned.components));
        }
        let mut out: Vec<CompletionItem> = spawned.fields.iter().map(|field| field_item(&field.name, field.ty.to_string(), field.doc.clone())).collect();
        for place in self.component_fields("Transform", &[]) {
            if !out.iter().any(|item| item.label == place.label) {
                out.push(place);
            }
        }
        out.extend(spawned.components.iter().filter(|component| component.name != "Transform").map(|component| CompletionItem {
            label: component.name.clone(),
            kind: CompletionKind::Component,
            detail: "component (Rust)".into(),
            documentation: component.doc.clone(),
            insert_text: format!("{}.", component.name),
        }));
        Some(out)
    }

    /// What can be written after `spawn`: the actors, then the components written in Tarsia.
    fn spawnable(&self) -> Vec<CompletionItem> {
        let mut out: Vec<CompletionItem> = Vec::new();
        for actor in &self.schema.actors {
            let label = crate::actors::label(&actor.actor);
            let word: String = label.chars().filter(|c| c.is_alphanumeric() || *c == '_').collect();
            let is_word = matches!(&lex(self.file, &word).tokens[..], [Token { kind: TokenKind::Ident(_), .. }, ..]);
            // By name if it is enough to say which one.
            let text = if is_word && self.schema.actors_named(&word).len() == 1 { word } else { format!("\"{}\"", actor.actor) };
            out.push(CompletionItem {
                label: label.to_owned(),
                kind: CompletionKind::Actor,
                detail: actor.actor.clone(),
                documentation: actor.doc.clone(),
                insert_text: format!("{text} {{ }}"),
            });
        }
        out.sort_by(|a, b| a.label.cmp(&b.label).then(a.detail.cmp(&b.detail)));
        let own = self.check.components.values().chain(self.imports.components.values());
        let mut components: Vec<_> = own.filter(|component| self.schema.actors_named(&component.name).is_empty()).collect();
        components.sort_by(|a, b| a.name.cmp(&b.name));
        out.extend(components.into_iter().map(|component| CompletionItem {
            label: component.name.clone(),
            kind: CompletionKind::Component,
            detail: "component (.ox)".into(),
            documentation: component.doc.clone(),
            insert_text: format!("{} {{ }}", component.name),
        }));
        out
    }

    fn components_to_spawn(&self) -> Vec<CompletionItem> {
        let item = |name: &str, detail: &str, doc: &Option<String>| CompletionItem {
            label: name.to_owned(),
            kind: CompletionKind::Component,
            detail: detail.into(),
            documentation: doc.clone(),
            insert_text: format!("{name}()"),
        };
        let mut out: Vec<CompletionItem> = self.schema.components.get("Transform").map(|c| item(&c.name, "component (Rust)", &c.doc)).into_iter().collect();
        out.extend(self.check.components.values().chain(self.imports.components.values()).map(|c| item(&c.name, "component (.ox)", &c.doc)));
        let rust = self.schema.rust_components.values().filter(|c| c.name != "Transform");
        out.extend(rust.map(|c| item(&c.name, "component (Rust)", &c.doc)));
        out.sort_by(|a, b| (a.label != "Transform", &a.detail, &a.label).cmp(&(b.label != "Transform", &b.detail, &b.label)));
        out
    }

    /// The fields that can be written of a component, which may be one of `on_root`.
    fn component_fields(&self, name: &str, on_root: &[ComponentSchema]) -> Vec<CompletionItem> {
        if let Some(script) = self.check.components.get(name).or_else(|| self.imports.components.get(name)) {
            let mut fields: Vec<_> = script.fields.iter().collect();
            fields.sort_by_key(|(_, (_, span, _, _))| span.start);
            return fields.into_iter().map(|(name, (ty, _, doc, _))| field_item(name, ty.to_string(), doc.clone())).collect();
        }
        let schema = if name == "Transform" { self.schema.components.get(name) } else { self.schema.rust_components.get(name) };
        let schema = schema.or_else(|| on_root.iter().find(|component| component.name == name));
        schema.into_iter().flat_map(|c| &c.fields).map(|field| field_item(&field.name, field.ty.to_string(), field.doc.clone())).collect()
    }

    pub fn state_graphs(&self) -> Vec<StateGraph> {
        let mut graphs = Vec::new();
        for item in &self.module.items {
            let (owner, members) = match item {
                Item::Component(c) => (&c.name.name, &c.members),
                Item::System(s) => (&s.name.name, &s.members),
                _ => continue,
            };
            let mut nodes = Vec::new();
            let mut edges = Vec::new();
            for m in members {
                if let Member::State(st) = m {
                    nodes.push(StateNode {
                        name: st.name.name.clone(),
                        is_initial: st.is_initial,
                        span: st.span,
                    });
                    collect_edges(&st.name.name, &st.body, None, &mut edges);
                }
            }
            if !nodes.is_empty() {
                graphs.push(StateGraph {
                    owner: owner.clone(),
                    nodes,
                    edges,
                });
            }
        }
        graphs
    }
}

/// A field to give a value to.
fn field_item(name: &str, ty: String, documentation: Option<String>) -> CompletionItem {
    CompletionItem {
        label: name.to_owned(),
        kind: CompletionKind::Field,
        detail: if ty == "?" { String::new() } else { ty },
        documentation,
        insert_text: format!("{name}: "),
    }
}

fn is_spawn(token: Option<&&Token>) -> bool {
    token.is_some_and(|token| matches!(token.kind, TokenKind::Keyword(Keyword::Spawn)))
}

/// The bracket that is open at the end of `tokens`.
fn enclosing(tokens: &[&Token]) -> Option<usize> {
    let mut depth = 0;
    for (index, token) in tokens.iter().enumerate().rev() {
        match token.kind {
            TokenKind::RBrace | TokenKind::RParen | TokenKind::RBracket => depth += 1,
            TokenKind::LBrace | TokenKind::LParen | TokenKind::LBracket if depth == 0 => return Some(index),
            TokenKind::LBrace | TokenKind::LParen | TokenKind::LBracket => depth -= 1,
            _ => {}
        }
    }
    None
}

fn build_semantic_tokens(lex: &LexResult, check: &CheckResult) -> Vec<SemanticToken> {
    let mut out = Vec::new();

    for c in &lex.comments {
        out.push(SemanticToken {
            span: c.span,
            kind: if c.is_doc {
                SemanticKind::DocComment
            } else {
                SemanticKind::Comment
            },
        });
    }

    for tok in &lex.tokens {
        let kind = match &tok.kind {
            TokenKind::Keyword(kw) => {
                if kw.is_temporal() {
                    SemanticKind::TemporalKeyword
                } else {
                    SemanticKind::Keyword
                }
            }
            TokenKind::Int(_) | TokenKind::Float(_) => SemanticKind::Number,
            TokenKind::Duration(_) | TokenKind::Angle(_) => SemanticKind::UnitLiteral,
            TokenKind::String(_) => SemanticKind::String,
            TokenKind::At => SemanticKind::Attribute,
            TokenKind::Ident(_) => {
                if let Some(r) = check.references.iter().find(|r| r.span == tok.span) {
                    match r.kind {
                        SymbolKind::Component | SymbolKind::RustComponent => SemanticKind::Component,
                        SymbolKind::Fn | SymbolKind::RustFn => SemanticKind::Function,
                        SymbolKind::Task => SemanticKind::Task,
                        SymbolKind::State => SemanticKind::State,
                        SymbolKind::Field => SemanticKind::Field,
                        SymbolKind::Local | SymbolKind::Param => SemanticKind::Variable,
                        _ => SemanticKind::Type,
                    }
                } else {
                    SemanticKind::Variable
                }
            }
            TokenKind::Eof => continue,
            _ => SemanticKind::Operator,
        };
        out.push(SemanticToken {
            span: tok.span,
            kind,
        });
    }

    out.sort_by_key(|t| t.span.start);
    out
}

fn trailing_dot_ident(s: &str) -> Option<&str> {
    let without_dot = s.strip_suffix('.')?;
    let start = without_dot
        .rfind(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .map(|i| i + 1)
        .unwrap_or(0);
    let ident = &without_dot[start..];
    if ident.is_empty() { None } else { Some(ident) }
}

fn ends_with_keyword(s: &str, kw: &str) -> bool {
    let t = s.trim_end();
    if let Some(rest) = t.strip_suffix(kw) {
        rest.is_empty() || rest.ends_with(|c: char| !c.is_ascii_alphanumeric() && c != '_')
    } else {
        false
    }
}

fn collect_edges(from: &str, block: &Block, guard: Option<String>, out: &mut Vec<StateEdge>) {
    for s in &block.stmts {
        match s {
            Stmt::Become { state, span, .. } => {
                out.push(StateEdge {
                    from: from.to_string(),
                    to: state.name.clone(),
                    label: guard.clone(),
                    span: *span,
                });
            }
            Stmt::When { body, .. } => {
                collect_edges(from, body, Some("when".into()), out);
            }
            Stmt::If { then_block, else_block, .. } | Stmt::IfLet { then_block, else_block, .. } => {
                collect_edges(from, then_block, guard.clone(), out);
                if let Some(eb) = else_block {
                    collect_edges(from, eb, guard.clone(), out);
                }
            }
            Stmt::Loop { body, .. } | Stmt::While { body, .. } | Stmt::Sustained { body, .. } => {
                collect_edges(from, body, guard.clone(), out);
            }
            Stmt::For { body, else_block, .. } => {
                collect_edges(from, body, guard.clone(), out);
                if let Some(eb) = else_block {
                    collect_edges(from, eb, guard.clone(), out);
                }
            }
            _ => {}
        }
    }
}
