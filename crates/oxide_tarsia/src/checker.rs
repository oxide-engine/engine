//! Type checker, symbol resolution, ECS access inference and gameplay insights for Tarsia.

use std::collections::{HashMap, HashSet};

use crate::ast::*;
use crate::bytecode::LIST_FUNCTIONS;
use crate::diagnostic::{Diagnostic, QuickFix, Severity, TextEdit};
use crate::span::{FileId, Span};
use crate::types::{FnParamSchema, FnSchema, Type, WorldSchema};

/// The name the parser gives to an identifier that is not there.
const MISSING_NAME: &str = "<error>";

/// Methods of a signal (see [`crate::live`]).
const SIGNAL_METHODS: &[&str] = &[
    "range", "smooth", "follow", "onset", "pulse", "fract", "band", "remap", "quantize", "clamp", "invert", "slew",
    "hold", "sample_and_hold", "toggle", "counter", "gate", "abs", "pow", "sqrt", "floor", "level", "rms", "peak",
    "spectrum", "kick", "low", "mid", "high",
];

/// What a name after the dot of a component or of a namespace is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MemberKind {
    Field,
    /// A function of a component of the script's own entity.
    Method,
    /// A function of a namespace: `Physics.raycast_any`.
    Native,
}

/// `Transform.position` or `target.Transform.position`: the reads that reach the game.
fn reads_transform(owner: &str, base: &Expr) -> bool {
    owner == "Transform"
        && match base {
            Expr::Ident(id) => id.name == "Transform",
            Expr::Field { field, .. } => field.name == "Transform",
            _ => false,
        }
}

/// The type of `left op right` as the VM computes it. A number with a unit and
/// a plain one give a plain one, which is good where either is expected.
fn arithmetic(op: BinaryOp, left: &Type, right: &Type) -> Type {
    let l = left.unwrap_optional().unwrap_or(left);
    let r = right.unwrap_optional().unwrap_or(right);
    let parts = |ty: &Type| matches!(ty, Type::Vec2 | Type::Vec3 | Type::Vec4 | Type::Color);
    match (l, r) {
        (Type::Unknown | Type::Never, _) => r.clone(),
        (_, Type::Unknown | Type::Never) => l.clone(),
        (Type::Duration, Type::Duration) | (Type::Angle, Type::Angle) if op == BinaryOp::Div => Type::Float,
        (l, r) if l == r => l.clone(),
        (l, _) if parts(l) => l.clone(),
        (_, r) if parts(r) => r.clone(),
        (Type::Int | Type::Float, Type::Int | Type::Float) => Type::Float,
        (Type::Int | Type::Float | Type::Duration | Type::Angle, Type::Int | Type::Float | Type::Duration | Type::Angle) => Type::Unknown,
        _ => l.clone(),
    }
}

fn is_number(ty: &Type) -> bool {
    matches!(ty, Type::Int | Type::Float | Type::Duration | Type::Angle)
}

/// Whether an argument of type `given` does what the parameter `wanted` expects.
/// Numbers take the place of each other, and so does what may be `none`.
fn takes(wanted: &Type, given: &Type) -> bool {
    let wanted = wanted.unwrap_optional().unwrap_or(wanted);
    let given = given.unwrap_optional().unwrap_or(given);
    match (wanted, given) {
        (Type::Entity(_), Type::Entity(_)) | (Type::List(_), Type::List(_)) => true,
        (Type::Named(a), Type::Named(b)) => a == b,
        // `next_bar` or `"next_bar"`: the engine reads the text.
        (Type::Named(_), Type::String) | (Type::String, Type::Asset(_) | Type::Prefab(_)) => true,
        (wanted, given) => is_number(wanted) && is_number(given) || given.is_compatible_with(wanted),
    }
}

/// The name of a type as it is written: `Transform`.
fn type_name(ty: &TypeExpr) -> String {
    match ty {
        TypeExpr::Named { name, .. } => name.name.clone(),
        TypeExpr::Optional { inner, .. } | TypeExpr::List { inner, .. } => type_name(inner),
        _ => "Transform".to_owned(),
    }
}

/// The candidate that looks like a slip of the keyboard for `name`.
fn closest<'a>(name: &str, candidates: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    let allowed = if name.chars().count() <= 4 { 1 } else { 2 };
    candidates
        .map(|candidate| (edit_distance(name, candidate), candidate))
        .filter(|(distance, _)| *distance <= allowed)
        .min()
        .map(|(_, candidate)| candidate)
}

fn edit_distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cost = if ca == *cb { diagonal } else { diagonal + 1 };
            diagonal = row[j + 1];
            row[j + 1] = cost.min(row[j] + 1).min(diagonal + 1);
        }
    }
    row[b.len()]
}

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
    /// Inside a `signal` or a `bind`: `crate::live` reports what it does not know.
    in_signal: bool,
    /// The expression about to be checked is what stands before a dot.
    before_dot: bool,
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
                            format!("Variable `{}` is never used", sym.name),
                            sym.def_span,
                        )
                        .with_help("Remove it or prefix its name with `_`"),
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
                        "`@cvar(\"name.variable\")` needs a non-empty string as the console variable name",
                        attr.span,
                    ));
                } else if !matches!(
                    ty,
                    Type::Bool | Type::Int | Type::Float | Type::Duration | Type::Angle | Type::String
                ) {
                    self.diagnostics.push(Diagnostic::error(
                        "T0271",
                        format!("`@cvar` supports only scalar or string fields (`bool`, `int`, `float`, `duration`, `angle`, `string`), found `{ty}`"),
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
                                format!("Required component `{}` not found", req.name),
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
                                ctx.in_signal = true;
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
                        in_signal: false,
                        before_dot: false,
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
                                format!("Incompatible return type: expected `{expected}`, found `{ret}`"),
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
                        in_signal: false,
                        before_dot: false,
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
                                    "Initial value of `{}` has type `{actual}`, expected `{expected}`",
                                    f.name.name
                                ),
                                def.span(),
                            ));
                        } else if actual != Type::Unknown && crate::bytecode::eval_const(def).is_none() {
                            self.diagnostics.push(
                                Diagnostic::error("T0230", format!("`{}` cannot start from this", f.name.name), def.span()).with_help(
                                    "A default is made of numbers, text, vectors and lists: give the field the rest in its first state",
                                ),
                            );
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
                        } else if h.event.name.starts_with("Collision") {
                            Type::Entity(vec![])
                        } else {
                            // An event declared in a file this one does not import.
                            Type::Unknown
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
                    ctx.in_signal = true;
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
                    format!("`{owner}` defines states but none is marked `initial state`"),
                    info.span,
                )
                .with_help("Add `initial` in front of the initial state"),
            );
        } else if initial_count > 1 {
            self.diagnostics.push(Diagnostic::error(
                "T0205",
                format!("`{owner}` has more than one `initial state`"),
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
            in_signal: false,
            before_dot: false,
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
                            format!("Incompatible type for `{}`: expected `{expected}`, found `{val_ty}`", name.name),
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
            Stmt::Assign { target, op, value, .. } => {
                let target_ty = self.check_target(ctx, target);
                let val_ty = self.check_expr(ctx, value);
                let val_ty = match op {
                    AssignOp::Assign => val_ty,
                    AssignOp::AddAssign => arithmetic(BinaryOp::Add, &target_ty, &val_ty),
                    AssignOp::SubAssign => arithmetic(BinaryOp::Sub, &target_ty, &val_ty),
                    AssignOp::MulAssign => arithmetic(BinaryOp::Mul, &target_ty, &val_ty),
                    AssignOp::DivAssign => arithmetic(BinaryOp::Div, &target_ty, &val_ty),
                };
                if !val_ty.is_compatible_with(&target_ty) {
                    self.diagnostics.push(Diagnostic::error(
                        "T0207",
                        format!("Invalid assignment: expected `{target_ty}`, found `{val_ty}`"),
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
                        format!("The condition of `if` must be `bool`, found `{c_ty}`"),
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
                            "`loop` in an async context without `wait`, `break` or `become` will exhaust the instruction budget",
                            *span,
                        )
                        .with_help("Add `wait tick` inside the loop")
                        .with_fix(QuickFix {
                            title: "Insert `wait tick` before the end of the loop".into(),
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
                        "`sync for` and `race for` are allowed only in a `state` or `task`",
                        *span,
                    ));
                }
                if matches!(iter, ForIter::Over { .. }) {
                    if !ctx.is_async {
                        self.diagnostics.push(Diagnostic::error(
                            "T0210",
                            "`for ... over(...)` suspends time and is allowed only in a `state` or `task`",
                            *span,
                        ));
                    }
                    ctx.suspension_points += 1;
                    ctx.saw_yield_in_loop = true;
                }

                let elem_ty = match iter {
                    // `for (tf: Transform) in entities`: the error is on the names.
                    ForIter::Expr(Expr::Ident(id)) if id.name == "entities" && matches!(pattern, ForPattern::Tuple(..)) => Type::Unknown,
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
                                format!("`over(...)` needs a `Duration`, found `{d_ty}`"),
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
                    ForPattern::Tuple(bindings, tuple) => {
                        let list = |separator: &str, item: fn(&ForBinding) -> String| bindings.iter().map(item).collect::<Vec<_>>().join(separator);
                        self.diagnostics.push(
                            Diagnostic::error("T0232", "The components of an entity cannot be taken apart in the `for` yet: these names have no value", *tuple)
                                .with_help(format!(
                                    "Name the entity, and read its components from it: `for e in entities with {} {{ e.{} }}`",
                                    list(", ", |b| format!("{}{}", if b.is_mut { "mut " } else { "" }, type_name(&b.ty))),
                                    bindings.first().map_or_else(|| "Transform".to_owned(), |b| type_name(&b.ty)),
                                )),
                        );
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
                        "Guard `when false` will never fire",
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
                        format!("`sustained` needs a `bool` predicate, found `{c_ty}`"),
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
                            "`wait` can be used only in a `state` or `task`",
                            *span,
                        )
                        .with_help("Turn this `fn` into a `task` if it must suspend time"),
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
                                format!("`wait` needs a `Duration` (e.g. `0.5s`), found `{t}`"),
                                e.span(),
                            ));
                        }
                    }
                    WaitKind::Until(e) => {
                        let t = self.check_expr(ctx, e);
                        if !t.is_compatible_with(&Type::Bool) {
                            self.diagnostics.push(Diagnostic::error(
                                "T0215",
                                format!("`wait until` needs a `bool`, found `{t}`"),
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
                                "State `{}` takes {} arguments, {} given",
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
                                    format!("Incompatible argument for `become {}`: expected `{pt}`, found `{at}`", state.name),
                                    a.span,
                                ));
                            }
                        }
                    }
                } else {
                    self.diagnostics.push(Diagnostic::error(
                        "T0218",
                        format!("State `{}` is not defined in `{}`", state.name, ctx.owner_name),
                        state.span,
                    ));
                }
                Type::Never
            }
            Stmt::Race { branches, span } | Stmt::Sync { branches, span } => {
                if !ctx.is_async {
                    self.diagnostics.push(Diagnostic::error(
                        "T0219",
                        "`race` and `sync` can be used only in a `state` or `task`",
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
                let _ = self.check_message(ctx, event);
                if let Some(t) = target {
                    let tt = self.check_expr(ctx, t);
                    if !tt.is_compatible_with(&Type::Entity(vec![])) {
                        self.diagnostics.push(Diagnostic::error(
                            "T0220",
                            format!("The target of `send ... to` must be an `entity`, found `{tt}`"),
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
                    BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Rem => arithmetic(*op, &l, &r),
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
            Expr::Field { base, field, .. } => self.check_field_access(ctx, base, field, false),
            Expr::Call { callee, args, span } => self.check_call(ctx, callee, args, *span),
            Expr::Ask { request, target, span } => {
                if !ctx.is_async {
                    self.diagnostics.push(Diagnostic::error(
                        "T0221",
                        "`ask` suspends for one phase and is allowed only in a `state` or `task`",
                        *span,
                    ));
                }
                ctx.suspension_points += 1;
                let _ = self.check_expr(ctx, target);
                self.check_message(ctx, request)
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
                if let Some(pf) = prefab
                    && self.fields_to_spawn(&pf.name).is_none()
                {
                    self.diagnostics.push(
                        Diagnostic::warning(
                            "T0233",
                            format!("`{}` is not a component written in Tarsia that this file knows: the new entity may have only a name and a place", pf.name),
                            pf.span,
                        )
                        .with_help("The prefabs of the project cannot be spawned from Tarsia yet; a component of another script is known with `use`"),
                    );
                }
                for ov in overrides {
                    let given = self.check_expr(ctx, &ov.value);
                    self.check_override(prefab.as_ref(), ov, &given);
                }
                let mut script: Option<String> = None;
                for c in components {
                    match c {
                        // `Lifetime(0.4s)`: a component with its values, not a function.
                        Expr::Call { callee, args, .. } if matches!(callee.as_ref(), Expr::Ident(_)) => {
                            let given: Vec<Type> = args.iter().map(|a| self.check_expr(ctx, &a.value)).collect();
                            if let Expr::Ident(id) = callee.as_ref() {
                                self.check_new_component(id, args, &given, &mut script);
                            }
                        }
                        Expr::Ident(id) => self.check_new_component(id, &[], &[], &mut script),
                        c => {
                            let _ = self.check_expr(ctx, c);
                        }
                    }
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

        // Component of the entity itself (required via `requires` or a known Rust component)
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
            format!("Symbol `{}` not found in this scope", id.name),
            id.span,
        ));
        Type::Unknown
    }

    /// What stands left of `=`: its type. What the running game would not write
    /// is an error: a script writes its own fields, its own `Transform` and its locals.
    fn check_target(&mut self, ctx: &mut BodyCtx, target: &Expr) -> Type {
        let before = self.diagnostics.iter().filter(|d| d.severity == Severity::Error).count();
        let ty = self.check_expr(ctx, target);
        if self.diagnostics.iter().filter(|d| d.severity == Severity::Error).count() > before || ctx.in_signal {
            return ty;
        }
        // An axis is written in the vector that holds it.
        let mut place = target;
        while let Expr::Field { base, .. } = place
            && matches!(self.type_of(base), Some(Type::Vec2 | Type::Vec3))
        {
            place = base;
        }
        const OWN_ONLY: &str = "Let the script of that entity do it: `send` it an event";
        let problem = match place {
            Expr::Ident(id) => match ctx.lookup_local(&id.name) {
                Some(_) if id.name != "self" => None,
                _ => Some((format!("`{}` cannot be written", id.name), None)),
            },
            Expr::Field { base, field, .. } => match base.as_ref() {
                Expr::Ident(id) if ctx.lookup_local(&id.name).is_none() && id.name == "Transform" => {
                    ctx._is_system.then(|| ("A system has no entity of its own to move".to_owned(), Some(OWN_ONLY)))
                }
                Expr::Field { base: entity, field: component, .. } => {
                    let own = matches!(entity.as_ref(), Expr::Ident(id) if id.name == "self");
                    let script = self.components.contains_key(&component.name) || self.imports.components.contains_key(&component.name);
                    if own && (component.name == "Transform" || component.name == ctx.owner_name) {
                        None
                    } else if component.name == "Transform" {
                        Some(("A script moves only its own entity".to_owned(), Some(OWN_ONLY)))
                    } else if script {
                        Some((format!("`{}.{}` belongs to another script, which alone writes it", component.name, field.name), Some(OWN_ONLY)))
                    } else {
                        Some((format!("`{}.{}` cannot be written", component.name, field.name), None))
                    }
                }
                _ => Some((format!("`{}` cannot be written", field.name), None)),
            },
            other => Some(("This is not something that can be written".to_owned(), None)).filter(|_| !matches!(other, Expr::Error(_))),
        };
        if let Some((message, help)) = problem {
            let mut error = Diagnostic::error("T0227", message, place.span());
            if let Some(help) = help {
                error = error.with_help(help);
            }
            self.diagnostics.push(error);
            return Type::Unknown;
        }
        ty
    }

    /// The type of an expression already checked, without its `?`.
    fn type_of(&self, expr: &Expr) -> Option<&Type> {
        let span = expr.span();
        let (_, ty) = self.expr_types.iter().rev().find(|(at, _)| *at == span)?;
        Some(ty.unwrap_optional().unwrap_or(ty))
    }

    /// The arguments of a call: how many, in which order and of which type. The
    /// last ones can be left out when their type is optional.
    fn check_args(&mut self, name: &str, params: &[(String, Type)], args: &[CallArg], given: &[Type], span: Span) {
        if args.iter().any(|arg| matches!(arg.value, Expr::Error(_))) {
            return; // Already an error of the parser.
        }
        let least = params.iter().rposition(|(_, ty)| !ty.is_optional()).map_or(0, |last| last + 1);
        let signature = || {
            let list: Vec<String> = params.iter().map(|(name, ty)| format!("{name}: {ty}")).collect();
            format!("`{name}({})`", list.join(", "))
        };
        if args.len() < least || args.len() > params.len() {
            let wanted = if least == params.len() { least.to_string() } else { format!("{least} to {}", params.len()) };
            let plural = if wanted == "1" { "" } else { "s" };
            let mut error = Diagnostic::error("T0228", format!("`{name}` takes {wanted} argument{plural}, {} given", args.len()), span);
            if !params.is_empty() {
                error = error.with_help(signature());
            }
            self.diagnostics.push(error);
            return;
        }
        for ((arg, given), (param, wanted)) in args.iter().zip(given).zip(params) {
            if let Some(label) = arg.name.as_ref().filter(|label| label.name != *param) {
                let known = params.iter().any(|(param, _)| *param == label.name);
                let message = if known {
                    format!("`{}` is not in its place among the arguments of `{name}`", label.name)
                } else {
                    format!("`{name}` has no argument `{}`", label.name)
                };
                self.diagnostics.push(Diagnostic::error("T0228", message, label.span).with_help(format!("In this order: {}", signature())));
                return;
            }
            if !takes(wanted, given) {
                let wanted = wanted.unwrap_optional().unwrap_or(wanted);
                self.diagnostics.push(
                    Diagnostic::error("T0229", format!("`{param}` of `{name}` wants `{wanted}`, found `{given}`"), arg.value.span())
                        .with_help(signature()),
                );
            }
        }
    }

    /// `lerp(a, b, t)`: `a` and `b` are both numbers, or the same kind of vector or colour.
    fn check_mix(&mut self, name: &str, args: &[CallArg], given: &[Type]) -> Type {
        let ends: Vec<Type> = given.iter().take(2).map(|ty| ty.unwrap_optional().unwrap_or(ty).clone()).collect();
        let [a, b] = ends.as_slice() else { return Type::Float };
        for (ty, arg) in ends.iter().zip(args) {
            if !is_number(ty) && !matches!(ty, Type::Vec2 | Type::Vec3 | Type::Color | Type::Unknown | Type::Never) {
                self.diagnostics.push(Diagnostic::error(
                    "T0229",
                    format!("`{name}` works between numbers, vectors and colours, found `{ty}`"),
                    arg.value.span(),
                ));
                return Type::Unknown;
            }
        }
        match (a, b) {
            (Type::Unknown | Type::Never, _) | (_, Type::Unknown | Type::Never) => Type::Unknown,
            (a, b) if a == b => if *a == Type::Int { Type::Float } else { a.clone() },
            (a, b) if is_number(a) && is_number(b) => Type::Float,
            (a, b) => {
                self.diagnostics.push(Diagnostic::error("T0229", format!("`{name}` goes between two values of one type, found `{a}` and `{b}`"), args[1].value.span()));
                Type::Unknown
            }
        }
    }

    /// `base.field`, or `base.field(...)` when `called`. A name that does not exist,
    /// or that the running game would always answer with `none`, is an error; the
    /// type is then `Unknown`, so what follows from it is not reported again.
    fn check_field_access(&mut self, ctx: &mut BodyCtx, base: &Expr, field: &Ident, called: bool) -> Type {
        let is_base = std::mem::take(&mut ctx.before_dot);
        ctx.before_dot = matches!(base, Expr::Field { .. });
        let base_ty = self.check_expr(ctx, base);
        ctx.before_dot = false;
        let optional = base_ty.is_optional();
        let unwrapped = base_ty.unwrap_optional().unwrap_or(&base_ty).clone();
        let wrap = |ty: Type| if optional { Type::Optional(Box::new(ty)) } else { ty };
        if field.name == MISSING_NAME {
            // Already an error of the parser.
            return Type::Unknown;
        }

        match &unwrapped {
            Type::Unknown | Type::Never => Type::Unknown,
            Type::Entity(with) => {
                // Component access on an entity: `target.Transform`
                self.record_component_ref(field);
                ctx.reads.insert(field.name.clone());
                if !ctx.in_signal {
                    let component = with.contains(&field.name) || self.is_component(ctx, &field.name);
                    if called || !component {
                        let own = ctx.lookup_local(&field.name).is_some_and(|l| l.kind == SymbolKind::Field);
                        let is_self = matches!(base, Expr::Ident(id) if id.name == "self");
                        let what = if called { "function" } else { "component" };
                        let mut error = Diagnostic::error(
                            "T0224",
                            format!("An entity has no {what} `{}`", field.name),
                            field.span,
                        );
                        if own && is_self && !called {
                            error = error.with_help(format!("Write `{}`: it is a field of this script", field.name));
                        } else if !called {
                            error = error.with_help("After an entity comes a component: `target.Transform.position`");
                        }
                        self.diagnostics.push(error);
                        return Type::Unknown;
                    }
                    if !is_base {
                        self.diagnostics.push(
                            Diagnostic::error(
                                "T0226",
                                format!("The component `{}` is not a value: it would always be `none`", field.name),
                                field.span,
                            )
                            .with_help("Read one of its fields: `target.Transform.position`"),
                        );
                        return Type::Unknown;
                    }
                }
                wrap(Type::Named(field.name.clone()))
            }
            Type::Named(owner) => match self.member_of(owner, field) {
                Some((ty, MemberKind::Field)) => {
                    if !ctx.in_signal {
                        if called {
                            self.diagnostics.push(Diagnostic::error(
                                "T0225",
                                format!("`{owner}.{}` is a field, not a function", field.name),
                                field.span,
                            ));
                        } else if self.reads_script(owner, base) {
                            if owner != &ctx.owner_name && self.is_private(owner, &field.name) {
                                self.diagnostics.push(
                                    Diagnostic::error("T0226", format!("`{owner}.{}` is private", field.name), field.span)
                                        .with_help("Other scripts read only the fields without `private`"),
                                );
                                return Type::Unknown;
                            }
                        } else if !reads_transform(owner, base) {
                            self.unreadable_field(ctx, owner, base, field);
                        }
                    }
                    wrap(ty)
                }
                Some((ty, kind @ (MemberKind::Method | MemberKind::Native))) => {
                    if !ctx.in_signal {
                        if !called {
                            self.diagnostics.push(Diagnostic::error(
                                "T0224",
                                format!("`{owner}.{0}` is a function: call it, `{owner}.{0}(...)`", field.name),
                                field.span,
                            ));
                        } else if kind == MemberKind::Method && !matches!(base, Expr::Ident(id) if id.name == *owner) {
                            self.diagnostics.push(Diagnostic::error(
                                "T0226",
                                format!(
                                    "`{0}` works only on the entity of the script: `{owner}.{0}(...)`",
                                    field.name
                                ),
                                field.span,
                            ));
                        }
                    }
                    ty
                }
                None => {
                    if !ctx.in_signal {
                        let names = self.members_of(owner);
                        if names.is_empty() && self.is_component(ctx, owner) {
                            self.unreadable_field(ctx, owner, base, field);
                        } else {
                            self.unknown_member(&format!("`{owner}`"), field, called, &names);
                        }
                    }
                    Type::Unknown
                }
            },
            Type::Float if ctx.in_signal && SIGNAL_METHODS.contains(&field.name.as_str()) => Type::Float,
            _ if ctx.in_signal && !matches!(unwrapped, Type::Vec2 | Type::Vec3 | Type::Vec4) => Type::Unknown,
            ty => {
                // `list.len` and `list.len()` are the same.
                let (members, call_too): (&[(&str, Type)], bool) = match ty {
                    Type::Vec2 => (&[("x", Type::Float), ("y", Type::Float)], false),
                    Type::Vec3 => (&[("x", Type::Float), ("y", Type::Float), ("z", Type::Float)], false),
                    Type::Vec4 => (&[("x", Type::Float), ("y", Type::Float), ("z", Type::Float), ("w", Type::Float)], false),
                    Type::Duration => (&[("seconds", Type::Float)], true),
                    Type::List(_) => (&[("is_empty", Type::Bool), ("len", Type::Int)], true),
                    _ => (&[], false),
                };
                if let Some((_, found)) = members.iter().find(|(name, _)| *name == field.name)
                    && (!called || call_too)
                {
                    return found.clone();
                }
                if ctx.in_signal {
                    return Type::Unknown;
                }
                if *ty == Type::Float && SIGNAL_METHODS.contains(&field.name.as_str()) {
                    self.diagnostics.push(Diagnostic::error(
                        "T0225",
                        format!("`{}` works only in the signals of a patch", field.name),
                        field.span,
                    ));
                    return Type::Unknown;
                }
                if let Type::List(item) = ty
                    && called
                    && LIST_FUNCTIONS.contains(&field.name.as_str())
                {
                    return if field.name == "get" { Type::Optional(item.clone()) } else { ty.clone() };
                }
                let mut names: Vec<String> = members.iter().map(|(name, _)| (*name).to_owned()).collect();
                if called && matches!(ty, Type::List(_)) {
                    names.extend(LIST_FUNCTIONS.iter().map(|name| (*name).to_owned()));
                }
                self.unknown_member(&format!("`{ty}`"), field, called, &names);
                Type::Unknown
            }
        }
    }

    /// The member `field` of a component or of a namespace, with its type.
    fn member_of(&mut self, owner: &str, field: &Ident) -> Option<(Type, MemberKind)> {
        if let Some(cs) = self.schema.components.get(owner) {
            let target = Some(ReferenceTarget::RustComponent {
                name: owner.to_owned(),
                member: Some(field.name.clone()),
            });
            if let Some(fs) = cs.fields.iter().find(|f| f.name == field.name) {
                self.references.push(ResolvedReference {
                    span: field.span,
                    ty: fs.ty.clone(),
                    kind: SymbolKind::Field,
                    title: format!("{owner}.{}: {}", fs.name, fs.ty),
                    doc: fs.doc.clone(),
                    target,
                });
                return Some((fs.ty.clone(), MemberKind::Field));
            }
            if let Some(ms) = cs.methods.iter().find(|m| m.name == field.name) {
                self.references.push(ResolvedReference {
                    span: field.span,
                    ty: ms.ret.clone(),
                    kind: if ms.is_task { SymbolKind::Task } else { SymbolKind::Fn },
                    title: format!("{owner}.{} -> {}", ms.name, ms.ret),
                    doc: ms.doc.clone(),
                    target,
                });
                return Some((ms.ret.clone(), MemberKind::Method));
            }
        }
        if let Some(ms) = self.schema.namespaces.get(owner).and_then(|fns| fns.iter().find(|m| m.name == field.name)) {
            self.references.push(ResolvedReference {
                span: field.span,
                ty: ms.ret.clone(),
                kind: SymbolKind::RustFn,
                title: format!("{owner}.{} -> {}", ms.name, ms.ret),
                doc: ms.doc.clone(),
                target: Some(ReferenceTarget::RustFn { name: format!("{owner}.{}", ms.name) }),
            });
            return Some((ms.ret.clone(), MemberKind::Native));
        }
        let (info, imported) = match self.components.get(owner) {
            Some(info) => (info, false),
            None => (self.imports.components.get(owner)?, true),
        };
        let (ty, span, doc, _) = info.fields.get(&field.name)?;
        self.references.push(ResolvedReference {
            span: field.span,
            ty: ty.clone(),
            kind: SymbolKind::Field,
            title: format!("{owner}.{}: {ty}", field.name),
            doc: doc.clone(),
            target: Some(if imported {
                ReferenceTarget::ScriptFile { file: span.file, span: *span }
            } else {
                ReferenceTarget::SameFile(*span)
            }),
        });
        Some((ty.clone(), MemberKind::Field))
    }

    /// The names `member_of` knows for `owner`, for the help of an error.
    fn members_of(&self, owner: &str) -> Vec<String> {
        let mut names = Vec::new();
        if let Some(cs) = self.schema.components.get(owner) {
            names.extend(cs.fields.iter().map(|f| f.name.clone()));
            names.extend(cs.methods.iter().map(|m| m.name.clone()));
        }
        if let Some(fns) = self.schema.namespaces.get(owner) {
            names.extend(fns.iter().map(|f| f.name.clone()));
        }
        if let Some(info) = self.components.get(owner).or_else(|| self.imports.components.get(owner)) {
            let mut fields: Vec<_> = info.fields.keys().cloned().collect();
            fields.sort();
            names.extend(fields);
        }
        names
    }

    /// `entity.Plate.down`: a field of the script of an entity.
    fn reads_script(&self, owner: &str, base: &Expr) -> bool {
        (self.components.contains_key(owner) || self.imports.components.contains_key(owner))
            && !self.schema.components.contains_key(owner)
            && matches!(base, Expr::Field { field, .. } if field.name == owner)
    }

    fn is_private(&self, owner: &str, field: &str) -> bool {
        let info = self.components.get(owner).or_else(|| self.imports.components.get(owner));
        info.and_then(|info| info.fields.get(field)).is_some_and(|(_, _, _, private)| *private)
    }

    fn is_component(&self, ctx: &BodyCtx, name: &str) -> bool {
        ctx.requires.contains(name)
            || self.schema.components.contains_key(name)
            || self.components.contains_key(name)
            || self.imports.components.contains_key(name)
    }

    fn unknown_member(&mut self, owner: &str, field: &Ident, called: bool, names: &[String]) {
        let (code, what) = if called { ("T0225", "function") } else { ("T0224", "field") };
        let mut error = Diagnostic::error(code, format!("{owner} has no {what} `{}`", field.name), field.span);
        if let Some(near) = closest(&field.name, names.iter().map(String::as_str)) {
            error = error.with_help(format!("Did you mean `{near}`?"));
        } else if !names.is_empty() && names.len() <= 12 {
            let list: Vec<String> = names.iter().map(|name| format!("`{name}`")).collect();
            error = error.with_help(format!("It has {}", list.join(", ")));
        }
        self.diagnostics.push(error);
    }

    /// A field that exists but that the game does not hand to the scripts:
    /// `get_component_field` answers for `Transform` and for the scripts.
    fn unreadable_field(&mut self, ctx: &BodyCtx, owner: &str, base: &Expr, field: &Ident) {
        let by_name = matches!(base, Expr::Ident(id) if id.name == owner);
        let script = self.components.contains_key(owner) || self.imports.components.contains_key(owner);
        let help = if owner == "Transform" {
            format!("Write the entity, the component and the field together: `target.Transform.{}`", field.name)
        } else if by_name && owner == ctx.owner_name {
            format!("Write `{}`: it is a field of this script", field.name)
        } else if script {
            format!("Say of which entity: `target.{owner}.{}`", field.name)
        } else {
            "Of an entity a script reads `Transform` and the fields of its script".to_owned()
        };
        self.diagnostics.push(
            Diagnostic::error(
                "T0226",
                format!("`{owner}.{}` cannot be read here: it would always be `none`", field.name),
                field.span,
            )
            .with_help(help),
        );
    }

    /// The event of a `send` or the request of an `ask`. One that is declared in a
    /// file this one does not import still arrives: scripts answer it by name.
    fn check_message(&mut self, ctx: &mut BodyCtx, message: &Expr) -> Type {
        if let Expr::Call { callee, args, .. } = message
            && let Expr::Ident(id) = callee.as_ref()
        {
            let known = self.events.contains_key(&id.name)
                || self.requests.contains_key(&id.name)
                || self.imports.events.contains_key(&id.name)
                || self.imports.requests.contains_key(&id.name);
            if !known {
                for a in args {
                    let _ = self.check_expr(ctx, &a.value);
                }
                return Type::Unknown;
            }
        }
        self.check_expr(ctx, message)
    }

    fn check_call(&mut self, ctx: &mut BodyCtx, callee: &Expr, args: &[CallArg], span: Span) -> Type {
        let given: Vec<Type> = args.iter().map(|a| self.check_expr(ctx, &a.value)).collect();

        match callee {
            Expr::Ident(id) => {
                // Event or request
                let message = self
                    .events
                    .get(&id.name)
                    .or_else(|| self.requests.get(&id.name).map(|(params, _)| params))
                    .or_else(|| self.imports.events.get(&id.name).map(|(params, _)| params))
                    .or_else(|| self.imports.requests.get(&id.name).map(|(params, _, _)| params))
                    .cloned();
                if let Some(params) = message {
                    self.check_args(&id.name, &params, args, &given, span);
                }
                if self.events.contains_key(&id.name) || self.imports.events.contains_key(&id.name) {
                    return Type::Named(id.name.clone());
                }
                if let Some((_, ret)) = self.requests.get(&id.name) {
                    return ret.clone();
                }
                if let Some((_, ret, _)) = self.imports.requests.get(&id.name) {
                    return ret.clone();
                }

                // Function/task local to the component or global or imported or builtin
                let mut target = self.fn_spans.get(&id.name).copied().map(ReferenceTarget::SameFile);
                let mut built_in = false;
                let found = self
                    .components
                    .get(&ctx.owner_name)
                    .or_else(|| self.systems.get(&ctx.owner_name))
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
                    .or_else(|| {
                        let schema = self.schema.functions.get(&id.name).cloned()?;
                        if !ctx.in_signal && self.schema.is_signal_only(&id.name) {
                            self.diagnostics.push(Diagnostic::error(
                                "T0225",
                                format!("`{}` works only in the signals and binds of a patch", id.name),
                                id.span,
                            ));
                        }
                        built_in = true;
                        Some(schema)
                    });

                if let Some(fn_s) = found {
                    if fn_s.is_task {
                        if !ctx.is_async {
                            self.diagnostics.push(Diagnostic::error(
                                "T0223",
                                format!("Task `{}` can be called only from a `state` or another `task`", id.name),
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
                    if !ctx.in_signal && fn_s.has_known_params() {
                        let params: Vec<(String, Type)> = fn_s.params.iter().map(|p| (p.name.clone(), p.ty.clone())).collect();
                        if built_in && fn_s.rust_source.is_none() && matches!(id.name.as_str(), "lerp" | "mix") {
                            // The two ends can be of any type that blends.
                            let ends: Vec<_> = params
                                .iter()
                                .enumerate()
                                .map(|(at, (name, ty))| (name.clone(), if at < 2 { Type::Unknown } else { ty.clone() }))
                                .collect();
                            self.check_args(&id.name, &ends, args, &given, span);
                            return self.check_mix(&id.name, args, &given);
                        }
                        self.check_args(&id.name, &params, args, &given, span);
                    }
                    return fn_s.ret;
                }
                if !ctx.in_signal && id.name != MISSING_NAME {
                    let mut error = Diagnostic::error("T0225", format!("There is no function `{}`", id.name), id.span);
                    let own = self.components.get(&ctx.owner_name).or_else(|| self.systems.get(&ctx.owner_name));
                    let names = own
                        .into_iter()
                        .flat_map(|info| info.methods.keys())
                        .chain(self.functions.keys())
                        .chain(self.imports.functions.keys())
                        .chain(self.schema.functions.keys())
                        .map(String::as_str);
                    if let Some(near) = closest(&id.name, names) {
                        error = error.with_help(format!("Did you mean `{near}`?"));
                    }
                    self.diagnostics.push(error);
                }
                Type::Unknown
            }
            Expr::Field { base, field, .. } => {
                let ret = self.check_field_access(ctx, base, field, true);
                if !ctx.in_signal {
                    let native = match base.as_ref() {
                        Expr::Ident(id) if ctx.lookup_local(&id.name).is_none() => {
                            let methods = self.schema.components.get(&id.name).map(|c| &c.methods);
                            methods
                                .or_else(|| self.schema.namespaces.get(&id.name))
                                .and_then(|fns| fns.iter().find(|f| f.name == field.name))
                                .filter(|f| f.has_known_params())
                                .map(|f| (format!("{}.{}", id.name, f.name), f.params.iter().map(|p| (p.name.clone(), p.ty.clone())).collect::<Vec<_>>()))
                        }
                        _ => None,
                    };
                    let native = native.or_else(|| {
                        let params = match (field.name.as_str(), self.type_of(base)?) {
                            ("get", Type::List(_)) => vec![("index".to_owned(), Type::Int)],
                            ("take", Type::List(_)) => vec![("count".to_owned(), Type::Int)],
                            (_, Type::List(_) | Type::Duration) if ret != Type::Unknown => Vec::new(),
                            _ => return None,
                        };
                        Some((field.name.clone(), params))
                    });
                    if let Some((name, params)) = native {
                        self.check_args(&name, &params, args, &given, span);
                    }
                }
                if let Expr::Ident(base_id) = base.as_ref() {
                    if let Some(cs) = self.schema.components.get(&base_id.name) {
                        if let Some(ms) = cs.methods.iter().find(|m| m.name == field.name) {
                            if ms.is_task {
                                if !ctx.is_async {
                                    self.diagnostics.push(Diagnostic::error(
                                        "T0223",
                                        format!("Task `{}.{}` needs an async context", base_id.name, field.name),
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

    /// The fields that `spawn` can write in a component, or `None` if it cannot put it on an
    /// entity: it can with Transform and with the components written in Tarsia.
    fn fields_to_spawn(&self, component: &str) -> Option<Vec<(String, Type)>> {
        if component == "Transform" {
            let transform = self.schema.components.get(component)?;
            return Some(transform.fields.iter().map(|field| (field.name.clone(), field.ty.clone())).collect());
        }
        let written = self.components.get(component).or_else(|| self.imports.components.get(component))?;
        Some(written.fields.iter().map(|(name, (ty, ..))| (name.clone(), ty.clone())).collect())
    }

    fn check_spawned_field(&mut self, component: &str, fields: &[(String, Type)], field: &Ident, value: &Expr, given: &Type) {
        let Some((_, wanted)) = fields.iter().find(|(name, _)| *name == field.name) else {
            let mut error = Diagnostic::error("T0231", format!("`{component}` has no field `{}`", field.name), field.span);
            if let Some(near) = closest(&field.name, fields.iter().map(|(name, _)| name.as_str())) {
                error = error.with_help(format!("Did you mean `{near}`?"));
            }
            self.diagnostics.push(error);
            return;
        };
        if !takes(wanted, given) {
            let error = format!("`{}` of `{component}` is `{wanted}`, found `{given}`", field.name);
            self.diagnostics.push(Diagnostic::error("T0229", error, value.span()));
        }
    }

    /// `Transform.position: here` or `score: 7` in `spawn Marker { … }`.
    fn check_override(&mut self, prefab: Option<&Ident>, field: &SpawnField, given: &Type) {
        let Some(prefab) = prefab else { return };
        // Of a prefab of the project the fields are not known.
        let own = self.fields_to_spawn(&prefab.name);
        match field.path.as_slice() {
            [name] => {
                let placed = own.as_ref().is_none_or(|own| !own.iter().any(|(field, _)| *field == name.name));
                if placed && matches!(name.name.as_str(), "position" | "rotation" | "scale") {
                    let transform = self.fields_to_spawn("Transform").unwrap_or_default();
                    self.check_spawned_field("Transform", &transform, name, &field.value, given);
                } else if let Some(own) = own {
                    self.check_spawned_field(&prefab.name, &own, name, &field.value, given);
                }
            }
            [component, name] if component.name == "Transform" || component.name == prefab.name => {
                self.record_component_ref(component);
                if let Some(fields) = self.fields_to_spawn(&component.name) {
                    self.check_spawned_field(&component.name, &fields, name, &field.value, given);
                }
            }
            _ if own.is_some() => {
                let path: Vec<&str> = field.path.iter().map(|part| part.name.as_str()).collect();
                self.diagnostics.push(
                    Diagnostic::error("T0231", format!("`spawn {}` cannot write `{}`", prefab.name, path.join(".")), field.span)
                        .with_help(format!("It writes the fields of Transform and those of `{}`", prefab.name)),
                );
            }
            _ => {}
        }
    }

    /// `Spark(life: 0.4s)` in `spawn { … }`.
    fn check_new_component(&mut self, id: &Ident, args: &[CallArg], given: &[Type], script: &mut Option<String>) {
        self.record_component_ref(id);
        let Some(fields) = self.fields_to_spawn(&id.name) else {
            self.diagnostics.push(
                Diagnostic::error("T0231", format!("`spawn` cannot put `{}` on an entity", id.name), id.span)
                    .with_help("It can with Transform and with a `component` written in Tarsia"),
            );
            return;
        };
        if id.name != "Transform" {
            if let Some(first) = script {
                self.diagnostics.push(
                    Diagnostic::error("T0231", format!("An entity runs one script: it has `{first}` already"), id.span)
                        .with_help("Put what both do in one component, or spawn two entities"),
                );
                return;
            }
            *script = Some(id.name.clone());
        }
        for (arg, given) in args.iter().zip(given) {
            match &arg.name {
                Some(name) => self.check_spawned_field(&id.name, &fields, name, &arg.value, given),
                None => {
                    let example = fields.iter().map(|(name, _)| name.as_str()).min().unwrap_or("field");
                    self.diagnostics.push(
                        Diagnostic::error("T0231", format!("Say which field of `{}` takes this value", id.name), arg.span)
                            .with_help(format!("Like `{}({example}: …)`", id.name)),
                    );
                }
            }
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
        // Checks that no `task` is recursive (directly or mutually) -> guarantees a flat zero-heap layout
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
                            format!("Recursion is not allowed in async tasks (`{node}` -> `{next}`)"),
                            span,
                        )
                        .with_help("Tarsia compiles tasks without a heap: use a `loop` instead of recursion"),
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
        // Reports the non-`initial` states that are never the target of `become`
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
                                format!("State `{}` in `{name}` is never reached by `become`", s.name.name),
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
