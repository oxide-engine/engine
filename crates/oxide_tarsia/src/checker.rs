//! Type-checker, risoluzione simboli, inferenza accessi ECS e insight di gameplay per Tarsia.

use std::collections::{HashMap, HashSet};

use crate::ast::*;
use crate::diagnostic::{Diagnostic, QuickFix, TextEdit};
use crate::span::{FileId, Span};
use crate::types::{FnParamSchema, FnSchema, Type, WorldSchema};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SymbolKind {
    Component,
    System,
    Interface,
    Struct,
    Enum,
    Event,
    Request,
    State,
    Field,
    Fn,
    Task,
    Local,
    Param,
    RustComponent,
    RustFn,
    Prefab,
}

#[derive(Debug, Clone)]
pub enum ReferenceTarget {
    SameFile(Span),
    ScriptFile { file: FileId, span: Span },
    RustComponent { name: String, member: Option<String> },
    RustFn { name: String },
    Prefab { name: String, asset_path: String },
}

#[derive(Debug, Clone)]
pub struct ResolvedReference {
    pub span: Span,
    pub ty: Type,
    pub kind: SymbolKind,
    pub title: String,
    pub doc: Option<String>,
    pub target: Option<ReferenceTarget>,
}

#[derive(Debug, Clone, Default)]
pub struct AccessSummary {
    pub reads: HashSet<String>,
    pub writes: HashSet<String>,
    pub suspension_points: u32,
}

#[derive(Debug, Clone)]
pub struct LocalSymbol {
    pub name: String,
    pub ty: Type,
    pub is_mut: bool,
    pub def_span: Span,
    pub kind: SymbolKind,
    pub used: bool,
}

#[derive(Debug, Clone, Default)]
pub struct FieldMeta {
    pub unit: Option<String>,
    pub range: Option<(f32, f32)>,
    pub cvar: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ComponentInfo {
    pub name: String,
    pub span: Span,
    pub doc: Option<String>,
    pub requires: Vec<String>,
    pub fields: HashMap<String, (Type, Span, Option<String>, bool)>,
    pub field_meta: HashMap<String, FieldMeta>,
    pub states: HashMap<String, (Vec<(String, Type)>, Span, Option<String>, bool)>,
    pub methods: HashMap<String, FnSchema>,
}

pub struct CheckResult {
    pub diagnostics: Vec<Diagnostic>,
    pub references: Vec<ResolvedReference>,
    pub expr_types: Vec<(Span, Type)>,
    pub components: HashMap<String, ComponentInfo>,
    pub systems: HashMap<String, ComponentInfo>,
    pub functions: HashMap<String, FnSchema>,
    pub events: HashMap<String, Vec<(String, Type)>>,
    pub requests: HashMap<String, (Vec<(String, Type)>, Type)>,
    pub accesses: HashMap<String, AccessSummary>,
}

#[derive(Debug, Clone, Default)]
pub struct ImportedSymbols {
    pub functions: HashMap<String, (FnSchema, Span)>,
    pub components: HashMap<String, ComponentInfo>,
    pub events: HashMap<String, (Vec<(String, Type)>, Span)>,
    pub requests: HashMap<String, (Vec<(String, Type)>, Type, Span)>,
    pub prefabs: HashSet<String>,
}

pub fn check_module(module: &Module, schema: &WorldSchema) -> CheckResult {
    check_module_with_imports(module, schema, &ImportedSymbols::default())
}

pub fn check_module_with_imports(
    module: &Module,
    schema: &WorldSchema,
    imports: &ImportedSymbols,
) -> CheckResult {
    let mut checker = Checker {
        file: module.file,
        schema,
        imports,
        diagnostics: Vec::new(),
        references: Vec::new(),
        expr_types: Vec::new(),
        components: HashMap::new(),
        systems: HashMap::new(),
        functions: HashMap::new(),
        fn_spans: HashMap::new(),
        events: HashMap::new(),
        requests: HashMap::new(),
        accesses: HashMap::new(),
        task_calls: HashMap::new(),
    };

    checker.collect_top_level(module);
    checker.check_items(module);
    checker.check_task_cycles();
    checker.check_module_insights(module);

    CheckResult {
        diagnostics: checker.diagnostics,
        references: checker.references,
        expr_types: checker.expr_types,
        components: checker.components,
        systems: checker.systems,
        functions: checker.functions,
        events: checker.events,
        requests: checker.requests,
        accesses: checker.accesses,
    }
}

struct Checker<'a> {
    file: FileId,
    schema: &'a WorldSchema,
    imports: &'a ImportedSymbols,
    diagnostics: Vec<Diagnostic>,
    references: Vec<ResolvedReference>,
    expr_types: Vec<(Span, Type)>,
    components: HashMap<String, ComponentInfo>,
    systems: HashMap<String, ComponentInfo>,
    functions: HashMap<String, FnSchema>,
    fn_spans: HashMap<String, Span>,
    events: HashMap<String, Vec<(String, Type)>>,
    requests: HashMap<String, (Vec<(String, Type)>, Type)>,
    accesses: HashMap<String, AccessSummary>,
    task_calls: HashMap<String, Vec<(String, Span)>>,
}

struct BodyCtx {
    owner_name: String,
    _is_system: bool,
    is_async: bool,
    in_loop: bool,
    saw_yield_in_loop: bool,
    requires: HashSet<String>,
    states: HashMap<String, (Vec<(String, Type)>, Span, Option<String>, bool)>,
    scopes: Vec<HashMap<String, LocalSymbol>>,
    suspension_points: u32,
    reads: HashSet<String>,
    writes: HashSet<String>,
    called_tasks: Vec<(String, Span)>,
}

impl BodyCtx {
    fn push_scope(&mut self) {
        self.scopes.push(HashMap::new());
    }

    fn pop_scope(&mut self, diagnostics: &mut Vec<Diagnostic>) {
        if let Some(scope) = self.scopes.pop() {
            for (_, sym) in scope {
                if !sym.used && !sym.name.starts_with('_') && sym.kind == SymbolKind::Local {
                    diagnostics.push(
                        Diagnostic::warning(
                            "T0301",
                            format!("Variabile `{}` mai usata", sym.name),
                            sym.def_span,
                        )
                        .with_help("Rimuovila o rinominala con `_` iniziale"),
                    );
                }
            }
        }
    }

    fn insert_local(&mut self, sym: LocalSymbol) {
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(sym.name.clone(), sym);
        }
    }

    fn lookup_local(&mut self, name: &str) -> Option<&mut LocalSymbol> {
        for scope in self.scopes.iter_mut().rev() {
            if let Some(sym) = scope.get_mut(name) {
                sym.used = true;
                return Some(sym);
            }
        }
        None
    }
}

impl<'a> Checker<'a> {
    fn resolve_type_expr(&mut self, te: &TypeExpr) -> Type {
        match te {
            TypeExpr::Named { name, generics, .. } => match name.name.as_str() {
                "bool" => Type::Bool,
                "int" => Type::Int,
                "float" => Type::Float,
                "string" => Type::String,
                "vec2" => Type::Vec2,
                "vec3" => Type::Vec3,
                "vec4" => Type::Vec4,
                "quat" => Type::Quat,
                "color" => Type::Color,
                "Duration" => Type::Duration,
                "Angle" => Type::Angle,
                "entity" => Type::Entity(vec![]),
                "asset" => {
                    let inner = generics
                        .first()
                        .map(|g| self.resolve_type_expr(g).to_string())
                        .unwrap_or_else(|| "Any".into());
                    Type::Asset(inner)
                }
                "prefab" => {
                    let inner = generics
                        .first()
                        .map(|g| self.resolve_type_expr(g).to_string())
                        .unwrap_or_else(|| "Any".into());
                    Type::Prefab(inner)
                }
                other => Type::Named(other.to_string()),
            },
            TypeExpr::Optional { inner, .. } => {
                Type::Optional(Box::new(self.resolve_type_expr(inner)))
            }
            TypeExpr::List { inner, .. } => Type::List(Box::new(self.resolve_type_expr(inner))),
            TypeExpr::Map { key, value, .. } => Type::Map(
                Box::new(self.resolve_type_expr(key)),
                Box::new(self.resolve_type_expr(value)),
            ),
            TypeExpr::Error(_) => Type::Unknown,
        }
    }

    fn collect_top_level(&mut self, module: &Module) {
        for item in &module.items {
            match item {
                Item::Event(ev) => {
                    let params = ev
                        .params
                        .iter()
                        .map(|p| (p.name.name.clone(), self.resolve_type_expr(&p.ty)))
                        .collect();
                    self.events.insert(ev.name.name.clone(), params);
                }
                Item::Request(req) => {
                    let params = req
                        .params
                        .iter()
                        .map(|p| (p.name.name.clone(), self.resolve_type_expr(&p.ty)))
                        .collect();
                    let ret = self.resolve_type_expr(&req.ret_ty);
                    self.requests.insert(req.name.name.clone(), (params, ret));
                }
                Item::Interface(iface) => {
                    for sub in &iface.items {
                        match sub {
                            InterfaceItem::Event(ev) => {
                                let params = ev
                                    .params
                                    .iter()
                                    .map(|p| (p.name.name.clone(), self.resolve_type_expr(&p.ty)))
                                    .collect();
                                self.events.insert(ev.name.name.clone(), params);
                            }
                            InterfaceItem::Request(req) => {
                                let params = req
                                    .params
                                    .iter()
                                    .map(|p| (p.name.name.clone(), self.resolve_type_expr(&p.ty)))
                                    .collect();
                                let ret = self.resolve_type_expr(&req.ret_ty);
                                self.requests.insert(req.name.name.clone(), (params, ret));
                            }
                        }
                    }
                }
                Item::Fn(f) => {
                    let schema = self.fn_to_schema(f);
                    self.functions.insert(f.name.name.clone(), schema);
                    self.fn_spans.insert(f.name.name.clone(), f.name.span);
                }
                Item::Task(t) => {
                    let schema = self.task_to_schema(t);
                    self.functions.insert(t.name.name.clone(), schema);
                    self.fn_spans.insert(t.name.name.clone(), t.name.span);
                }
                Item::Component(c) => {
                    let info = self.collect_component_info(
                        &c.name.name,
                        c.span,
                        c.doc.clone(),
                        &c.requires,
                        &c.members,
                    );
                    self.components.insert(c.name.name.clone(), info);
                }
                Item::System(s) => {
                    let info = self.collect_component_info(
                        &s.name.name,
                        s.span,
                        s.doc.clone(),
                        &[],
                        &s.members,
                    );
                    self.systems.insert(s.name.name.clone(), info);
                }
                Item::Patch(p) => {
                    let info = self.collect_component_info(
                        &p.name.name,
                        p.span,
                        p.doc.clone(),
                        &[],
                        &p.members,
                    );
                    self.systems.insert(p.name.name.clone(), info);
                }
                Item::Struct(_) | Item::Enum(_) | Item::Error(_) => {}
            }
        }
    }

    fn fn_to_schema(&mut self, f: &FnDecl) -> FnSchema {
        FnSchema {
            name: f.name.name.clone(),
            params: f
                .params
                .iter()
                .map(|p| FnParamSchema {
                    name: p.name.name.clone(),
                    ty: self.resolve_type_expr(&p.ty),
                })
                .collect(),
            ret: f
                .ret_ty
                .as_ref()
                .map(|t| self.resolve_type_expr(t))
                .unwrap_or(Type::Void),
            is_task: false,
            doc: f.doc.clone(),
            rust_source: None,
        }
    }

    fn task_to_schema(&mut self, t: &TaskDecl) -> FnSchema {
        FnSchema {
            name: t.name.name.clone(),
            params: t
                .params
                .iter()
                .map(|p| FnParamSchema {
                    name: p.name.name.clone(),
                    ty: self.resolve_type_expr(&p.ty),
                })
                .collect(),
            ret: t
                .ret_ty
                .as_ref()
                .map(|ty| self.resolve_type_expr(ty))
                .unwrap_or(Type::Void),
            is_task: true,
            doc: t.doc.clone(),
            rust_source: None,
        }
    }

    fn collect_component_info(
        &mut self,
        name: &str,
        span: Span,
        doc: Option<String>,
        requires: &[Ident],
        members: &[Member],
    ) -> ComponentInfo {
        let mut fields = HashMap::new();
        let mut field_meta = HashMap::new();
        let mut states = HashMap::new();
        let mut methods = HashMap::new();

        for m in members {
            match m {
                Member::Field(f) => {
                    let ty = self.resolve_type_expr(&f.ty);
                    let meta = self.extract_field_meta(f, &ty);
                    field_meta.insert(f.name.name.clone(), meta);
                    fields.insert(f.name.name.clone(), (ty, f.name.span, f.doc.clone(), f.is_private));
                }
                Member::State(st) => {
                    let params = st
                        .params
                        .iter()
                        .map(|p| (p.name.name.clone(), self.resolve_type_expr(&p.ty)))
                        .collect();
                    states.insert(
                        st.name.name.clone(),
                        (params, st.name.span, st.doc.clone(), st.is_initial),
                    );
                }
                Member::Fn(f) => {
                    methods.insert(f.name.name.clone(), self.fn_to_schema(f));
                }
                Member::Task(t) => {
                    methods.insert(t.name.name.clone(), self.task_to_schema(t));
                }
                Member::Handler(_) | Member::Signal(_) | Member::Bind(_) | Member::Error(_) => {}
            }
        }

        ComponentInfo {
            name: name.to_string(),
            span,
            doc,
            requires: requires.iter().map(|r| r.name.clone()).collect(),
            fields,
            field_meta,
            states,
            methods,
        }
    }

    fn extract_field_meta(&mut self, f: &FieldDecl, ty: &Type) -> FieldMeta {
        let (unit, range, cvar) = crate::ast::extract_field_attrs(&f.attrs);
        for attr in &f.attrs {
            if attr.name.name == "cvar" {
                let valid_name = matches!(attr.args.first(), Some(Expr::String(s, _)) if !s.trim().is_empty());
                if !valid_name {
                    self.diagnostics.push(Diagnostic::error(
                        "T0270",
                        "`@cvar(\"nome.variabile\")` richiede una stringa non vuota come nome console variable",
                        attr.span,
                    ));
                } else if !matches!(
                    ty,
                    Type::Bool | Type::Int | Type::Float | Type::Duration | Type::Angle | Type::String
                ) {
                    self.diagnostics.push(Diagnostic::error(
                        "T0271",
                        format!("`@cvar` supporta solo campi scalari o stringhe (`bool`, `int`, `float`, `duration`, `angle`, `string`), trovato `{ty}`"),
                        attr.span,
                    ));
                }
            }
        }
        FieldMeta { unit, range, cvar }
    }

    fn check_items(&mut self, module: &Module) {
        for item in &module.items {
            match item {
                Item::Component(c) => {
                    for req in &c.requires {
                        if !self.schema.components.contains_key(&req.name)
                            && !self.components.contains_key(&req.name)
                        {
                            self.diagnostics.push(Diagnostic::error(
                                "T0201",
                                format!("Componente richiesto `{}` non trovato", req.name),
                                req.span,
                            ));
                        } else {
                            self.record_component_ref(req);
                        }
                    }
                    let info = self.components.get(&c.name.name).cloned();
                    if let Some(info) = info {
                        self.check_members(&c.name.name, false, &info, &c.members);
                    }
                }
                Item::System(s) => {
                    let info = self.systems.get(&s.name.name).cloned();
                    if let Some(info) = info {
                        self.check_members(&s.name.name, true, &info, &s.members);
                    }
                }
                Item::Patch(p) => {
                    let info = self.systems.get(&p.name.name).cloned();
                    if let Some(mut info) = info {
                        let mut summary = AccessSummary::default();
                        for m in &p.members {
                            if let Member::Signal(sig) = m {
                                let mut ctx = self.new_ctx(&p.name.name, true, false, &info);
                                let actual = self.check_expr(&mut ctx, &sig.expr);
                                let bound = sig
                                    .ty
                                    .as_ref()
                                    .map(|te| self.resolve_type_expr(te))
                                    .unwrap_or(actual);
                                info.fields.insert(
                                    sig.name.name.clone(),
                                    (bound, sig.name.span, sig.doc.clone(), false),
                                );
                                summary.reads.extend(ctx.reads);
                            }
                        }
                        self.check_members(&p.name.name, true, &info, &p.members);
                        if let Some(existing) = self.accesses.get_mut(&p.name.name) {
                            existing.reads.extend(summary.reads);
                        }
                        // Purity of `signal`/`bind`, supported inputs and destinations.
                        let (_, live_diagnostics) = crate::live::compile_patch(p);
                        self.diagnostics.extend(live_diagnostics);
                        for attr in &p.attrs {
                            if attr.name.name != "persistent" {
                                self.diagnostics.push(Diagnostic::warning(
                                    "T0283",
                                    format!("Unknown patch attribute `@{}` (only `@persistent` exists)", attr.name.name),
                                    attr.span,
                                ));
                            }
                        }
                    }
                }
                Item::Fn(f) => {
                    let mut ctx = BodyCtx {
                        owner_name: f.name.name.clone(),
                        _is_system: false,
                        is_async: false,
                        in_loop: false,
                        saw_yield_in_loop: false,
                        requires: f.requires.iter().map(|r| r.name.clone()).collect(),
                        states: HashMap::new(),
                        scopes: vec![HashMap::new()],
                        suspension_points: 0,
                        reads: HashSet::new(),
                        writes: HashSet::new(),
                        called_tasks: Vec::new(),
                    };
                    for p in &f.params {
                        ctx.insert_local(LocalSymbol {
                            name: p.name.name.clone(),
                            ty: self.resolve_type_expr(&p.ty),
                            is_mut: false,
                            def_span: p.name.span,
                            kind: SymbolKind::Param,
                            used: false,
                        });
                    }
                    let ret = self.check_block(&mut ctx, &f.body);
                    if let Some(expected_te) = &f.ret_ty {
                        let expected = self.resolve_type_expr(expected_te);
                        if !ret.is_compatible_with(&expected) {
                            self.diagnostics.push(Diagnostic::error(
                                "T0202",
                                format!("Tipo di ritorno incompatibile: atteso `{expected}`, trovato `{ret}`"),
                                f.body.span,
                            ));
                        }
                    }
                }
                Item::Task(t) => {
                    let mut ctx = BodyCtx {
                        owner_name: t.name.name.clone(),
                        _is_system: false,
                        is_async: true,
                        in_loop: false,
                        saw_yield_in_loop: false,
                        requires: t.requires.iter().map(|r| r.name.clone()).collect(),
                        states: HashMap::new(),
                        scopes: vec![HashMap::new()],
                        suspension_points: 0,
                        reads: HashSet::new(),
                        writes: HashSet::new(),
                        called_tasks: Vec::new(),
                    };
                    for p in &t.params {
                        ctx.insert_local(LocalSymbol {
                            name: p.name.name.clone(),
                            ty: self.resolve_type_expr(&p.ty),
                            is_mut: false,
                            def_span: p.name.span,
                            kind: SymbolKind::Param,
                            used: false,
                        });
                    }
                    let _ = self.check_block(&mut ctx, &t.body);
                    self.task_calls.insert(t.name.name.clone(), ctx.called_tasks);
                }
                _ => {}
            }
        }
    }

    fn check_members(&mut self, owner: &str, is_system: bool, info: &ComponentInfo, members: &[Member]) {
        let mut initial_count = 0usize;
        let mut has_states = false;
        let mut summary = AccessSummary::default();

        for m in members {
            match m {
                Member::Field(f) => {
                    let expected = self.resolve_type_expr(&f.ty);
                    if let Some(def) = &f.default {
                        let mut ctx = self.new_ctx(owner, is_system, false, info);
                        let actual = self.check_expr(&mut ctx, def);
                        if !actual.is_compatible_with(&expected) {
                            self.diagnostics.push(Diagnostic::error(
                                "T0203",
                                format!(
                                    "Valore iniziale di `{}` ha tipo `{actual}`, atteso `{expected}`",
                                    f.name.name
                                ),
                                def.span(),
                            ));
                        }
                    }
                }
                Member::State(st) => {
                    has_states = true;
                    if st.is_initial {
                        initial_count += 1;
                    }
                    let mut ctx = self.new_ctx(owner, is_system, true, info);
                    for p in &st.params {
                        ctx.insert_local(LocalSymbol {
                            name: p.name.name.clone(),
                            ty: self.resolve_type_expr(&p.ty),
                            is_mut: false,
                            def_span: p.name.span,
                            kind: SymbolKind::Param,
                            used: false,
                        });
                    }
                    let _ = self.check_block(&mut ctx, &st.body);
                    summary.reads.extend(ctx.reads);
                    summary.writes.extend(ctx.writes);
                    summary.suspension_points += ctx.suspension_points;
                    self.task_calls
                        .insert(format!("{owner}::{}", st.name.name), ctx.called_tasks);
                }
                Member::Handler(h) => {
                    let is_async = false;
                    let mut ctx = self.new_ctx(owner, is_system, is_async, info);
                    let event_params = self
                        .events
                        .get(&h.event.name)
                        .cloned()
                        .or_else(|| self.imports.events.get(&h.event.name).map(|(p, _)| p.clone()))
                        .or_else(|| self.requests.get(&h.event.name).map(|(p, _)| p.clone()))
                        .or_else(|| self.imports.requests.get(&h.event.name).map(|(p, _, _)| p.clone()));
                    for (idx, p) in h.params.iter().enumerate() {
                        let ty = if h.event.name == "tick" && idx == 0 {
                            Type::Duration
                        } else if let Some(ref ep) = event_params {
                            ep.get(idx).map(|(_, t)| t.clone()).unwrap_or(Type::Unknown)
                        } else {
                            Type::Entity(vec![])
                        };
                        ctx.insert_local(LocalSymbol {
                            name: p.name.clone(),
                            ty,
                            is_mut: false,
                            def_span: p.span,
                            kind: SymbolKind::Param,
                            used: false,
                        });
                    }
                    let _ = self.check_block(&mut ctx, &h.body);
                    summary.reads.extend(ctx.reads);
                    summary.writes.extend(ctx.writes);
                }
                Member::Fn(f) => {
                    let mut ctx = self.new_ctx(owner, is_system, false, info);
                    for p in &f.params {
                        ctx.insert_local(LocalSymbol {
                            name: p.name.name.clone(),
                            ty: self.resolve_type_expr(&p.ty),
                            is_mut: false,
                            def_span: p.name.span,
                            kind: SymbolKind::Param,
                            used: false,
                        });
                    }
                    let _ = self.check_block(&mut ctx, &f.body);
                    summary.reads.extend(ctx.reads);
                    summary.writes.extend(ctx.writes);
                }
                Member::Task(t) => {
                    let mut ctx = self.new_ctx(owner, is_system, true, info);
                    for p in &t.params {
                        ctx.insert_local(LocalSymbol {
                            name: p.name.name.clone(),
                            ty: self.resolve_type_expr(&p.ty),
                            is_mut: false,
                            def_span: p.name.span,
                            kind: SymbolKind::Param,
                            used: false,
                        });
                    }
                    let _ = self.check_block(&mut ctx, &t.body);
                    summary.reads.extend(ctx.reads);
                    summary.writes.extend(ctx.writes);
                    summary.suspension_points += ctx.suspension_points;
                    self.task_calls
                        .insert(format!("{owner}::{}", t.name.name), ctx.called_tasks);
                }
                Member::Signal(_) => {}
                Member::Bind(b) => {
                    let mut ctx = self.new_ctx(owner, is_system, false, info);
                    let _ = self.check_expr(&mut ctx, &b.target);
                    let _ = self.check_expr(&mut ctx, &b.expr);
                    summary.reads.extend(ctx.reads);
                    summary.writes.extend(ctx.writes);
                }
                Member::Error(_) => {}
            }
        }

        if has_states && initial_count == 0 {
            self.diagnostics.push(
                Diagnostic::error(
                    "T0204",
                    format!("`{owner}` definisce stati ma nessuno è marcato `initial state`"),
                    info.span,
                )
                .with_help("Aggiungi `initial` davanti allo stato iniziale"),
            );
        } else if initial_count > 1 {
            self.diagnostics.push(Diagnostic::error(
                "T0205",
                format!("`{owner}` ha più di un `initial state`"),
                info.span,
            ));
        }

        self.accesses.insert(owner.to_string(), summary);
    }

    fn new_ctx(
        &self,
        owner: &str,
        is_system: bool,
        is_async: bool,
        info: &ComponentInfo,
    ) -> BodyCtx {
        let mut root_scope = HashMap::new();
        for (fname, (fty, fspan, _, _)) in &info.fields {
            root_scope.insert(
                fname.clone(),
                LocalSymbol {
                    name: fname.clone(),
                    ty: fty.clone(),
                    is_mut: true,
                    def_span: *fspan,
                    kind: SymbolKind::Field,
                    used: true,
                },
            );
        }
        if !is_system {
            let mut comps = info.requires.clone();
            comps.push(owner.to_string());
            root_scope.insert(
                "self".to_string(),
                LocalSymbol {
                    name: "self".to_string(),
                    ty: Type::Entity(comps),
                    is_mut: false,
                    def_span: info.span,
                    kind: SymbolKind::Param,
                    used: true,
                },
            );
        }
        BodyCtx {
            owner_name: owner.to_string(),
            _is_system: is_system,
            is_async,
            in_loop: false,
            saw_yield_in_loop: false,
            requires: info.requires.iter().cloned().collect(),
            states: info.states.clone(),
            scopes: vec![root_scope],
            suspension_points: 0,
            reads: HashSet::new(),
            writes: HashSet::new(),
            called_tasks: Vec::new(),
        }
    }

    fn check_block(&mut self, ctx: &mut BodyCtx, block: &Block) -> Type {
        ctx.push_scope();
        let mut last_ty = Type::Void;
        for stmt in &block.stmts {
            last_ty = self.check_stmt(ctx, stmt);
        }
        if let Some(tail) = &block.tail_expr {
            last_ty = self.check_expr(ctx, tail);
        }
        ctx.pop_scope(&mut self.diagnostics);
        last_ty
    }

    fn check_stmt(&mut self, ctx: &mut BodyCtx, stmt: &Stmt) -> Type {
        match stmt {
            Stmt::Let {
                is_mut,
                name,
                ty,
                value,
                else_block,
                ..
            } => {
                let val_ty = self.check_expr(ctx, value);
                let bound_ty = if let Some(te) = ty {
                    let expected = self.resolve_type_expr(te);
                    if !val_ty.is_compatible_with(&expected) {
                        self.diagnostics.push(Diagnostic::error(
                            "T0206",
                            format!("Tipo incompatibile per `{}`: atteso `{expected}`, trovato `{val_ty}`", name.name),
                            value.span(),
                        ));
                    }
                    expected
                } else if else_block.is_some() {
                    val_ty.unwrap_optional().cloned().unwrap_or(val_ty)
                } else {
                    val_ty
                };

                if let Some(eb) = else_block {
                    let _ = self.check_block(ctx, eb);
                }

                ctx.insert_local(LocalSymbol {
                    name: name.name.clone(),
                    ty: bound_ty,
                    is_mut: *is_mut,
                    def_span: name.span,
                    kind: SymbolKind::Local,
                    used: false,
                });
                Type::Void
            }
            Stmt::IfLet {
                name,
                value,
                then_block,
                else_block,
                ..
            } => {
                let val_ty = self.check_expr(ctx, value);
                let inner_ty = val_ty.unwrap_optional().cloned().unwrap_or(val_ty);
                ctx.push_scope();
                ctx.insert_local(LocalSymbol {
                    name: name.name.clone(),
                    ty: inner_ty,
                    is_mut: false,
                    def_span: name.span,
                    kind: SymbolKind::Local,
                    used: false,
                });
                let _ = self.check_block(ctx, then_block);
                ctx.pop_scope(&mut self.diagnostics);
                if let Some(eb) = else_block {
                    let _ = self.check_block(ctx, eb);
                }
                Type::Void
            }
            Stmt::Assign { target, value, .. } => {
                let target_ty = self.check_expr(ctx, target);
                let val_ty = self.check_expr(ctx, value);
                if !val_ty.is_compatible_with(&target_ty) {
                    self.diagnostics.push(Diagnostic::error(
                        "T0207",
                        format!("Assegnazione non valida: atteso `{target_ty}`, trovato `{val_ty}`"),
                        value.span(),
                    ));
                }
                Type::Void
            }
            Stmt::If {
                cond,
                then_block,
                else_block,
                ..
            } => {
                let c_ty = self.check_expr(ctx, cond);
                if !c_ty.is_compatible_with(&Type::Bool) {
                    self.diagnostics.push(Diagnostic::error(
                        "T0208",
                        format!("La condizione di `if` deve essere `bool`, trovato `{c_ty}`"),
                        cond.span(),
                    ));
                }
                let _ = self.check_block(ctx, then_block);
                if let Some(eb) = else_block {
                    let _ = self.check_block(ctx, eb);
                }
                Type::Void
            }
            Stmt::Loop { body, span } => {
                let prev_in = ctx.in_loop;
                let prev_yield = ctx.saw_yield_in_loop;
                ctx.in_loop = true;
                ctx.saw_yield_in_loop = false;
                let _ = self.check_block(ctx, body);
                if ctx.is_async && !ctx.saw_yield_in_loop {
                    self.diagnostics.push(
                        Diagnostic::insight(
                            "T0401",
                            "`loop` in un contesto asincrono senza `wait`, `break` o `become` esaurirà il budget d'istruzioni",
                            *span,
                        )
                        .with_help("Aggiungi `wait tick` all'interno del ciclo")
                        .with_fix(QuickFix {
                            title: "Inserisci `wait tick` prima della chiusura del loop".into(),
                            edits: vec![TextEdit {
                                span: Span::new(self.file, body.span.end.saturating_sub(1), body.span.end.saturating_sub(1)),
                                replacement: "    wait tick\n".into(),
                            }],
                        }),
                    );
                }
                ctx.in_loop = prev_in;
                ctx.saw_yield_in_loop = prev_yield;
                Type::Void
            }
            Stmt::While { cond, body, .. } => {
                let _ = self.check_expr(ctx, cond);
                let _ = self.check_block(ctx, body);
                Type::Void
            }
            Stmt::For {
                mode,
                pattern,
                iter,
                body,
                else_block,
                span,
            } => {
                if !matches!(mode, ForMode::Seq) && !ctx.is_async {
                    self.diagnostics.push(Diagnostic::error(
                        "T0209",
                        "`sync for` e `race for` sono ammessi solo in `state` o `task`",
                        *span,
                    ));
                }
                if matches!(iter, ForIter::Over { .. }) {
                    if !ctx.is_async {
                        self.diagnostics.push(Diagnostic::error(
                            "T0210",
                            "`for ... over(...)` sospende il tempo ed è ammesso solo in `state` o `task`",
                            *span,
                        ));
                    }
                    ctx.suspension_points += 1;
                    ctx.saw_yield_in_loop = true;
                }

                let elem_ty = match iter {
                    ForIter::Expr(e) => {
                        let it_ty = self.check_expr(ctx, e);
                        match it_ty {
                            Type::List(inner) | Type::Range(inner) => *inner,
                            _ => Type::Unknown,
                        }
                    }
                    ForIter::Over { duration, ease, .. } => {
                        let d_ty = self.check_expr(ctx, duration);
                        if !d_ty.is_compatible_with(&Type::Duration) {
                            self.diagnostics.push(Diagnostic::error(
                                "T0211",
                                format!("`over(...)` richiede una `Duration`, trovato `{d_ty}`"),
                                duration.span(),
                            ));
                        }
                        if let Some(ez) = ease {
                            let _ = self.check_expr(ctx, ez);
                        }
                        Type::Float
                    }
                    ForIter::Query(q) => {
                        let mut comps = Vec::new();
                        for term in &q.terms {
                            self.record_component_ref(&term.component);
                            comps.push(term.component.name.clone());
                            if term.is_mut {
                                ctx.writes.insert(term.component.name.clone());
                            } else {
                                ctx.reads.insert(term.component.name.clone());
                            }
                        }
                        if let Some((rad, orig)) = &q.within {
                            let _ = self.check_expr(ctx, rad);
                            let _ = self.check_expr(ctx, orig);
                        }
                        Type::Entity(comps)
                    }
                };

                ctx.push_scope();
                match pattern {
                    ForPattern::Ident(id) => {
                        ctx.insert_local(LocalSymbol {
                            name: id.name.clone(),
                            ty: elem_ty,
                            is_mut: false,
                            def_span: id.span,
                            kind: SymbolKind::Local,
                            used: false,
                        });
                    }
                    ForPattern::Tuple(bindings, _) => {
                        for b in bindings {
                            let bty = self.resolve_type_expr(&b.ty);
                            ctx.insert_local(LocalSymbol {
                                name: b.name.name.clone(),
                                ty: bty,
                                is_mut: b.is_mut,
                                def_span: b.name.span,
                                kind: SymbolKind::Local,
                                used: false,
                            });
                        }
                    }
                }
                let _ = self.check_block(ctx, body);
                ctx.pop_scope(&mut self.diagnostics);

                if let Some(eb) = else_block {
                    let _ = self.check_block(ctx, eb);
                }
                Type::Void
            }
            Stmt::When {
                binding,
                cond,
                body,
                ..
            } => {
                let c_ty = self.check_expr(ctx, cond);
                if matches!(cond, Expr::Bool(false, _)) {
                    self.diagnostics.push(Diagnostic::insight(
                        "T0402",
                        "Guardia `when false` non scatterà mai",
                        cond.span(),
                    ));
                }
                ctx.push_scope();
                if let Some(b) = binding {
                    let inner = c_ty.unwrap_optional().cloned().unwrap_or(c_ty);
                    ctx.insert_local(LocalSymbol {
                        name: b.name.clone(),
                        ty: inner,
                        is_mut: false,
                        def_span: b.span,
                        kind: SymbolKind::Local,
                        used: false,
                    });
                }
                let _ = self.check_block(ctx, body);
                ctx.pop_scope(&mut self.diagnostics);
                Type::Void
            }
            Stmt::Sustained { cond, body, .. } => {
                let c_ty = self.check_expr(ctx, cond);
                if !c_ty.is_compatible_with(&Type::Bool) {
                    self.diagnostics.push(Diagnostic::error(
                        "T0212",
                        format!("`sustained` richiede un predicato `bool`, trovato `{c_ty}`"),
                        cond.span(),
                    ));
                }
                let _ = self.check_block(ctx, body);
                Type::Void
            }
            Stmt::Wait { kind, span } => {
                if !ctx.is_async {
                    self.diagnostics.push(
                        Diagnostic::error(
                            "T0213",
                            "`wait` può essere usato solo in `state` o `task`",
                            *span,
                        )
                        .with_help("Trasforma questa `fn` in `task` se deve sospendere il tempo"),
                    );
                }
                ctx.suspension_points += 1;
                ctx.saw_yield_in_loop = true;
                match kind {
                    WaitKind::Duration(e) => {
                        let t = self.check_expr(ctx, e);
                        if !t.is_compatible_with(&Type::Duration) {
                            self.diagnostics.push(Diagnostic::error(
                                "T0214",
                                format!("`wait` richiede una `Duration` (es. `0.5s`), trovato `{t}`"),
                                e.span(),
                            ));
                        }
                    }
                    WaitKind::Until(e) => {
                        let t = self.check_expr(ctx, e);
                        if !t.is_compatible_with(&Type::Bool) {
                            self.diagnostics.push(Diagnostic::error(
                                "T0215",
                                format!("`wait until` richiede un `bool`, trovato `{t}`"),
                                e.span(),
                            ));
                        }
                    }
                    WaitKind::Tick | WaitKind::Forever => {}
                }
                Type::Void
            }
            Stmt::Become { state, args, span } => {
                ctx.saw_yield_in_loop = true;
                if let Some((params, def_span, doc, _)) = ctx.states.get(&state.name).cloned() {
                    self.references.push(ResolvedReference {
                        span: state.span,
                        ty: Type::Void,
                        kind: SymbolKind::State,
                        title: format!("state {}", state.name),
                        doc,
                        target: Some(ReferenceTarget::SameFile(def_span)),
                    });
                    if args.len() != params.len() {
                        self.diagnostics.push(Diagnostic::error(
                            "T0216",
                            format!(
                                "Lo stato `{}` richiede {} argomenti, forniti {}",
                                state.name,
                                params.len(),
                                args.len()
                            ),
                            *span,
                        ));
                    }
                    for (idx, a) in args.iter().enumerate() {
                        let at = self.check_expr(ctx, &a.value);
                        if let Some((_, pt)) = params.get(idx) {
                            if !at.is_compatible_with(pt) {
                                self.diagnostics.push(Diagnostic::error(
                                    "T0217",
                                    format!("Argomento incompatibile per `become {}`: atteso `{pt}`, trovato `{at}`", state.name),
                                    a.span,
                                ));
                            }
                        }
                    }
                } else {
                    self.diagnostics.push(Diagnostic::error(
                        "T0218",
                        format!("Stato `{}` non definito in `{}`", state.name, ctx.owner_name),
                        state.span,
                    ));
                }
                Type::Never
            }
            Stmt::Race { branches, span } | Stmt::Sync { branches, span } => {
                if !ctx.is_async {
                    self.diagnostics.push(Diagnostic::error(
                        "T0219",
                        "`race` e `sync` possono essere usati solo in `state` o `task`",
                        *span,
                    ));
                }
                ctx.suspension_points += 1;
                ctx.saw_yield_in_loop = true;
                for b in branches {
                    let _ = self.check_block(ctx, b);
                }
                Type::Void
            }
            Stmt::Defer { body, .. } => {
                let _ = self.check_block(ctx, body);
                Type::Void
            }
            Stmt::Send { event, target, .. } => {
                let _ = self.check_expr(ctx, event);
                if let Some(t) = target {
                    let tt = self.check_expr(ctx, t);
                    if !tt.is_compatible_with(&Type::Entity(vec![])) {
                        self.diagnostics.push(Diagnostic::error(
                            "T0220",
                            format!("Destinatario di `send ... to` deve essere `entity`, trovato `{tt}`"),
                            t.span(),
                        ));
                    }
                }
                Type::Void
            }
            Stmt::Return { value, .. } => {
                if let Some(v) = value {
                    let _ = self.check_expr(ctx, v);
                }
                Type::Never
            }
            Stmt::Break(_) | Stmt::Continue(_) => {
                ctx.saw_yield_in_loop = true;
                Type::Never
            }
            Stmt::Despawn { target, .. } => {
                let _ = self.check_expr(ctx, target);
                Type::Void
            }
            Stmt::Expr { expr, .. } => self.check_expr(ctx, expr),
            Stmt::Error(_) => Type::Unknown,
        }
    }

    fn check_expr(&mut self, ctx: &mut BodyCtx, expr: &Expr) -> Type {
        let ty = match expr {
            Expr::Int(_, _) => Type::Int,
            Expr::Float(_, _) => Type::Float,
            Expr::Duration(_, _) => Type::Duration,
            Expr::Angle(_, _) => Type::Angle,
            Expr::String(_, _) => Type::String,
            Expr::Bool(_, _) => Type::Bool,
            Expr::None(_) => Type::Optional(Box::new(Type::Unknown)),
            Expr::List(items, _) => {
                let first = items
                    .first()
                    .map(|e| self.check_expr(ctx, e))
                    .unwrap_or(Type::Unknown);
                for it in items.iter().skip(1) {
                    let _ = self.check_expr(ctx, it);
                }
                Type::List(Box::new(first))
            }
            Expr::Range { start, end, .. } => {
                let st = self.check_expr(ctx, start);
                let _ = self.check_expr(ctx, end);
                Type::Range(Box::new(st))
            }
            Expr::Ident(id) => self.resolve_ident(ctx, id),
            Expr::Unary { op, expr, .. } => {
                let inner = self.check_expr(ctx, expr);
                match op {
                    UnaryOp::Neg => inner,
                    UnaryOp::Not => Type::Bool,
                }
            }
            Expr::Binary { left, op, right, .. } => {
                let l = self.check_expr(ctx, left);
                let r = self.check_expr(ctx, right);
                match op {
                    BinaryOp::Eq
                    | BinaryOp::Ne
                    | BinaryOp::Lt
                    | BinaryOp::Le
                    | BinaryOp::Gt
                    | BinaryOp::Ge
                    | BinaryOp::And
                    | BinaryOp::Or => Type::Bool,
                    BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Rem => {
                        if l == Type::Unknown { r } else { l }
                    }
                }
            }
            Expr::Try { expr, .. } => {
                let inner = self.check_expr(ctx, expr);
                inner.unwrap_optional().cloned().unwrap_or(inner)
            }
            Expr::Coalesce { left, right, .. } => {
                let l = self.check_expr(ctx, left);
                let r = self.check_expr(ctx, right);
                l.unwrap_optional().cloned().unwrap_or(r)
            }
            Expr::Field { base, field, .. } => self.check_field_access(ctx, base, field),
            Expr::Call { callee, args, span } => self.check_call(ctx, callee, args, *span),
            Expr::Ask { request, target, span } => {
                if !ctx.is_async {
                    self.diagnostics.push(Diagnostic::error(
                        "T0221",
                        "`ask` sospende di una fase ed è ammesso solo in `state` o `task`",
                        *span,
                    ));
                }
                ctx.suspension_points += 1;
                let _ = self.check_expr(ctx, target);
                self.check_expr(ctx, request)
            }
            Expr::Spawn {
                prefab,
                overrides,
                components,
                ..
            } => {
                if let Some(pf) = prefab {
                    if let Some(ps) = self.schema.prefabs.get(&pf.name) {
                        self.references.push(ResolvedReference {
                            span: pf.span,
                            ty: Type::Prefab(pf.name.clone()),
                            kind: SymbolKind::Prefab,
                            title: format!("prefab {}", pf.name),
                            doc: ps.doc.clone(),
                            target: Some(ReferenceTarget::Prefab {
                                name: pf.name.clone(),
                                asset_path: ps.asset_path.clone(),
                            }),
                        });
                    }
                }
                for ov in overrides {
                    let _ = self.check_expr(ctx, &ov.value);
                }
                for c in components {
                    let _ = self.check_expr(ctx, c);
                }
                Type::Entity(vec![])
            }
            Expr::EntitiesQuery(q) => {
                let mut comps = Vec::new();
                for t in &q.terms {
                    self.record_component_ref(&t.component);
                    comps.push(t.component.name.clone());
                }
                Type::List(Box::new(Type::Entity(comps)))
            }
            Expr::If {
                cond,
                then_block,
                else_block,
                ..
            } => {
                let _ = self.check_expr(ctx, cond);
                let t = self.check_block(ctx, then_block);
                if let Some(eb) = else_block {
                    let _ = self.check_block(ctx, eb);
                }
                t
            }
            Expr::Block(b) => self.check_block(ctx, b),
            Expr::Error(_) => Type::Unknown,
        };

        self.expr_types.push((expr.span(), ty.clone()));
        ty
    }

    fn resolve_ident(&mut self, ctx: &mut BodyCtx, id: &Ident) -> Type {
        if let Some(local) = ctx.lookup_local(&id.name) {
            let ty = local.ty.clone();
            let def_span = local.def_span;
            let kind = local.kind;
            self.references.push(ResolvedReference {
                span: id.span,
                ty: ty.clone(),
                kind,
                title: format!("{}: {}", id.name, ty),
                doc: None,
                target: Some(ReferenceTarget::SameFile(def_span)),
            });
            return ty;
        }

        // Componente della propria entità (richiesto via `requires` o componente Rust noto)
        if ctx.requires.contains(&id.name) || self.schema.components.contains_key(&id.name) {
            self.record_component_ref(id);
            ctx.reads.insert(id.name.clone());
            return Type::Named(id.name.clone());
        }

        if let Some(comp) = self.components.get(&id.name) {
            self.references.push(ResolvedReference {
                span: id.span,
                ty: Type::Named(id.name.clone()),
                kind: SymbolKind::Component,
                title: format!("component {}", id.name),
                doc: comp.doc.clone(),
                target: Some(ReferenceTarget::SameFile(comp.span)),
            });
            return Type::Named(id.name.clone());
        }

        if let Some(comp) = self.imports.components.get(&id.name) {
            self.references.push(ResolvedReference {
                span: id.span,
                ty: Type::Named(id.name.clone()),
                kind: SymbolKind::Component,
                title: format!("component {}", id.name),
                doc: comp.doc.clone(),
                target: Some(ReferenceTarget::ScriptFile {
                    file: comp.span.file,
                    span: comp.span,
                }),
            });
            return Type::Named(id.name.clone());
        }

        if self.schema.namespaces.contains_key(&id.name) {
            return Type::Named(id.name.clone());
        }

        if let Some(ct) = self.schema.constants.get(&id.name) {
            return ct.clone();
        }

        if let Some(fn_s) = self
            .functions
            .get(&id.name)
            .or_else(|| self.schema.functions.get(&id.name))
            .or_else(|| self.imports.functions.get(&id.name).map(|(f, _)| f))
        {
            return fn_s.ret.clone();
        }

        if self.events.contains_key(&id.name)
            || self.requests.contains_key(&id.name)
            || self.imports.events.contains_key(&id.name)
            || self.imports.requests.contains_key(&id.name)
        {
            return Type::Named(id.name.clone());
        }

        self.diagnostics.push(Diagnostic::error(
            "T0222",
            format!("Simbolo `{}` non trovato in questo ambito", id.name),
            id.span,
        ));
        Type::Unknown
    }

    fn check_field_access(&mut self, ctx: &mut BodyCtx, base: &Expr, field: &Ident) -> Type {
        let base_ty = self.check_expr(ctx, base);
        let unwrapped = base_ty.unwrap_optional().unwrap_or(&base_ty);

        match unwrapped {
            Type::Entity(_) => {
                // Accesso a componente su entità: `target.Transform`
                self.record_component_ref(field);
                ctx.reads.insert(field.name.clone());
                if base_ty.is_optional() {
                    Type::Optional(Box::new(Type::Named(field.name.clone())))
                } else {
                    Type::Named(field.name.clone())
                }
            }
            Type::Named(comp_name) => {
                if let Some(cs) = self.schema.components.get(comp_name) {
                    if let Some(fs) = cs.fields.iter().find(|f| f.name == field.name) {
                        self.references.push(ResolvedReference {
                            span: field.span,
                            ty: fs.ty.clone(),
                            kind: SymbolKind::Field,
                            title: format!("{comp_name}.{}: {}", fs.name, fs.ty),
                            doc: fs.doc.clone(),
                            target: Some(ReferenceTarget::RustComponent {
                                name: comp_name.clone(),
                                member: Some(fs.name.clone()),
                            }),
                        });
                        return if base_ty.is_optional() {
                            Type::Optional(Box::new(fs.ty.clone()))
                        } else {
                            fs.ty.clone()
                        };
                    }
                    if let Some(ms) = cs.methods.iter().find(|m| m.name == field.name) {
                        self.references.push(ResolvedReference {
                            span: field.span,
                            ty: ms.ret.clone(),
                            kind: if ms.is_task { SymbolKind::Task } else { SymbolKind::Fn },
                            title: format!("{comp_name}.{} -> {}", ms.name, ms.ret),
                            doc: ms.doc.clone(),
                            target: Some(ReferenceTarget::RustComponent {
                                name: comp_name.clone(),
                                member: Some(ms.name.clone()),
                            }),
                        });
                        return ms.ret.clone();
                    }
                }
                if let Some(ns_fns) = self.schema.namespaces.get(comp_name) {
                    if let Some(ms) = ns_fns.iter().find(|m| m.name == field.name) {
                        self.references.push(ResolvedReference {
                            span: field.span,
                            ty: ms.ret.clone(),
                            kind: SymbolKind::RustFn,
                            title: format!("{comp_name}.{} -> {}", ms.name, ms.ret),
                            doc: ms.doc.clone(),
                            target: Some(ReferenceTarget::RustFn {
                                name: format!("{comp_name}.{}", ms.name),
                            }),
                        });
                        return ms.ret.clone();
                    }
                }
                if let Some(ci) = self.components.get(comp_name) {
                    if let Some((fty, fspan, fdoc, _)) = ci.fields.get(&field.name) {
                        self.references.push(ResolvedReference {
                            span: field.span,
                            ty: fty.clone(),
                            kind: SymbolKind::Field,
                            title: format!("{comp_name}.{}: {fty}", field.name),
                            doc: fdoc.clone(),
                            target: Some(ReferenceTarget::SameFile(*fspan)),
                        });
                        return fty.clone();
                    }
                }
                Type::Unknown
            }
            Type::Vec3 | Type::Vec2 | Type::Vec4 => match field.name.as_str() {
                "x" | "y" | "z" | "w" => Type::Float,
                _ => Type::Unknown,
            },
            Type::Duration => match field.name.as_str() {
                "seconds" => Type::Float,
                _ => Type::Unknown,
            },
            Type::Float => match field.name.as_str() {
                // Signal methods (see `crate::live`).
                "range" | "smooth" | "follow" | "onset" | "pulse" | "fract" | "band"
                | "remap" | "quantize" | "clamp" | "invert" | "slew" | "hold"
                | "sample_and_hold" | "toggle" | "counter" | "gate" | "abs" | "pow"
                | "sqrt" | "floor" | "level" | "rms" | "peak" | "spectrum" | "kick"
                | "low" | "mid" | "high" => Type::Float,
                _ => Type::Unknown,
            },
            Type::List(inner) => match field.name.as_str() {
                "is_empty" => Type::Bool,
                "len" => Type::Int,
                "shuffled" | "cycled" | "take" => Type::List(inner.clone()),
                "get" => Type::Optional(inner.clone()),
                _ => Type::Unknown,
            },
            _ => Type::Unknown,
        }
    }

    fn check_call(&mut self, ctx: &mut BodyCtx, callee: &Expr, args: &[CallArg], span: Span) -> Type {
        for a in args {
            let _ = self.check_expr(ctx, &a.value);
        }

        match callee {
            Expr::Ident(id) => {
                // Evento o request
                if self.events.contains_key(&id.name) || self.imports.events.contains_key(&id.name) {
                    return Type::Named(id.name.clone());
                }
                if let Some((_, ret)) = self.requests.get(&id.name) {
                    return ret.clone();
                }
                if let Some((_, ret, _)) = self.imports.requests.get(&id.name) {
                    return ret.clone();
                }

                // Funzione/task locale al componente o globale o importata o builtin
                let mut target = self.fn_spans.get(&id.name).copied().map(ReferenceTarget::SameFile);
                let found = self
                    .components
                    .get(&ctx.owner_name)
                    .and_then(|c| c.methods.get(&id.name))
                    .cloned()
                    .or_else(|| self.functions.get(&id.name).cloned())
                    .or_else(|| {
                        self.imports.functions.get(&id.name).map(|(f, sp)| {
                            target = Some(ReferenceTarget::ScriptFile {
                                file: sp.file,
                                span: *sp,
                            });
                            f.clone()
                        })
                    })
                    .or_else(|| self.schema.functions.get(&id.name).cloned());

                if let Some(fn_s) = found {
                    if fn_s.is_task {
                        if !ctx.is_async {
                            self.diagnostics.push(Diagnostic::error(
                                "T0223",
                                format!("Il task `{}` può essere chiamato solo da uno `state` o un altro `task`", id.name),
                                span,
                            ));
                        }
                        ctx.suspension_points += 1;
                        ctx.saw_yield_in_loop = true;
                        ctx.called_tasks.push((format!("{}::{}", ctx.owner_name, id.name), span));
                    }
                    self.references.push(ResolvedReference {
                        span: id.span,
                        ty: fn_s.ret.clone(),
                        kind: if fn_s.is_task { SymbolKind::Task } else { SymbolKind::Fn },
                        title: format!("{} {}", if fn_s.is_task { "task" } else { "fn" }, id.name),
                        doc: fn_s.doc.clone(),
                        target,
                    });
                    return fn_s.ret;
                }
                Type::Unknown
            }
            Expr::Field { base, field, .. } => {
                let ret = self.check_field_access(ctx, base, field);
                if let Expr::Ident(base_id) = base.as_ref() {
                    if let Some(cs) = self.schema.components.get(&base_id.name) {
                        if let Some(ms) = cs.methods.iter().find(|m| m.name == field.name) {
                            if ms.is_task {
                                if !ctx.is_async {
                                    self.diagnostics.push(Diagnostic::error(
                                        "T0223",
                                        format!("Il task `{}.{}` richiede un contesto asincrono", base_id.name, field.name),
                                        span,
                                    ));
                                }
                                ctx.suspension_points += 1;
                                ctx.saw_yield_in_loop = true;
                            }
                            ctx.writes.insert(base_id.name.clone());
                        }
                    }
                }
                ret
            }
            _ => self.check_expr(ctx, callee),
        }
    }

    fn record_component_ref(&mut self, id: &Ident) {
        if let Some(cs) = self.schema.components.get(&id.name) {
            self.references.push(ResolvedReference {
                span: id.span,
                ty: Type::Named(id.name.clone()),
                kind: SymbolKind::RustComponent,
                title: format!("component {} (Rust)", cs.name),
                doc: cs.doc.clone(),
                target: Some(ReferenceTarget::RustComponent {
                    name: cs.name.clone(),
                    member: None,
                }),
            });
        } else if let Some(ci) = self.components.get(&id.name) {
            self.references.push(ResolvedReference {
                span: id.span,
                ty: Type::Named(id.name.clone()),
                kind: SymbolKind::Component,
                title: format!("component {}", ci.name),
                doc: ci.doc.clone(),
                target: Some(ReferenceTarget::SameFile(ci.span)),
            });
        }
    }

    fn check_task_cycles(&mut self) {
        // Verifica che nessun `task` sia ricorsivo (diretto o mutuo) -> garantisce layout piatto zero-heap
        let mut visiting = HashSet::new();
        let mut visited = HashSet::new();
        let keys: Vec<String> = self.task_calls.keys().cloned().collect();
        for k in keys {
            self.dfs_cycle(&k, &mut visiting, &mut visited);
        }
    }

    fn dfs_cycle(&mut self, node: &str, visiting: &mut HashSet<String>, visited: &mut HashSet<String>) {
        if visited.contains(node) {
            return;
        }
        visiting.insert(node.to_string());
        if let Some(edges) = self.task_calls.get(node).cloned() {
            for (next, span) in edges {
                if visiting.contains(&next) {
                    self.diagnostics.push(
                        Diagnostic::error(
                            "T0250",
                            format!("Ricorsione vietata nei task asincroni (`{node}` -> `{next}`)"),
                            span,
                        )
                        .with_help("Tarsia compila i task senza heap: usa un `loop` al posto della ricorsione"),
                    );
                } else {
                    self.dfs_cycle(&next, visiting, visited);
                }
            }
        }
        visiting.remove(node);
        visited.insert(node.to_string());
    }

    fn check_module_insights(&mut self, module: &Module) {
        // Segnala gli stati non `initial` che non sono mai bersaglio di `become`
        for item in &module.items {
            let (name, members) = match item {
                Item::Component(c) => (&c.name.name, &c.members),
                Item::System(s) => (&s.name.name, &s.members),
                _ => continue,
            };
            let mut targeted = HashSet::new();
            for m in members {
                match m {
                    Member::State(s) => collect_becomes_in_block(&s.body, &mut targeted),
                    Member::Handler(h) => collect_becomes_in_block(&h.body, &mut targeted),
                    _ => {}
                }
            }
            for m in members {
                if let Member::State(s) = m {
                    if !s.is_initial && !targeted.contains(&s.name.name) {
                        self.diagnostics.push(
                            Diagnostic::insight(
                                "T0403",
                                format!("Lo stato `{}` in `{name}` non è mai raggiunto da `become`", s.name.name),
                                s.name.span,
                            ),
                        );
                    }
                }
            }
        }
    }
}

fn collect_becomes_in_block(block: &Block, out: &mut HashSet<String>) {
    for s in &block.stmts {
        match s {
            Stmt::Become { state, .. } => {
                out.insert(state.name.clone());
            }
            Stmt::If { then_block, else_block, .. } | Stmt::IfLet { then_block, else_block, .. } => {
                collect_becomes_in_block(then_block, out);
                if let Some(eb) = else_block {
                    collect_becomes_in_block(eb, out);
                }
            }
            Stmt::Loop { body, .. }
            | Stmt::While { body, .. }
            | Stmt::When { body, .. }
            | Stmt::Sustained { body, .. }
            | Stmt::Defer { body, .. } => collect_becomes_in_block(body, out),
            Stmt::For { body, else_block, .. } => {
                collect_becomes_in_block(body, out);
                if let Some(eb) = else_block {
                    collect_becomes_in_block(eb, out);
                }
            }
            Stmt::Race { branches, .. } | Stmt::Sync { branches, .. } => {
                for b in branches {
                    collect_becomes_in_block(b, out);
                }
            }
            _ => {}
        }
    }
}
