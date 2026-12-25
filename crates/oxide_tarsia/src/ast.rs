//! Abstract syntax tree (AST) of Tarsia with a span on every node and `Error` nodes for IDE recovery.

use crate::span::{FileId, Span};

#[derive(Debug, Clone)]
pub struct Ident {
    pub name: String,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct Module {
    pub file: FileId,
    pub uses: Vec<UseDecl>,
    pub items: Vec<Item>,
}

#[derive(Debug, Clone)]
pub struct UseDecl {
    pub path: Vec<Ident>,
    pub names: Vec<Ident>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct Attribute {
    pub name: Ident,
    pub args: Vec<Expr>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub enum TypeExpr {
    Named {
        name: Ident,
        generics: Vec<TypeExpr>,
        span: Span,
    },
    Optional {
        inner: Box<TypeExpr>,
        span: Span,
    },
    List {
        inner: Box<TypeExpr>,
        span: Span,
    },
    Map {
        key: Box<TypeExpr>,
        value: Box<TypeExpr>,
        span: Span,
    },
    Error(Span),
}

impl TypeExpr {
    pub fn span(&self) -> Span {
        match self {
            Self::Named { span, .. }
            | Self::Optional { span, .. }
            | Self::List { span, .. }
            | Self::Map { span, .. }
            | Self::Error(span) => *span,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Param {
    pub name: Ident,
    pub ty: TypeExpr,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub enum Item {
    Component(ComponentDecl),
    System(SystemDecl),
    Patch(PatchDecl),
    Interface(InterfaceDecl),
    Struct(StructDecl),
    Enum(EnumDecl),
    Event(EventDecl),
    Request(RequestDecl),
    Fn(FnDecl),
    Task(TaskDecl),
    Error(Span),
}

#[derive(Debug, Clone)]
pub struct ComponentDecl {
    pub is_pub: bool,
    pub doc: Option<String>,
    pub name: Ident,
    pub requires: Vec<Ident>,
    pub implements: Vec<Ident>,
    pub members: Vec<Member>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct SystemDecl {
    pub is_pub: bool,
    pub doc: Option<String>,
    pub name: Ident,
    pub members: Vec<Member>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct PatchDecl {
    pub is_pub: bool,
    pub doc: Option<String>,
    /// Item attributes, e.g. `@persistent` (game scope instead of level scope).
    pub attrs: Vec<Attribute>,
    pub name: Ident,
    pub members: Vec<Member>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct InterfaceDecl {
    pub is_pub: bool,
    pub doc: Option<String>,
    pub name: Ident,
    pub items: Vec<InterfaceItem>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub enum InterfaceItem {
    Event(EventDecl),
    Request(RequestDecl),
}

#[derive(Debug, Clone)]
pub struct StructDecl {
    pub is_pub: bool,
    pub doc: Option<String>,
    pub name: Ident,
    pub fields: Vec<FieldDecl>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct EnumDecl {
    pub is_pub: bool,
    pub doc: Option<String>,
    pub name: Ident,
    pub variants: Vec<EnumVariant>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct EnumVariant {
    pub name: Ident,
    pub fields: Vec<Param>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct EventDecl {
    pub is_pub: bool,
    pub doc: Option<String>,
    pub name: Ident,
    pub params: Vec<Param>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct RequestDecl {
    pub is_pub: bool,
    pub doc: Option<String>,
    pub name: Ident,
    pub params: Vec<Param>,
    pub ret_ty: TypeExpr,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub enum Member {
    Field(FieldDecl),
    Signal(SignalDecl),
    Bind(BindDecl),
    State(StateDecl),
    Handler(HandlerDecl),
    Fn(FnDecl),
    Task(TaskDecl),
    Error(Span),
}

#[derive(Debug, Clone)]
pub struct SignalDecl {
    pub doc: Option<String>,
    pub attrs: Vec<Attribute>,
    pub name: Ident,
    pub ty: Option<TypeExpr>,
    pub expr: Expr,
    pub span: Span,
}

impl PatchDecl {
    /// `@persistent`: the patch belongs to the game and survives level changes.
    pub fn is_persistent(&self) -> bool {
        self.attrs.iter().any(|attr| attr.name.name == "persistent")
    }
}

#[derive(Debug, Clone)]
pub struct BindDecl {
    pub doc: Option<String>,
    pub attrs: Vec<Attribute>,
    pub target: Expr,
    pub expr: Expr,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct FieldDecl {
    pub is_private: bool,
    pub doc: Option<String>,
    pub attrs: Vec<Attribute>,
    pub name: Ident,
    pub ty: TypeExpr,
    pub default: Option<Expr>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct StateDecl {
    pub is_initial: bool,
    pub doc: Option<String>,
    pub name: Ident,
    pub params: Vec<Param>,
    pub body: Block,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct HandlerDecl {
    pub doc: Option<String>,
    pub event: Ident,
    pub params: Vec<Ident>,
    pub ret_ty: Option<TypeExpr>,
    pub body: Block,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct FnDecl {
    pub is_pub: bool,
    pub doc: Option<String>,
    pub name: Ident,
    pub params: Vec<Param>,
    pub ret_ty: Option<TypeExpr>,
    pub requires: Vec<Ident>,
    pub body: Block,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct TaskDecl {
    pub is_pub: bool,
    pub doc: Option<String>,
    pub name: Ident,
    pub params: Vec<Param>,
    pub ret_ty: Option<TypeExpr>,
    pub requires: Vec<Ident>,
    pub body: Block,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    pub tail_expr: Option<Box<Expr>>,
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssignOp {
    Assign,
    AddAssign,
    SubAssign,
    MulAssign,
    DivAssign,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForMode {
    Seq,
    Sync(Option<u32>),
    Race(Option<u32>),
}

#[derive(Debug, Clone)]
pub enum ForPattern {
    Ident(Ident),
    Tuple(Vec<ForBinding>, Span),
}

#[derive(Debug, Clone)]
pub struct ForBinding {
    pub is_mut: bool,
    pub name: Ident,
    pub ty: TypeExpr,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub enum ForIter {
    Expr(Expr),
    Over {
        duration: Expr,
        ease: Option<Expr>,
        span: Span,
    },
    Query(EntityQuery),
}

#[derive(Debug, Clone)]
pub struct EntityQuery {
    pub terms: Vec<QueryTerm>,
    pub without: Vec<Ident>,
    pub within: Option<(Box<Expr>, Box<Expr>)>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct QueryTerm {
    pub is_mut: bool,
    pub component: Ident,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub enum WaitKind {
    Duration(Expr),
    Tick,
    Forever,
    Until(Expr),
}

#[derive(Debug, Clone)]
pub enum Stmt {
    Let {
        is_mut: bool,
        name: Ident,
        ty: Option<TypeExpr>,
        value: Expr,
        else_block: Option<Block>,
        span: Span,
    },
    IfLet {
        name: Ident,
        value: Expr,
        then_block: Block,
        else_block: Option<Block>,
        span: Span,
    },
    Assign {
        target: Expr,
        op: AssignOp,
        value: Expr,
        span: Span,
    },
    If {
        cond: Expr,
        then_block: Block,
        else_block: Option<Block>,
        span: Span,
    },
    Loop {
        body: Block,
        span: Span,
    },
    While {
        cond: Expr,
        body: Block,
        span: Span,
    },
    For {
        mode: ForMode,
        pattern: ForPattern,
        iter: ForIter,
        body: Block,
        else_block: Option<Block>,
        span: Span,
    },
    When {
        binding: Option<Ident>,
        cond: Expr,
        body: Block,
        span: Span,
    },
    Sustained {
        cond: Expr,
        body: Block,
        span: Span,
    },
    Wait {
        kind: WaitKind,
        span: Span,
    },
    Become {
        state: Ident,
        args: Vec<CallArg>,
        span: Span,
    },
    Race {
        branches: Vec<Block>,
        span: Span,
    },
    Sync {
        branches: Vec<Block>,
        span: Span,
    },
    Defer {
        body: Block,
        span: Span,
    },
    Send {
        event: Expr,
        target: Option<Expr>,
        span: Span,
    },
    Return {
        value: Option<Expr>,
        span: Span,
    },
    Break(Span),
    Continue(Span),
    Despawn {
        target: Expr,
        span: Span,
    },
    Expr {
        expr: Expr,
        span: Span,
    },
    Error(Span),
}

#[derive(Debug, Clone)]
pub struct CallArg {
    pub name: Option<Ident>,
    pub value: Expr,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct SpawnField {
    pub path: Vec<Ident>,
    pub value: Expr,
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnaryOp {
    Neg,
    Not,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinaryOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
}

/// What `spawn` puts in the world.
#[derive(Debug, Clone)]
pub enum SpawnWhat {
    /// `spawn Orc`: an actor by its name, or a component written in Tarsia.
    Name(Ident),
    /// `spawn "enemies/orc.oxactor"`.
    Path(String, Span),
    /// `spawn (self.kind)`: the actor a value names.
    Value(Box<Expr>),
}

impl SpawnWhat {
    pub fn span(&self) -> Span {
        match self {
            Self::Name(name) => name.span,
            Self::Path(_, span) => *span,
            Self::Value(value) => value.span(),
        }
    }
}

#[derive(Debug, Clone)]
pub enum Expr {
    Int(i64, Span),
    Float(f32, Span),
    Duration(f32, Span),
    Angle(f32, Span),
    String(String, Span),
    Bool(bool, Span),
    None(Span),
    Ident(Ident),
    List(Vec<Expr>, Span),
    Range {
        start: Box<Expr>,
        end: Box<Expr>,
        inclusive: bool,
        span: Span,
    },
    Unary {
        op: UnaryOp,
        expr: Box<Expr>,
        span: Span,
    },
    Binary {
        left: Box<Expr>,
        op: BinaryOp,
        right: Box<Expr>,
        span: Span,
    },
    Try {
        expr: Box<Expr>,
        span: Span,
    },
    Coalesce {
        left: Box<Expr>,
        right: Box<Expr>,
        span: Span,
    },
    Field {
        base: Box<Expr>,
        field: Ident,
        span: Span,
    },
    Call {
        callee: Box<Expr>,
        args: Vec<CallArg>,
        span: Span,
    },
    Ask {
        request: Box<Expr>,
        target: Box<Expr>,
        span: Span,
    },
    Spawn {
        /// `None`: an entity made of `components`.
        what: Option<SpawnWhat>,
        fields: Vec<SpawnField>,
        components: Vec<Expr>,
        span: Span,
    },
    EntitiesQuery(EntityQuery),
    If {
        cond: Box<Expr>,
        then_block: Block,
        else_block: Option<Block>,
        span: Span,
    },
    Block(Block),
    Error(Span),
}

impl Expr {
    pub fn span(&self) -> Span {
        match self {
            Self::Int(_, s)
            | Self::Float(_, s)
            | Self::Duration(_, s)
            | Self::Angle(_, s)
            | Self::String(_, s)
            | Self::Bool(_, s)
            | Self::None(s)
            | Self::List(_, s)
            | Self::Range { span: s, .. }
            | Self::Unary { span: s, .. }
            | Self::Binary { span: s, .. }
            | Self::Try { span: s, .. }
            | Self::Coalesce { span: s, .. }
            | Self::Field { span: s, .. }
            | Self::Call { span: s, .. }
            | Self::Ask { span: s, .. }
            | Self::Spawn { span: s, .. }
            | Self::If { span: s, .. }
            | Self::Error(s) => *s,
            Self::Ident(id) => id.span,
            Self::EntitiesQuery(q) => q.span,
            Self::Block(b) => b.span,
        }
    }
}

pub fn eval_const_f32(expr: &Expr) -> Option<f32> {
    match expr {
        Expr::Float(v, _) | Expr::Duration(v, _) | Expr::Angle(v, _) => Some(*v),
        Expr::Int(v, _) => Some(*v as f32),
        Expr::Unary { op: UnaryOp::Neg, expr, .. } => eval_const_f32(expr).map(|v| -v),
        _ => None,
    }
}

pub fn extract_field_attrs(attrs: &[Attribute]) -> (Option<String>, Option<(f32, f32)>, Option<String>) {
    let mut unit = None;
    let mut range = None;
    let mut cvar = None;
    for attr in attrs {
        match attr.name.name.as_str() {
            "unit" => {
                if let Some(Expr::String(u, _)) = attr.args.first() {
                    unit = Some(u.clone());
                }
            }
            "range" => {
                if let Some(Expr::Range { start, end, .. }) = attr.args.first() {
                    if let (Some(a), Some(b)) = (eval_const_f32(start), eval_const_f32(end)) {
                        range = Some((a, b));
                    }
                }
            }
            "cvar" => {
                if let Some(Expr::String(name, _)) = attr.args.first() {
                    let norm = name.trim().to_ascii_lowercase();
                    if !norm.is_empty() {
                        cvar = Some(norm);
                    }
                }
            }
            _ => {}
        }
    }
    (unit, range, cvar)
}
