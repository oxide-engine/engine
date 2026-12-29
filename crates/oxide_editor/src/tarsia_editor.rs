//! Tarsia code editor (`.ox`) integrated in Oxide Editor:
//! semantic syntax highlighting, autocompletion, `Ctrl+Click` (go-to-definition),
//! hover/tooltip, gameplay diagnostics/insights, quick-fix and state outline.
//!
//! A file with a `patch` also opens as a node graph (`crate::patch_view`):
//! the Graph/Text buttons of the toolbar (Ctrl+Shift+G) switch between the
//! two views of the same text.

use std::ops::Range;
use std::rc::Rc;
use std::str::FromStr;

use gpui::{
    App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable, FontStyle,
    FontWeight, HighlightStyle, Hsla, IntoElement, KeyDownEvent, Render, SharedString,
    Subscription, Task, Window, div, prelude::*, px, rgb,
};
use gpui_component::dock::{BasePanel, PanelEvent};
use gpui_component::highlighter::{Diagnostic as EditorDiagnostic, DiagnosticSeverity};
use gpui_component::input::{
    CodeActionProvider, CompletionProvider, DefinitionProvider, Editor, EditorState, FoldRange,
    HighlightStyleResolver, HoverProvider, InputEdit, InputEvent, InputHighlighter, Position,
};
use gpui_component::scroll::ScrollableElement as _;
use lsp_types::{
    CodeAction, CodeActionKind, CompletionContext, CompletionItem as LspCompletionItem,
    CompletionItemKind, CompletionResponse, CompletionTextEdit, Documentation, Hover,
    HoverContents, LocationLink, MarkupContent, MarkupKind, ShowDocumentParams,
    TextEdit as LspTextEdit, Uri, WorkspaceEdit,
};
use oxide_tarsia::checker::{ImportedSymbols, ReferenceTarget};
use oxide_tarsia::diagnostic::{Diagnostic as TarsiaDiagnostic, Severity};
use oxide_tarsia::ide::{CompletionKind, IdeAnalysis, SemanticKind, SemanticToken, StateGraph};
use oxide_tarsia::project::TarsiaProject;
use oxide_tarsia::span::{FileId, LineIndex, Span};
use oxide_tarsia::actors::{ActorSchema, ActorsKnown};
use oxide_tarsia::types::{ComponentSchema, FieldSchema, RustLocation, WorldSchema};
use ropey::Rope;

use crate::i18n::{tr, trf};
use crate::patch_view::PatchView;
use crate::panels::asset_document::{discard_draft, is_dirty, save_draft, set_draft};
use crate::project::ProjectState;
use crate::session::Session;
use crate::toasts::Toast;
use crate::ui;
use crate::workspace::Workspace;

pub const PANEL_NAME: &str = "oxide.tarsia_editor";

fn current_doc_uri() -> Uri {
    Uri::from_str("file:///tarsia/current.ox").expect("valid uri")
}

/// What the files of the project tell: the functions of the game's Rust code
/// (`#[tarsia_fn]`) and the actors. They are read again after a few seconds, not
/// at every key: this runs while the user types.
fn add_project_files(schema: &mut WorldSchema, content: &std::path::Path) {
    use std::time::{Duration, Instant};
    thread_local! {
        static LAST: std::cell::RefCell<Option<(std::path::PathBuf, Instant, WorldSchema)>> = const { std::cell::RefCell::new(None) };
    }
    LAST.with_borrow_mut(|last| {
        let fresh = last.as_ref().is_some_and(|(of, at, _)| of == content && at.elapsed() < Duration::from_secs(5));
        if !fresh {
            let mut read = WorldSchema::with_oxide_builtins();
            if let Some(root) = content.parent() {
                read.add_rust_fns(root);
            }
            read.add_actors(content);
            *last = Some((content.to_owned(), Instant::now(), read));
        }
        if let Some((_, _, read)) = last {
            *schema = read.clone();
        }
    });
}

/// Builds the `WorldSchema` by combining the engine builtins, the project assets and the live schema via BRP.
fn build_world_schema(cx: &App) -> WorldSchema {
    let mut schema = WorldSchema::with_oxide_builtins();
    if let Some(open) = ProjectState::global(cx).read(cx).current.as_ref() {
        add_project_files(&mut schema, &open.content_dir());
    }
    let session = Session::global(cx).read(cx);
    for row in session.entities.iter() {
        if let Some(name) = &row.name {
            if !name.is_empty() && !schema.scene_entities.contains(name) {
                schema.scene_entities.push(name.clone());
            }
        }
    }
    for path in session.schema.component_paths() {
        let short = path.rsplit("::").next().unwrap_or(&path).to_string();
        schema.components.entry(short.clone()).or_insert_with(|| ComponentSchema {
            name: short,
            doc: Some(trf("Reflected Rust component: `{path}`", &[("path", &path)])),
            fields: Vec::new(),
            methods: Vec::new(),
            rust_source: None,
        });
        let (name, fields) = session.schema.fields_of(&path);
        let field = |(name, ty)| FieldSchema { name, ty: script_type(ty), doc: None, unit: None, range: None, cvar: None };
        let fields: Vec<FieldSchema> = fields.into_iter().map(field).collect();
        // Two components can have the same short name: the fields of either are good.
        let known = schema.rust_components.entry(name.clone());
        known.or_insert_with(|| ComponentSchema { name, doc: None, fields: Vec::new(), methods: Vec::new(), rust_source: None }).fields.extend(fields);
    }
    // Both lists come from the game, one after the other: with only one what is missing would be an error.
    if !session.actors.is_empty() && !schema.rust_components.is_empty() {
        add_game_actors(&mut schema, &session.actors);
    }
    schema
}

/// The game also knows the actors made in code, and those of the engine.
fn add_game_actors(schema: &mut WorldSchema, actors: &[oxide_protocol::actors::ActorEntry]) {
    for entry in actors {
        let source = entry.source.as_ref().map(|source| RustLocation { file: source.file.clone(), line: source.line });
        let doc = Some(entry.description.clone()).filter(|text| !text.is_empty());
        match schema.actors.iter_mut().find(|actor| actor.actor == entry.actor) {
            Some(known) => {
                known.doc = doc.or(known.doc.take());
                known.source = source.or(known.source.take());
            }
            None => schema.actors.push(ActorSchema { actor: entry.actor.clone(), doc, root: None, source }),
        }
    }
    schema.actors_known = ActorsKnown::All;
}

/// What the type of a field of a Rust component is for a script; unknown types are not checked.
fn script_type(path: Option<String>) -> oxide_tarsia::types::Type {
    use oxide_tarsia::types::Type;
    match path.as_deref() {
        Some("f32" | "f64") => Type::Float,
        Some("i8" | "i16" | "i32" | "i64" | "isize" | "u8" | "u16" | "u32" | "u64" | "usize") => Type::Int,
        Some("bool") => Type::Bool,
        Some("alloc::string::String") => Type::String,
        Some("glam::Vec2") => Type::Vec2,
        Some("glam::Vec3") => Type::Vec3,
        Some("glam::Quat") => Type::Quat,
        Some("bevy_color::color::Color" | "bevy_color::linear_rgba::LinearRgba" | "bevy_color::srgba::Srgba") => Type::Color,
        Some("core::time::Duration") => Type::Duration,
        _ => Type::Unknown,
    }
}

struct ProjectContext {
    project: TarsiaProject,
    file_id: FileId,
    imports: ImportedSymbols,
    use_diags: Vec<TarsiaDiagnostic>,
    schema: WorldSchema,
}

fn build_project_context(path: &str, src: &str, cx: &App) -> ProjectContext {
    let schema = build_world_schema(cx);
    let mut project = TarsiaProject::new();
    if let Some(open) = ProjectState::global(cx).read(cx).current.as_ref() {
        let _ = project.load_dir(&open.content_dir());
    }
    let file_id = project.add_or_update(path, src);
    let lx = oxide_tarsia::lexer::lex(file_id, src);
    let pr = oxide_tarsia::parser::parse(file_id, &lx);
    let (imports, use_diags) = project.resolve_imports_for(file_id, &pr.module.uses, &schema);
    ProjectContext {
        project,
        file_id,
        imports,
        use_diags,
        schema,
    }
}

fn span_to_lsp_range(lines: &LineIndex, span: Span) -> lsp_types::Range {
    let s = lines.line_col(span.start);
    let e = lines.line_col(span.end);
    lsp_types::Range::new(
        lsp_types::Position::new(s.line, s.col),
        lsp_types::Position::new(e.line, e.col),
    )
}

fn style_for_semantic(kind: SemanticKind) -> HighlightStyle {
    let color = |hex: u32| -> Option<Hsla> { Some(rgb(hex).into()) };
    match kind {
        SemanticKind::TemporalKeyword => HighlightStyle {
            color: color(0x56d4dd),
            font_weight: Some(FontWeight::SEMIBOLD),
            ..Default::default()
        },
        SemanticKind::Keyword => HighlightStyle {
            color: color(0xc792ea),
            font_weight: Some(FontWeight::MEDIUM),
            ..Default::default()
        },
        SemanticKind::Component | SemanticKind::Type => HighlightStyle {
            color: color(0xffcb6b),
            ..Default::default()
        },
        SemanticKind::Function | SemanticKind::Task => HighlightStyle {
            color: color(0x82aaff),
            ..Default::default()
        },
        SemanticKind::State => HighlightStyle {
            color: color(0xf78c6c),
            font_weight: Some(FontWeight::SEMIBOLD),
            ..Default::default()
        },
        SemanticKind::Field => HighlightStyle {
            color: color(0x89ddff),
            ..Default::default()
        },
        SemanticKind::Variable => HighlightStyle {
            color: color(0xeeffff),
            ..Default::default()
        },
        SemanticKind::Number | SemanticKind::UnitLiteral => HighlightStyle {
            color: color(0xf78c6c),
            ..Default::default()
        },
        SemanticKind::String => HighlightStyle {
            color: color(0xc3e88d),
            ..Default::default()
        },
        SemanticKind::DocComment => HighlightStyle {
            color: color(0x6a9955),
            font_style: Some(FontStyle::Italic),
            ..Default::default()
        },
        SemanticKind::Comment => HighlightStyle {
            color: color(0x676e95),
            font_style: Some(FontStyle::Italic),
            ..Default::default()
        },
        SemanticKind::Attribute => HighlightStyle {
            color: color(0xffcb6b),
            ..Default::default()
        },
        SemanticKind::Operator => HighlightStyle {
            color: color(0x89ddff),
            ..Default::default()
        },
    }
}

struct TarsiaHighlighter {
    tokens: Vec<SemanticToken>,
    schema: WorldSchema,
}

impl TarsiaHighlighter {
    fn new(schema: WorldSchema) -> Self {
        Self {
            tokens: Vec::new(),
            schema,
        }
    }
}

impl InputHighlighter for TarsiaHighlighter {
    fn language(&self) -> SharedString {
        "tarsia".into()
    }

    fn update(
        &mut self,
        _edit: Option<InputEdit>,
        text: &Rope,
        _folding: bool,
        _window: &mut Window,
        cx: &mut Context<EditorState>,
    ) {
        let src = text.to_string();
        self.schema = build_world_schema(cx);
        let analysis = IdeAnalysis::analyze(FileId(0), &src, &self.schema);
        self.tokens = analysis.semantic_tokens;
    }

    fn styles(
        &self,
        range: &Range<usize>,
        _resolver: &dyn HighlightStyleResolver,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        let mut runs = Vec::new();
        let mut cursor = range.start;

        for tok in &self.tokens {
            let s = tok.span.start as usize;
            let e = tok.span.end as usize;
            if e <= range.start {
                continue;
            }
            if s >= range.end {
                break;
            }
            let clamped_s = s.max(cursor).min(range.end);
            let clamped_e = e.min(range.end);
            if clamped_s > cursor {
                runs.push((cursor..clamped_s, HighlightStyle::default()));
            }
            if clamped_e > clamped_s {
                runs.push((clamped_s..clamped_e, style_for_semantic(tok.kind)));
                cursor = clamped_e;
            }
        }

        if cursor < range.end {
            runs.push((cursor..range.end, HighlightStyle::default()));
        }
        runs
    }

    fn fold_ranges(&self, _text: &Rope) -> Vec<FoldRange> {
        Vec::new()
    }
}

struct TarsiaCompletionProvider {
    path: String,
}

impl CompletionProvider for TarsiaCompletionProvider {
    fn completions(
        &self,
        text: &Rope,
        offset: usize,
        _trigger: CompletionContext,
        _window: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<CompletionResponse>> {
        let src = text.to_string();
        let ctx = build_project_context(&self.path, &src, cx);
        let analysis = IdeAnalysis::analyze_with_imports(ctx.file_id, &src, &ctx.schema, &ctx.imports);
        let clamped_off = offset.min(src.len());
        let word_start = src[..clamped_off]
            .rfind(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .map(|i| i + 1)
            .unwrap_or(0);
        let prefix = &src[word_start..clamped_off];
        let replace_range = span_to_lsp_range(
            &analysis.lines,
            Span::new(ctx.file_id, word_start as u32, clamped_off as u32),
        );

        let mut items: Vec<LspCompletionItem> = analysis
            .completions_at(offset as u32)
            .into_iter()
            .filter(|c| prefix.is_empty() || c.label.to_ascii_lowercase().contains(&prefix.to_ascii_lowercase()))
            .map(|c| {
                let kind = match c.kind {
                    CompletionKind::Keyword => CompletionItemKind::KEYWORD,
                    CompletionKind::Component | CompletionKind::Type => CompletionItemKind::CLASS,
                    CompletionKind::State => CompletionItemKind::ENUM_MEMBER,
                    CompletionKind::Field => CompletionItemKind::FIELD,
                    CompletionKind::Function | CompletionKind::Task => CompletionItemKind::FUNCTION,
                    CompletionKind::Event | CompletionKind::Request => CompletionItemKind::EVENT,
                    CompletionKind::Actor | CompletionKind::Entity => CompletionItemKind::MODULE,
                    CompletionKind::Variable => CompletionItemKind::VARIABLE,
                    CompletionKind::Attribute => CompletionItemKind::PROPERTY,
                };
                LspCompletionItem {
                    label: c.label.clone(),
                    kind: Some(kind),
                    detail: Some(c.detail),
                    filter_text: Some(c.label),
                    documentation: c.documentation.map(|d| {
                        Documentation::MarkupContent(MarkupContent {
                            kind: MarkupKind::Markdown,
                            value: d,
                        })
                    }),
                    text_edit: Some(CompletionTextEdit::Edit(LspTextEdit {
                        range: replace_range,
                        new_text: c.insert_text,
                    })),
                    ..Default::default()
                }
            })
            .collect();
        if !prefix.is_empty() {
            let p_low = prefix.to_ascii_lowercase();
            items.sort_by_key(|it| !it.label.to_ascii_lowercase().starts_with(&p_low));
        }
        Task::ready(Ok(CompletionResponse::Array(items)))
    }

    fn is_completion_trigger(&self, _offset: usize, new_text: &str, _cx: &mut App) -> bool {
        new_text == "."
            || new_text == "@"
            || new_text == " "
            || new_text.chars().any(|c| c.is_ascii_alphanumeric() || c == '_')
    }
}

struct TarsiaHoverProvider {
    path: String,
}

impl HoverProvider for TarsiaHoverProvider {
    fn hover(
        &self,
        text: &Rope,
        offset: usize,
        _window: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<Option<Hover>>> {
        let src = text.to_string();
        let ctx = build_project_context(&self.path, &src, cx);
        let analysis = IdeAnalysis::analyze_with_imports(ctx.file_id, &src, &ctx.schema, &ctx.imports);
        let Some(info) = analysis.hover_at(offset as u32) else {
            return Task::ready(Ok(None));
        };

        let mut md = format!("```tarsia\n{}\n```", info.title);
        if !info.type_sig.is_empty() && info.type_sig != "?" {
            md.push_str(&format!("\n\n**{}** `{}`", tr("Type:"), info.type_sig));
        }
        if let Some(doc) = info.documentation {
            md.push_str(&format!("\n\n{doc}"));
        }

        Task::ready(Ok(Some(Hover {
            contents: HoverContents::Markup(MarkupContent {
                kind: MarkupKind::Markdown,
                value: md,
            }),
            range: Some(span_to_lsp_range(&analysis.lines, info.span)),
        })))
    }
}

struct TarsiaDefinitionProvider {
    path: String,
}

impl DefinitionProvider for TarsiaDefinitionProvider {
    fn definitions(
        &self,
        text: &Rope,
        offset: usize,
        _window: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<Vec<LocationLink>>> {
        let src = text.to_string();
        let ctx = build_project_context(&self.path, &src, cx);
        let analysis = IdeAnalysis::analyze_with_imports(ctx.file_id, &src, &ctx.schema, &ctx.imports);

        let Some(target) = analysis.goto_definition(offset as u32) else {
            return Task::ready(Ok(Vec::new()));
        };

        let origin_selection_range = analysis
            .check
            .references
            .iter()
            .filter(|r| r.span.contains_inclusive(offset as u32))
            .min_by_key(|r| r.span.len())
            .map(|r| span_to_lsp_range(&analysis.lines, r.span));

        let (target_uri, target_range) = match target {
            ReferenceTarget::SameFile(span) => {
                (current_doc_uri(), span_to_lsp_range(&analysis.lines, span))
            }
            ReferenceTarget::ScriptFile { file, span } => {
                if let Some(target_file) = ctx.project.file(file) {
                    let encoded = target_file.path.replace(' ', "%20");
                    let lc = LineIndex::new(&target_file.source).line_col(span.start);
                    let uri = Uri::from_str(&format!("tarsia://asset/{encoded}"))
                        .unwrap_or_else(|_| current_doc_uri());
                    let pos = lsp_types::Position::new(lc.line, lc.col);
                    (uri, lsp_types::Range::new(pos, pos))
                } else {
                    (current_doc_uri(), lsp_types::Range::default())
                }
            }
            ReferenceTarget::Actor { actor, source } => {
                // The file, or the line of the code that makes it.
                let target = match source.filter(|_| !oxide_tarsia::actors::is_file(&actor)) {
                    Some(source) => format!("tarsia://source/{}:{}", source.file.replace('\\', "/"), source.line),
                    None => format!("tarsia://asset/{actor}"),
                };
                let uri = Uri::from_str(&target.replace(' ', "%20"))
                    .unwrap_or_else(|_| current_doc_uri());
                (uri, lsp_types::Range::default())
            }
            ReferenceTarget::RustComponent { name, member } => {
                let suffix = member.map(|m| format!("/{m}")).unwrap_or_default();
                let uri = Uri::from_str(&format!("tarsia://rust/{name}{suffix}"))
                    .unwrap_or_else(|_| current_doc_uri());
                (uri, lsp_types::Range::default())
            }
            ReferenceTarget::RustFn { name } => {
                let uri = Uri::from_str(&format!("tarsia://rust/{name}"))
                    .unwrap_or_else(|_| current_doc_uri());
                (uri, lsp_types::Range::default())
            }
        };

        Task::ready(Ok(vec![LocationLink {
            origin_selection_range,
            target_uri,
            target_range,
            target_selection_range: target_range,
        }]))
    }
}

struct TarsiaCodeActionProvider;

impl CodeActionProvider for TarsiaCodeActionProvider {
    fn id(&self) -> SharedString {
        "tarsia.quickfix".into()
    }

    fn code_actions(
        &self,
        state: Entity<EditorState>,
        range: Range<usize>,
        _window: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<Vec<CodeAction>>> {
        let src = state.read(cx).value().to_string();
        let schema = build_world_schema(cx);
        let analysis = IdeAnalysis::analyze(FileId(0), &src, &schema);
        let uri = current_doc_uri();

        let mut actions = Vec::new();
        for diag in &analysis.diagnostics {
            let ds = diag.span.start as usize;
            let de = diag.span.end as usize;
            if de < range.start || ds > range.end {
                continue;
            }
            for fix in &diag.fixes {
                let edits: Vec<LspTextEdit> = fix
                    .edits
                    .iter()
                    .map(|e| LspTextEdit {
                        range: span_to_lsp_range(&analysis.lines, e.span),
                        new_text: e.replacement.clone(),
                    })
                    .collect();
                let mut changes = std::collections::HashMap::new();
                changes.insert(uri.clone(), edits);
                actions.push(CodeAction {
                    title: fix.title.clone(),
                    kind: Some(CodeActionKind::QUICKFIX),
                    edit: Some(WorkspaceEdit {
                        changes: Some(changes),
                        ..Default::default()
                    }),
                    ..Default::default()
                });
            }
        }

        Task::ready(Ok(actions))
    }

    fn perform_code_action(
        &self,
        state: Entity<EditorState>,
        action: CodeAction,
        _push_to_history: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<()>> {
        if let Some(edit) = action.edit.and_then(|e| e.changes) {
            if let Some(text_edits) = edit.get(&current_doc_uri()) {
                state.update(cx, |editor, cx| {
                    let mut text = editor.value().to_string();
                    let lines = LineIndex::new(&text);
                    let mut byte_edits: Vec<(usize, usize, &str)> = text_edits
                        .iter()
                        .map(|te| {
                            let s = lines.offset(te.range.start.line, te.range.start.character) as usize;
                            let e = lines.offset(te.range.end.line, te.range.end.character) as usize;
                            (s, e, te.new_text.as_str())
                        })
                        .collect();
                    byte_edits.sort_by(|a, b| b.0.cmp(&a.0));
                    for (s, e, rep) in byte_edits {
                        if s <= e && e <= text.len() {
                            text.replace_range(s..e, rep);
                        }
                    }
                    editor.set_value(text, window, cx);
                });
            }
        }
        Task::ready(Ok(()))
    }
}

pub struct TarsiaEditorPanel {
    focus: FocusHandle,
    path: String,
    editor: Option<(Entity<EditorState>, Subscription)>,
    saved: String,
    diagnostics: Vec<TarsiaDiagnostic>,
    state_graphs: Vec<StateGraph>,
    lines: LineIndex,
    /// The graph of the patches of the file, shown instead of the text.
    graph: Option<Entity<PatchView>>,
    show_graph: bool,
    /// Text written by a graph edit, put in the text editor at the next draw.
    pending_text: Option<String>,
    /// A line to show in the text view at the next draw (1-based).
    pending_line: Option<u32>,
}

impl TarsiaEditorPanel {
    pub fn new(path: String, cx: &mut Context<Self>) -> Self {
        let state = ProjectState::global(cx);
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        crate::patch_doc::register_panel(&path, cx.entity().downgrade());
        // A file with a patch opens on its graph.
        let show_graph = crate::patch_doc::text(&path, cx).is_some_and(|text| crate::patch_doc::has_patch(&text));
        Self {
            focus: cx.focus_handle(),
            path,
            editor: None,
            saved: String::new(),
            diagnostics: Vec::new(),
            state_graphs: Vec::new(),
            lines: LineIndex::new(""),
            graph: None,
            show_graph,
            pending_text: None,
            pending_line: None,
        }
    }

    /// A graph edit (or an undo of one) changed the text.
    pub fn text_from_graph(&mut self, text: String, cx: &mut Context<Self>) {
        self.pending_text = Some(text);
        cx.notify();
    }

    /// The text view, at a line (1-based).
    pub fn show_text_at(&mut self, line: u32, cx: &mut Context<Self>) {
        self.show_graph = false;
        self.pending_line = Some(line);
        cx.notify();
    }

    pub fn shows_graph(&self) -> bool {
        self.show_graph
    }

    pub fn set_show_graph(&mut self, graph: bool, cx: &mut Context<Self>) {
        self.show_graph = graph;
        cx.notify();
    }

    /// The graph view, made with the text of the file the first time.
    pub fn graph_view(&mut self, cx: &mut Context<Self>) -> Entity<PatchView> {
        if let Some(graph) = &self.graph {
            return graph.clone();
        }
        let text = match &self.editor {
            Some((editor, _)) => editor.read(cx).value().to_string(),
            None => crate::patch_doc::text(&self.path, cx).unwrap_or_default(),
        };
        let path = self.path.clone();
        let graph = cx.new(|cx| PatchView::new(path, text, cx));
        self.graph = Some(graph.clone());
        graph
    }

    /// Puts the text written by the graph in the text editor, and a pending
    /// line under the cursor.
    fn apply_pending(&mut self, editor: &Entity<EditorState>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = self.pending_text.take() {
            if editor.read(cx).value().to_string() != text {
                editor.update(cx, |ed, cx| ed.set_value(text.clone(), window, cx));
            }
            self.refresh_analysis(&editor.clone(), &text, cx);
            if let Some(graph) = &self.graph {
                graph.update(cx, |graph, cx| graph.set_text(text, cx));
            }
        }
        if let Some(line) = self.pending_line.take() {
            editor.update(cx, |ed, cx| ed.set_cursor_position(Position::new(line.saturating_sub(1), 0), window, cx));
        }
    }

    fn ensure_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<EditorState> {
        if let Some((editor, _)) = &self.editor {
            return editor.clone();
        }

        let source = ProjectState::global(cx)
            .read(cx)
            .current
            .as_ref()
            .map(|open| open.content_dir().join(&self.path));
        self.saved = source
            .as_ref()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .unwrap_or_default();

        let text = crate::panels::asset_document::draft_or(&self.path, &self.saved);
        let schema = build_world_schema(cx);

        let editor = cx.new(|cx| {
            let mut state = EditorState::new(window, cx)
                .language("tarsia")
                .default_value(text.clone());
            let schema_for_hl = schema.clone();
            state.set_highlighter_factory(
                Rc::new(move |lang| {
                    if lang == "tarsia" {
                        Some(Box::new(TarsiaHighlighter::new(schema_for_hl.clone())))
                    } else {
                        None
                    }
                }),
                cx,
            );
            let lsp = state.lsp_mut();
            lsp.completion_provider = Some(Rc::new(TarsiaCompletionProvider {
                path: self.path.clone(),
            }));
            lsp.hover_provider = Some(Rc::new(TarsiaHoverProvider {
                path: self.path.clone(),
            }));
            lsp.definition_provider = Some(Rc::new(TarsiaDefinitionProvider {
                path: self.path.clone(),
            }));
            lsp.code_action_providers.push(Rc::new(TarsiaCodeActionProvider));
            lsp.show_document = Some(Rc::new(|params: &ShowDocumentParams, _window, cx| {
                let uri = params.uri.as_str();
                if let Some(asset_path) = uri.strip_prefix("tarsia://asset/") {
                    let decoded = asset_path.replace("%20", " ");
                    ProjectState::global(cx).update(cx, |state, cx| {
                        state.selected = Some(decoded.clone());
                        cx.notify();
                    });
                    if decoded.ends_with(".ox") {
                        Workspace::global(cx).update(cx, |ws, cx| {
                            ws.open_asset_document(decoded, cx);
                        });
                    } else if oxide_tarsia::actors::is_file(&decoded) {
                        crate::asset_actions::open_asset(&decoded, cx);
                    }
                    return true;
                }
                if let Some(place) = uri.strip_prefix("tarsia://source/") {
                    let place = place.replace("%20", " ");
                    Toast::info(trf("This actor is made in code: {place}", &[("place", &place)])).show(cx);
                    return true;
                }
                if let Some(rust_target) = uri.strip_prefix("tarsia://rust/") {
                    let label = rust_target.replace('/', ".");
                    Toast::info(trf("Engine Rust symbol: {label}", &[("label", &label)])).show(cx);
                    return true;
                }
                false
            }));
            state
        });

        self.refresh_analysis(&editor, &text, cx);

        let path = self.path.clone();
        let subscription = cx.subscribe(&editor, move |this, editor, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                let text = editor.read(cx).value().to_string();
                if text == this.saved {
                    discard_draft(&path);
                } else {
                    set_draft(&path, text.clone());
                }
                this.refresh_analysis(&editor, &text, cx);
                if let Some(graph) = &this.graph {
                    graph.update(cx, |graph, cx| graph.set_text(text, cx));
                }
                Workspace::global(cx).update(cx, |_, cx| cx.notify());
                cx.notify();
            }
        });

        self.editor = Some((editor.clone(), subscription));
        editor
    }

    fn refresh_analysis(&mut self, editor: &Entity<EditorState>, text: &str, cx: &mut Context<Self>) {
        let ctx = build_project_context(&self.path, text, cx);
        let analysis = IdeAnalysis::analyze_with_imports(ctx.file_id, text, &ctx.schema, &ctx.imports);
        self.state_graphs = analysis.state_graphs();
        self.lines = analysis.lines;
        let mut all_diags = ctx.use_diags;
        all_diags.extend(analysis.diagnostics);
        self.diagnostics = all_diags;

        let diags: Vec<EditorDiagnostic> = self
            .diagnostics
            .iter()
            .map(|d| {
                let s = self.lines.line_col(d.span.start);
                let e = self.lines.line_col(d.span.end);
                let sev = match d.severity {
                    Severity::Error => DiagnosticSeverity::Error,
                    Severity::Warning => DiagnosticSeverity::Warning,
                    Severity::Insight => DiagnosticSeverity::Info,
                    Severity::Hint => DiagnosticSeverity::Hint,
                };
                let mut msg = d.message.clone();
                if let Some(help) = &d.help {
                    msg.push('\n');
                    msg.push_str(&trf("Hint: {help}", &[("help", help)]));
                }
                EditorDiagnostic::new(Position::new(s.line, s.col)..Position::new(e.line, e.col), msg)
                    .with_severity(sev)
                    .with_code(d.code)
                    .with_source("tarsia")
            })
            .collect();

        editor.update(cx, |ed, cx| {
            let rope = ed.text().clone();
            if let Some(set) = ed.diagnostics_mut() {
                set.reset(&rope);
                set.extend(diags);
            }
            cx.notify();
        });
    }

    fn jump_to_span(&mut self, span: Span, window: &mut Window, cx: &mut Context<Self>) {
        let lc = self.lines.line_col(span.start);
        if let Some((editor, _)) = &self.editor {
            editor.update(cx, |ed, cx| {
                ed.set_cursor_position(Position::new(lc.line, lc.col), window, cx);
            });
        }
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let dirty_text = crate::panels::asset_document::draft_text(&self.path);
        match save_draft(&self.path, cx) {
            Ok(()) => {
                if let Some(t) = dirty_text {
                    self.saved = t;
                }
                let script_path = self.path.clone();
                let source_text = self.saved.clone();
                Session::global(cx).update(cx, |session, cx| {
                    if session.state.is_connected() {
                        session.run_brp(
                            "Hot-reload Tarsia",
                            cx,
                            move |client| {
                                client.call(
                                    "oxide.tarsia.reload",
                                    Some(serde_json::json!({
                                        "script": script_path,
                                        "source": source_text,
                                    })),
                                )
                            },
                            |this, _, cx| {
                                this.log.editor(crate::log::Level::Info, tr("Tarsia: hot reload applied to the game"));
                                cx.notify();
                            },
                        );
                    }
                });
            }
            Err(err) => {
                let msg = format!("{err:#}");
                Session::global(cx).update(cx, |session, cx| {
                    session.log.editor(
                        crate::log::Level::Error,
                        trf("Cannot save {path}: {error}", &[("path", &self.path), ("error", &msg)]),
                    );
                    cx.notify();
                });
                Toast::error(trf("Cannot save {path}", &[("path", &self.path)]))
                    .text(msg)
                    .show(cx);
            }
        }
        Workspace::global(cx).update(cx, |_, cx| cx.notify());
        cx.notify();
    }

    fn rewind_1s(&mut self, cx: &mut Context<Self>) {
        Session::global(cx).update(cx, |session, cx| {
            if session.state.is_connected() {
                session.run_brp(
                    "Time-Travel Tarsia",
                    cx,
                    move |client| {
                        client.call("oxide.tarsia.rewind", Some(serde_json::json!({ "ticks": 60 })))
                    },
                    |this, _, cx| {
                        this.log.editor(crate::log::Level::Info, tr("Tarsia: rewound 60 ticks"));
                        cx.notify();
                    },
                );
            } else {
                Toast::info(tr("Start the game to use Time-Travel Rewind")).show(cx);
            }
        });
    }

    fn revert(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        discard_draft(&self.path);
        let saved = self.saved.clone();
        if let Some((editor, _)) = &self.editor {
            editor.update(cx, |ed, cx| ed.set_value(saved.clone(), window, cx));
            self.refresh_analysis(&editor.clone(), &saved, cx);
        }
        if let Some(graph) = &self.graph {
            graph.update(cx, |graph, cx| graph.set_text(saved, cx));
        }
        Workspace::global(cx).update(cx, |_, cx| cx.notify());
        cx.notify();
    }
}

impl EventEmitter<PanelEvent> for TarsiaEditorPanel {}

impl Focusable for TarsiaEditorPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl gpui_component::dock::Panel for TarsiaEditorPanel {
    fn tab_name(&self, _: &App) -> Option<SharedString> {
        Some("Tarsia".into())
    }

    fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        "Tarsia"
    }

    fn inner_padding(&self, _: &App) -> bool {
        false
    }
}

impl BasePanel for TarsiaEditorPanel {
    fn panel_name(&self) -> &'static str {
        PANEL_NAME
    }

    fn closable(&self, _: &App) -> bool {
        false
    }
}

impl Render for TarsiaEditorPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let editor = self.ensure_editor(window, cx);
        self.apply_pending(&editor, window, cx);
        let dirty = is_dirty(&self.path);
        let graph_view = self.show_graph.then(|| self.graph_view(cx));
        let patches = graph_view.as_ref().map(|g| (g.read(cx).patch_names(), g.read(cx).current_patch())).unwrap_or_default();

        let err_count = self.diagnostics.iter().filter(|d| d.severity == Severity::Error).count();
        let warn_count = self.diagnostics.iter().filter(|d| d.severity == Severity::Warning).count();
        let insight_count = self.diagnostics.iter().filter(|d| d.severity == Severity::Insight).count();

        let toolbar = div()
            .flex()
            .items_center()
            .justify_between()
            .px_3()
            .py_1p5()
            .bg(rgb(ui::HEADER_BG))
            .border_b_1()
            .border_color(rgb(ui::BORDER))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(ui::tool_button("tarsia-save", tr("Save"), dirty, cx.listener(|this, _, _, cx| this.save(cx))))
                    .child(ui::tool_button(
                        "tarsia-revert",
                        tr("Revert"),
                        dirty,
                        cx.listener(|this, _, window, cx| this.revert(window, cx)),
                    ))
                    .child(ui::tool_button(
                        "tarsia-rewind",
                        "Rewind -1s",
                        Session::global(cx).read(cx).state.is_connected(),
                        cx.listener(|this, _, _, cx| this.rewind_1s(cx)),
                    ))
                    .child(
                        ui::icon_button("tarsia-view-graph", "patch-graph", Some(tr("Graph")), self.show_graph, cx.listener(|this, _, window, cx| {
                            this.set_show_graph(true, cx);
                            let graph = this.graph_view(cx);
                            graph.read(cx).focus_handle().focus(window, cx);
                        }))
                        .tooltip(ui::tooltip(tr("Show the patch as a node graph (Ctrl+Shift+G)"))),
                    )
                    .child(
                        ui::icon_button("tarsia-view-text", "code", Some(tr("Text")), !self.show_graph, cx.listener(|this, _, _, cx| this.set_show_graph(false, cx)))
                            .tooltip(ui::tooltip(tr("Show the code (Ctrl+Shift+G)"))),
                    )
                    .children(patches.0.iter().filter(|_| patches.0.len() > 1).map(|name| {
                        let picked = patches.1.as_ref() == Some(name);
                        let name = name.clone();
                        ui::tool_button(SharedString::from(format!("tarsia-patch-{name}")), name.clone(), picked, cx.listener(move |this, _, _, cx| {
                            if let Some(graph) = &this.graph {
                                graph.update(cx, |graph, cx| graph.show_patch(&name, cx));
                            }
                        }))
                        .tooltip(ui::tooltip(tr("Show this patch")))
                    }))
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(ui::TEXT_DIM))
                            .child(self.path.clone()),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .text_size(px(11.))
                    .child(
                        div()
                            .text_color(rgb(if err_count > 0 { 0xf47067 } else { ui::TEXT_DIM }))
                            .child(trf("{count} errors", &[("count", &err_count)])),
                    )
                    .child(
                        div()
                            .text_color(rgb(if warn_count > 0 { 0xffcb6b } else { ui::TEXT_DIM }))
                            .child(trf("{count} warnings", &[("count", &warn_count)])),
                    )
                    .child(
                        div()
                            .text_color(rgb(if insight_count > 0 { 0x56d4dd } else { ui::TEXT_DIM }))
                            .child(trf("{count} insights", &[("count", &insight_count)])),
                    ),
            );

        let mut graph_list = div()
            .w(px(230.))
            .h_full()
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .bg(rgb(ui::PANEL_BG))
            .border_l_1()
            .border_color(rgb(ui::BORDER))
            .overflow_y_scrollbar()
            .child(
                div()
                    .text_size(px(11.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(ui::TEXT_DIM))
                    .child(tr("STATES & TRANSITIONS")),
            );

        for g in &self.state_graphs {
            graph_list = graph_list.child(
                div()
                    .text_size(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(0xffcb6b))
                    .child(g.owner.clone()),
            );
            for node in &g.nodes {
                let span = node.span;
                let label = if node.is_initial {
                    format!("● {} (initial)", node.name)
                } else {
                    format!("○ {}", node.name)
                };
                graph_list = graph_list.child(
                    div()
                        .id(SharedString::from(format!("tarsia-state-{}-{}", g.owner, node.name)))
                        .px_2()
                        .py_1()
                        .rounded(px(4.))
                        .cursor_pointer()
                        .hover(|s| s.bg(rgb(ui::ROW_HOVER)))
                        .text_size(px(12.))
                        .text_color(rgb(0xf78c6c))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.jump_to_span(span, window, cx);
                        }))
                        .child(label),
                );
            }
            for edge in &g.edges {
                let span = edge.span;
                let tag = edge.label.as_deref().unwrap_or("become");
                graph_list = graph_list.child(
                    div()
                        .id(SharedString::from(format!(
                            "tarsia-edge-{}-{}-{}",
                            edge.from, edge.to, edge.span.start
                        )))
                        .pl_4()
                        .py_0p5()
                        .cursor_pointer()
                        .hover(|s| s.bg(rgb(ui::ROW_HOVER)))
                        .text_size(px(11.))
                        .text_color(rgb(ui::TEXT_DIM))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.jump_to_span(span, window, cx);
                        }))
                        .child(format!("{} --[{tag}]--> {}", edge.from, edge.to)),
                );
            }
        }

        let mut diag_panel = div()
            .max_h(px(130.))
            .flex()
            .flex_col()
            .gap_1()
            .px_3()
            .py_1p5()
            .bg(rgb(ui::HEADER_BG))
            .border_t_1()
            .border_color(rgb(ui::BORDER))
            .overflow_y_scrollbar();

        for (idx, d) in self.diagnostics.iter().enumerate() {
            let lc = self.lines.line_col(d.span.start);
            let span = d.span;
            let color = match d.severity {
                Severity::Error => 0xf47067,
                Severity::Warning => 0xffcb6b,
                Severity::Insight => 0x56d4dd,
                Severity::Hint => ui::TEXT_DIM,
            };
            diag_panel = diag_panel.child(
                div()
                    .id(SharedString::from(format!("tarsia-diag-{idx}")))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_1p5()
                    .py_0p5()
                    .rounded(px(3.))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(ui::ROW_HOVER)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.jump_to_span(span, window, cx);
                    }))
                    .child(
                        div()
                            .text_size(px(11.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(color))
                            .child(format!("[{}] {}:{}", d.code, lc.line + 1, lc.col + 1)),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(ui::TEXT))
                            .child(d.message.clone()),
                    ),
            );
        }

        let mut root = div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(ui::PANEL_BG))
            .on_action(cx.listener(|this, _: &crate::actions::SaveScene, _, cx| {
                this.save(cx);
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.modifiers.control && event.keystroke.key == "s" {
                    this.save(cx);
                    return;
                }
                if event.keystroke.modifiers.control && event.keystroke.modifiers.shift && event.keystroke.key == "g" {
                    let graph = !this.show_graph;
                    this.set_show_graph(graph, cx);
                    if graph {
                        let view = this.graph_view(cx);
                        view.read(cx).focus_handle().focus(window, cx);
                    }
                    return;
                }
                if event.keystroke.key == "tab" && !event.keystroke.modifiers.shift {
                    if let Some((ed, _)) = &this.editor {
                        if ed.read(cx).completion_menu_state().open {
                            window.dispatch_action(
                                Box::new(gpui_component::input::Enter {
                                    secondary: false,
                                    shift: false,
                                }),
                                cx,
                            );
                        }
                    }
                }
            }))
            .child(toolbar)
            .child(match graph_view {
                Some(graph) => div().flex_1().min_h_0().flex().child(graph),
                None => div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_row()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .child(Editor::new(&editor).h_full().bordered(false).appearance(false)),
                    )
                    .child(graph_list),
            });

        if !self.diagnostics.is_empty() {
            root = root.child(diag_panel);
        }

        root
    }
}
