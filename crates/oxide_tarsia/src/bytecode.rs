//! Typed register bytecode (`.oxbc`) and full compiler from the Tarsia AST.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::ast::*;
use crate::vm::{Value, WatchKind};

pub const OXBC_MAGIC: &[u8; 4] = b"OXBC";
pub const OXBC_VERSION: u32 = 4;

pub type Reg = u16;

/// Names that compile to their own text, for the natives of `audio`,
/// `music`, `level`, `lfo` and `camera`.
const LIVE_SYMBOLS: &[&str] = &[
    "Low", "Mid", "High", "sine", "triangle", "saw", "square", "random", "now", "next_beat", "next_bar", "end",
    "ThirdPerson", "TopDown", "PointAndClick",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Op {
    LoadConst { dst: Reg, idx: u32 },
    Move { dst: Reg, src: Reg },
    Neg { dst: Reg, src: Reg },
    Not { dst: Reg, src: Reg },
    IsSome { dst: Reg, src: Reg },
    Add { dst: Reg, a: Reg, b: Reg },
    Sub { dst: Reg, a: Reg, b: Reg },
    Mul { dst: Reg, a: Reg, b: Reg },
    Div { dst: Reg, a: Reg, b: Reg },
    Rem { dst: Reg, a: Reg, b: Reg },
    Eq { dst: Reg, a: Reg, b: Reg },
    Ne { dst: Reg, a: Reg, b: Reg },
    Lt { dst: Reg, a: Reg, b: Reg },
    Le { dst: Reg, a: Reg, b: Reg },
    Gt { dst: Reg, a: Reg, b: Reg },
    Ge { dst: Reg, a: Reg, b: Reg },
    Jump { target: u32 },
    JumpIfFalse { cond: Reg, target: u32 },
    JumpIfNone { val: Reg, target: u32 },
    GetSelfField { dst: Reg, name_idx: u32 },
    SetSelfField { name_idx: u32, src: Reg },
    GetSelfEntity { dst: Reg },
    MakeList { dst: Reg, start: Reg, count: u16 },
    MakeRange { dst: Reg, start: Reg, end: Reg, inclusive: bool },
    ListLen { dst: Reg, list: Reg },
    ListGet { dst: Reg, list: Reg, idx: Reg },
    GetField { dst: Reg, base: Reg, comp_idx: u32, field_idx: u32 },
    SetField { base: Reg, comp_idx: u32, field_idx: u32, src: Reg },
    QueryEntities {
        dst: Reg,
        with_start: u32,
        with_count: u16,
        without_start: u32,
        without_count: u16,
        radius_reg: Option<Reg>,
        origin_reg: Option<Reg>,
    },
    CallNative { dst: Reg, name_idx: u32, args_start: Reg, arg_count: u8 },
    CallFn { dst: Reg, fn_idx: u16, args_start: Reg, arg_count: u8 },
    RegisterWatch { kind: WatchKind, cond_pc: u32, body_pc: u32, after_pc: u32 },
    UnregisterWatch,
    PushDefer { defer_pc: u32 },
    PopAndRunDefer,
    SpawnParallel { is_race: bool, branches_start: u32, branch_count: u16, resume_pc: u32 },
    WaitTick,
    WaitDuration { secs_reg: Reg },
    WaitForever,
    BecomeState { state_id: u16, args_start: Reg, arg_count: u8 },
    EmitSend { event_idx: u32, args_start: Reg, arg_count: u8, target_reg: Option<Reg> },
    EmitAsk { dst: Reg, req_idx: u32, args_start: Reg, arg_count: u8, target_reg: Reg },
    EmitSpawn { dst: Reg, prefab_idx: Option<u32>, fields_start: u32, field_count: u16 },
    EmitDespawn { target_reg: Reg },
    Return { src: Option<Reg> },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompiledState {
    pub id: u16,
    pub name: String,
    pub is_initial: bool,
    pub entry_pc: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompiledField {
    pub name: String,
    pub default: Value,
    pub is_private: bool,
    #[serde(default)]
    pub doc: Option<String>,
    #[serde(default)]
    pub unit: Option<String>,
    #[serde(default)]
    pub range: Option<(f32, f32)>,
    #[serde(default)]
    pub cvar: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompiledFn {
    pub name: String,
    pub entry_pc: u32,
    pub reg_count: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompiledUnit {
    pub name: String,
    /// Content path of the `.ox` that declares it, filled by
    /// [`crate::project::TarsiaProject::check_and_compile`]: packaged games have no sources to read it from.
    pub script: String,
    pub is_system: bool,
    /// A Live `patch`: a system whose signals (fields) are written every
    /// frame by the patch runtime; it can be disabled.
    #[serde(default)]
    pub is_patch: bool,
    pub fields: Vec<CompiledField>,
    pub states: Vec<CompiledState>,
    pub functions: Vec<CompiledFn>,
    pub handlers: HashMap<String, u32>,
    pub code: Vec<Op>,
    pub constants: Vec<Value>,
    pub strings: Vec<String>,
    pub branch_pcs: Vec<u32>,
    pub spawn_fields: Vec<(u32, Reg)>,
    pub reg_count: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BytecodeModule {
    pub version: u32,
    pub units: Vec<CompiledUnit>,
    /// Signals and binds of the Live patches (evaluated every frame).
    #[serde(default)]
    pub patches: Vec<crate::live::PatchProgram>,
}

impl BytecodeModule {
    pub fn compile(module: &Module) -> Self {
        Self::compile_project(std::slice::from_ref(module))
    }

    pub fn compile_project(modules: &[Module]) -> Self {
        let mut shared_fns: Vec<&FnDecl> = Vec::new();
        let mut shared_tasks: Vec<&TaskDecl> = Vec::new();

        for m in modules {
            for item in &m.items {
                match item {
                    Item::Fn(f) => shared_fns.push(f),
                    Item::Task(t) => shared_tasks.push(t),
                    _ => {}
                }
            }
        }

        let mut units = Vec::new();
        let mut patches = Vec::new();
        for m in modules {
            for item in &m.items {
                match item {
                    Item::Patch(p) => {
                        let mut unit = compile_unit(&p.name.name, true, &[], &p.members, &shared_fns, &shared_tasks);
                        unit.is_patch = true;
                        units.push(unit);
                        patches.push(crate::live::compile_patch(p).0);
                    }
                    Item::Component(c) => units.push(compile_unit(
                        &c.name.name,
                        false,
                        &c.requires,
                        &c.members,
                        &shared_fns,
                        &shared_tasks,
                    )),
                    Item::System(s) => units.push(compile_unit(
                        &s.name.name,
                        true,
                        &[],
                        &s.members,
                        &shared_fns,
                        &shared_tasks,
                    )),
                    _ => {}
                }
            }
        }
        Self {
            version: OXBC_VERSION,
            units,
            patches,
        }
    }

    pub fn to_oxbc_bytes(&self) -> Result<Vec<u8>, String> {
        let json = serde_json::to_vec(self).map_err(|e| e.to_string())?;
        let mut out = Vec::with_capacity(8 + json.len());
        out.extend_from_slice(OXBC_MAGIC);
        out.extend_from_slice(&OXBC_VERSION.to_le_bytes());
        out.extend_from_slice(&json);
        Ok(out)
    }

    pub fn from_oxbc_bytes(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() < 8 || &bytes[0..4] != OXBC_MAGIC {
            return Err("Invalid OXBC header".to_string());
        }
        let ver = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
        if ver != OXBC_VERSION {
            return Err(format!("Unsupported OXBC version: {ver} (expected {OXBC_VERSION})"));
        }
        serde_json::from_slice(&bytes[8..]).map_err(|e| e.to_string())
    }
}

fn compile_unit(
    name: &str,
    is_system: bool,
    requires: &[Ident],
    members: &[Member],
    shared_fns: &[&FnDecl],
    shared_tasks: &[&TaskDecl],
) -> CompiledUnit {
    let mut compiler = UnitCompiler {
        code: Vec::new(),
        constants: Vec::new(),
        strings: Vec::new(),
        branch_pcs: Vec::new(),
        spawn_fields: Vec::new(),
        locals: HashMap::new(),
        self_fields: HashSet::new(),
        requires: requires.iter().map(|r| r.name.clone()).collect(),
        state_ids: HashMap::new(),
        fn_ids: HashMap::new(),
        functions: Vec::new(),
        loop_stack: Vec::new(),
        next_reg: 0,
        max_reg: 0,
    };

    let mut fields = Vec::new();
    let mut states = Vec::new();
    let mut handlers = HashMap::new();

    for m in members {
        // The signals of a patch are fields: states and handlers read them.
        if let Member::Signal(sig) = m {
            compiler.self_fields.insert(sig.name.name.clone());
            fields.push(CompiledField {
                name: sig.name.name.clone(),
                default: Value::Float(0.0),
                is_private: false,
                doc: sig.doc.clone(),
                unit: None,
                range: None,
                cvar: None,
            });
        }
        if let Member::Field(f) = m {
            let mut def = f.default.as_ref().map(eval_const).unwrap_or(Value::None);
            if let Value::Float(v) = def {
                if let TypeExpr::Named { name, .. } = &f.ty {
                    if name.name == "duration" {
                        def = Value::Duration(v);
                    } else if name.name == "angle" {
                        def = Value::Angle(v);
                    }
                }
            }
            let (unit, range, cvar) = crate::ast::extract_field_attrs(&f.attrs);
            compiler.self_fields.insert(f.name.name.clone());
            fields.push(CompiledField {
                name: f.name.name.clone(),
                default: def,
                is_private: f.is_private,
                doc: f.doc.clone(),
                unit,
                range,
                cvar,
            });
        }
    }

    let mut next_state_id = 0u16;
    for m in members {
        if let Member::State(st) = m {
            compiler.state_ids.insert(st.name.name.clone(), next_state_id);
            next_state_id += 1;
        }
    }

    // Reserves the IDs of all shared and local fn/tasks
    let mut all_fns: Vec<(&str, &[Param], &Block)> = Vec::new();
    for f in shared_fns {
        all_fns.push((&f.name.name, &f.params, &f.body));
    }
    for t in shared_tasks {
        all_fns.push((&t.name.name, &t.params, &t.body));
    }
    for m in members {
        match m {
            Member::Fn(f) => all_fns.push((&f.name.name, &f.params, &f.body)),
            Member::Task(t) => all_fns.push((&t.name.name, &t.params, &t.body)),
            _ => {}
        }
    }

    for (idx, (fname, _, _)) in all_fns.iter().enumerate() {
        compiler.fn_ids.insert((*fname).to_string(), idx as u16);
    }

    // Compiles all fn/tasks (skipped on direct execution of the states)
    for (fname, params, body) in &all_fns {
        let entry_pc = compiler.code.len() as u32;
        compiler.locals.clear();
        compiler.next_reg = 0;
        let saved_max = compiler.max_reg;
        compiler.max_reg = 0;
        for p in *params {
            let r = compiler.alloc_reg();
            compiler.locals.insert(p.name.name.clone(), r);
        }
        let tail = compiler.compile_block(body);
        compiler.emit(Op::Return { src: tail });
        let fn_regs = compiler.max_reg.max(1);
        compiler.max_reg = saved_max.max(fn_regs);
        compiler.functions.push(CompiledFn {
            name: (*fname).to_string(),
            entry_pc,
            reg_count: fn_regs,
        });
    }

    for m in members {
        match m {
            Member::State(st) => {
                let id = compiler.state_ids[&st.name.name];
                let entry_pc = compiler.code.len() as u32;
                compiler.locals.clear();
                compiler.next_reg = 0;
                for p in &st.params {
                    let r = compiler.alloc_reg();
                    compiler.locals.insert(p.name.name.clone(), r);
                }
                compiler.compile_block(&st.body);
                compiler.emit(Op::WaitForever);
                states.push(CompiledState {
                    id,
                    name: st.name.name.clone(),
                    is_initial: st.is_initial,
                    entry_pc,
                });
            }
            Member::Handler(h) => {
                let entry_pc = compiler.code.len() as u32;
                compiler.locals.clear();
                compiler.next_reg = 0;
                for p in &h.params {
                    let r = compiler.alloc_reg();
                    compiler.locals.insert(p.name.clone(), r);
                }
                let tail = compiler.compile_block(&h.body);
                compiler.emit(Op::Return { src: tail });
                handlers.insert(h.event.name.clone(), entry_pc);
            }
            _ => {}
        }
    }

    CompiledUnit {
        name: name.to_string(),
        script: String::new(),
        is_system,
        is_patch: false,
        fields,
        states,
        functions: compiler.functions,
        handlers,
        code: compiler.code,
        constants: compiler.constants,
        strings: compiler.strings,
        branch_pcs: compiler.branch_pcs,
        spawn_fields: compiler.spawn_fields,
        reg_count: compiler.max_reg.max(4),
    }
}

struct LoopScope {
    continue_pc: u32,
    break_jumps: Vec<usize>,
}

struct UnitCompiler {
    code: Vec<Op>,
    constants: Vec<Value>,
    strings: Vec<String>,
    branch_pcs: Vec<u32>,
    spawn_fields: Vec<(u32, Reg)>,
    locals: HashMap<String, Reg>,
    self_fields: HashSet<String>,
    requires: HashSet<String>,
    state_ids: HashMap<String, u16>,
    fn_ids: HashMap<String, u16>,
    functions: Vec<CompiledFn>,
    loop_stack: Vec<LoopScope>,
    next_reg: Reg,
    max_reg: Reg,
}

impl UnitCompiler {
    fn alloc_reg(&mut self) -> Reg {
        let r = self.next_reg;
        self.next_reg += 1;
        self.max_reg = self.max_reg.max(self.next_reg);
        r
    }

    fn emit(&mut self, op: Op) -> usize {
        let idx = self.code.len();
        self.code.push(op);
        idx
    }

    fn patch_jump(&mut self, op_idx: usize, target_pc: u32) {
        match &mut self.code[op_idx] {
            Op::Jump { target }
            | Op::JumpIfFalse { target, .. }
            | Op::JumpIfNone { target, .. } => *target = target_pc,
            _ => {}
        }
    }

    fn intern_const(&mut self, val: Value) -> u32 {
        let idx = self.constants.len() as u32;
        self.constants.push(val);
        idx
    }

    fn intern_str(&mut self, s: &str) -> u32 {
        if let Some(pos) = self.strings.iter().position(|x| x == s) {
            return pos as u32;
        }
        let idx = self.strings.len() as u32;
        self.strings.push(s.to_string());
        idx
    }

    fn compile_block(&mut self, block: &Block) -> Option<Reg> {
        let mut defer_count = 0usize;
        for s in &block.stmts {
            if matches!(s, Stmt::Defer { .. }) {
                defer_count += 1;
            }
            self.compile_stmt(s);
        }
        let tail = block.tail_expr.as_ref().map(|e| self.compile_expr(e));
        for _ in 0..defer_count {
            self.emit(Op::PopAndRunDefer);
        }
        tail
    }

    fn compile_subprogram_expr(&mut self, expr: &Expr) -> u32 {
        let skip = self.emit(Op::Jump { target: 0 });
        let entry = self.code.len() as u32;
        let r = self.compile_expr(expr);
        self.emit(Op::Return { src: Some(r) });
        let after = self.code.len() as u32;
        self.patch_jump(skip, after);
        entry
    }

    fn compile_subprogram_block(&mut self, block: &Block, initial_binding: Option<&str>) -> u32 {
        let skip = self.emit(Op::Jump { target: 0 });
        let entry = self.code.len() as u32;
        let saved_locals = self.locals.clone();
        if let Some(b) = initial_binding {
            self.locals.insert(b.to_string(), 0);
        }
        let r = self.compile_block(block);
        self.emit(Op::Return { src: r });
        self.locals = saved_locals;
        let after = self.code.len() as u32;
        self.patch_jump(skip, after);
        entry
    }

    fn compile_stmt(&mut self, stmt: &Stmt) {
        match stmt {
            Stmt::Let { name, value, else_block, .. } => {
                let v = self.compile_expr(value);
                if let Some(eb) = else_block {
                    let ok_jmp = self.emit(Op::JumpIfNone { val: v, target: 0 });
                    let skip_else = self.emit(Op::Jump { target: 0 });
                    let else_pc = self.code.len() as u32;
                    self.patch_jump(ok_jmp, else_pc);
                    self.compile_block(eb);
                    let after_pc = self.code.len() as u32;
                    self.patch_jump(skip_else, after_pc);
                }
                let dst = self.alloc_reg();
                self.emit(Op::Move { dst, src: v });
                self.locals.insert(name.name.clone(), dst);
            }
            Stmt::IfLet { name, value, then_block, else_block, .. } => {
                let v = self.compile_expr(value);
                let jn = self.emit(Op::JumpIfNone { val: v, target: 0 });
                let saved = self.locals.clone();
                let dst = self.alloc_reg();
                self.emit(Op::Move { dst, src: v });
                self.locals.insert(name.name.clone(), dst);
                self.compile_block(then_block);
                self.locals = saved;
                if let Some(eb) = else_block {
                    let jmp_end = self.emit(Op::Jump { target: 0 });
                    let else_pc = self.code.len() as u32;
                    self.patch_jump(jn, else_pc);
                    self.compile_block(eb);
                    let end_pc = self.code.len() as u32;
                    self.patch_jump(jmp_end, end_pc);
                } else {
                    let end_pc = self.code.len() as u32;
                    self.patch_jump(jn, end_pc);
                }
            }
            Stmt::Assign { target, op, value, .. } => {
                let rhs = self.compile_expr(value);
                match target {
                    Expr::Ident(id) => {
                        if self.self_fields.contains(&id.name) {
                            let nidx = self.intern_str(&id.name);
                            if *op == AssignOp::Assign {
                                self.emit(Op::SetSelfField { name_idx: nidx, src: rhs });
                            } else {
                                let cur = self.alloc_reg();
                                self.emit(Op::GetSelfField { dst: cur, name_idx: nidx });
                                let res = self.emit_bin_op(*op, cur, rhs);
                                self.emit(Op::SetSelfField { name_idx: nidx, src: res });
                            }
                            return;
                        }
                        if let Some(&reg) = self.locals.get(&id.name) {
                            if *op == AssignOp::Assign {
                                self.emit(Op::Move { dst: reg, src: rhs });
                            } else {
                                let res = self.emit_bin_op(*op, reg, rhs);
                                self.emit(Op::Move { dst: reg, src: res });
                            }
                        }
                    }
                    Expr::Field { base, field, .. } => {
                        let (base_reg, comp_name) = self.resolve_component_base(base);
                        let comp_idx = self.intern_str(&comp_name);
                        let field_idx = self.intern_str(&field.name);
                        if *op == AssignOp::Assign {
                            self.emit(Op::SetField {
                                base: base_reg,
                                comp_idx,
                                field_idx,
                                src: rhs,
                            });
                        } else {
                            let cur = self.alloc_reg();
                            self.emit(Op::GetField {
                                dst: cur,
                                base: base_reg,
                                comp_idx,
                                field_idx,
                            });
                            let res = self.emit_bin_op(*op, cur, rhs);
                            self.emit(Op::SetField {
                                base: base_reg,
                                comp_idx,
                                field_idx,
                                src: res,
                            });
                        }
                    }
                    _ => {}
                }
            }
            Stmt::If { cond, then_block, else_block, .. } => {
                let c = self.compile_expr(cond);
                let jf = self.emit(Op::JumpIfFalse { cond: c, target: 0 });
                self.compile_block(then_block);
                if let Some(eb) = else_block {
                    let jmp_end = self.emit(Op::Jump { target: 0 });
                    let else_pc = self.code.len() as u32;
                    self.patch_jump(jf, else_pc);
                    self.compile_block(eb);
                    let end_pc = self.code.len() as u32;
                    self.patch_jump(jmp_end, end_pc);
                } else {
                    let end_pc = self.code.len() as u32;
                    self.patch_jump(jf, end_pc);
                }
            }
            Stmt::Loop { body, .. } => {
                let start_pc = self.code.len() as u32;
                self.loop_stack.push(LoopScope {
                    continue_pc: start_pc,
                    break_jumps: Vec::new(),
                });
                self.compile_block(body);
                self.emit(Op::Jump { target: start_pc });
                let end_pc = self.code.len() as u32;
                if let Some(scope) = self.loop_stack.pop() {
                    for bj in scope.break_jumps {
                        self.patch_jump(bj, end_pc);
                    }
                }
            }
            Stmt::While { cond, body, .. } => {
                let start_pc = self.code.len() as u32;
                self.loop_stack.push(LoopScope {
                    continue_pc: start_pc,
                    break_jumps: Vec::new(),
                });
                let c = self.compile_expr(cond);
                let jf = self.emit(Op::JumpIfFalse { cond: c, target: 0 });
                self.compile_block(body);
                self.emit(Op::Jump { target: start_pc });
                let end_pc = self.code.len() as u32;
                self.patch_jump(jf, end_pc);
                if let Some(scope) = self.loop_stack.pop() {
                    for bj in scope.break_jumps {
                        self.patch_jump(bj, end_pc);
                    }
                }
            }
            Stmt::For { pattern, iter, body, else_block, .. } => {
                self.compile_for(pattern, iter, body, else_block.as_ref());
            }
            Stmt::When { binding, cond, body, .. } => {
                let cond_pc = self.compile_subprogram_expr(cond);
                let body_pc = self.compile_subprogram_block(
                    body,
                    binding.as_ref().map(|b| b.name.as_str()),
                );
                self.emit(Op::RegisterWatch {
                    kind: WatchKind::When,
                    cond_pc,
                    body_pc,
                    after_pc: 0,
                });
            }
            Stmt::Sustained { cond, body, .. } => {
                let cond_pc = self.compile_subprogram_expr(cond);
                let watch_op = self.emit(Op::RegisterWatch {
                    kind: WatchKind::Sustained,
                    cond_pc,
                    body_pc: 0,
                    after_pc: 0,
                });
                let c_reg = self.compile_expr(cond);
                let skip = self.emit(Op::JumpIfFalse { cond: c_reg, target: 0 });
                self.compile_block(body);
                let after_pc = self.code.len() as u32;
                self.patch_jump(skip, after_pc);
                self.emit(Op::UnregisterWatch);
                let end_pc = self.code.len() as u32;
                if let Op::RegisterWatch { after_pc: ap, .. } = &mut self.code[watch_op] {
                    *ap = end_pc;
                }
            }
            Stmt::Defer { body, .. } => {
                let defer_pc = self.compile_subprogram_block(body, None);
                self.emit(Op::PushDefer { defer_pc });
            }
            Stmt::Race { branches, .. } | Stmt::Sync { branches, .. } => {
                let is_race = matches!(stmt, Stmt::Race { .. });
                let branches_start = self.branch_pcs.len() as u32;
                for b in branches {
                    let bpc = self.compile_subprogram_block(b, None);
                    self.branch_pcs.push(bpc);
                }
                let spawn_op = self.emit(Op::SpawnParallel {
                    is_race,
                    branches_start,
                    branch_count: branches.len() as u16,
                    resume_pc: 0,
                });
                let resume = self.code.len() as u32;
                if let Op::SpawnParallel { resume_pc, .. } = &mut self.code[spawn_op] {
                    *resume_pc = resume;
                }
            }
            Stmt::Wait { kind, .. } => match kind {
                WaitKind::Tick => {
                    self.emit(Op::WaitTick);
                }
                WaitKind::Forever => {
                    self.emit(Op::WaitForever);
                }
                WaitKind::Duration(e) => {
                    let r = self.compile_expr(e);
                    self.emit(Op::WaitDuration { secs_reg: r });
                }
                WaitKind::Until(e) => {
                    let loop_pc = self.code.len() as u32;
                    let c = self.compile_expr(e);
                    let jf = self.emit(Op::JumpIfFalse { cond: c, target: 0 });
                    let done = self.emit(Op::Jump { target: 0 });
                    let wait_pc = self.code.len() as u32;
                    self.patch_jump(jf, wait_pc);
                    self.emit(Op::WaitTick);
                    self.emit(Op::Jump { target: loop_pc });
                    let end_pc = self.code.len() as u32;
                    self.patch_jump(done, end_pc);
                }
            },
            Stmt::Become { state, args, .. } => {
                let args_start = self.next_reg;
                let mut arg_regs = Vec::with_capacity(args.len());
                for a in args {
                    arg_regs.push(self.compile_expr(&a.value));
                }
                let base = self.next_reg;
                for r in &arg_regs {
                    let slot = self.alloc_reg();
                    self.emit(Op::Move { dst: slot, src: *r });
                }
                let _ = args_start;
                if let Some(&id) = self.state_ids.get(&state.name) {
                    self.emit(Op::BecomeState {
                        state_id: id,
                        args_start: base,
                        arg_count: arg_regs.len() as u8,
                    });
                }
            }
            Stmt::Send { event, target, .. } => {
                let (ev_name, arg_exprs): (&str, Vec<&Expr>) = match event {
                    Expr::Call { callee, args, .. } => {
                        let name = match callee.as_ref() {
                            Expr::Ident(id) => id.name.as_str(),
                            _ => "Event",
                        };
                        (name, args.iter().map(|a| &a.value).collect())
                    }
                    Expr::Ident(id) => (id.name.as_str(), Vec::new()),
                    _ => ("Event", Vec::new()),
                };
                let ev_idx = self.intern_str(ev_name);
                let mut arg_regs = Vec::with_capacity(arg_exprs.len());
                for e in arg_exprs {
                    arg_regs.push(self.compile_expr(e));
                }
                let base = self.next_reg;
                for r in &arg_regs {
                    let slot = self.alloc_reg();
                    self.emit(Op::Move { dst: slot, src: *r });
                }
                let t_reg = target.as_ref().map(|t| self.compile_expr(t));
                self.emit(Op::EmitSend {
                    event_idx: ev_idx,
                    args_start: base,
                    arg_count: arg_regs.len() as u8,
                    target_reg: t_reg,
                });
            }
            Stmt::Despawn { target, .. } => {
                let t_reg = self.compile_expr(target);
                self.emit(Op::EmitDespawn { target_reg: t_reg });
            }
            Stmt::Break(_) => {
                let jmp = self.emit(Op::Jump { target: 0 });
                if let Some(scope) = self.loop_stack.last_mut() {
                    scope.break_jumps.push(jmp);
                }
            }
            Stmt::Continue(_) => {
                if let Some(scope) = self.loop_stack.last() {
                    let target = scope.continue_pc;
                    self.emit(Op::Jump { target });
                }
            }
            Stmt::Return { value, .. } => {
                let src = value.as_ref().map(|v| self.compile_expr(v));
                self.emit(Op::Return { src });
            }
            Stmt::Expr { expr, .. } => {
                let _ = self.compile_expr(expr);
            }
            Stmt::Error(_) => {}
        }
    }

    fn compile_for(
        &mut self,
        pattern: &ForPattern,
        iter: &ForIter,
        body: &Block,
        else_block: Option<&Block>,
    ) {
        if let ForIter::Over { duration, .. } = iter {
            let dur_reg = self.compile_expr(duration);
            let elapsed = self.alloc_reg();
            let zero_idx = self.intern_const(Value::Float(0.0));
            let one_idx = self.intern_const(Value::Float(1.0));
            let dt_str = self.intern_str("fixed_dt");
            self.emit(Op::LoadConst { dst: elapsed, idx: zero_idx });

            let t_reg = self.alloc_reg();
            let saved = self.locals.clone();
            if let ForPattern::Ident(id) = pattern {
                self.locals.insert(id.name.clone(), t_reg);
            }

            let loop_pc = self.code.len() as u32;
            self.loop_stack.push(LoopScope {
                continue_pc: loop_pc,
                break_jumps: Vec::new(),
            });

            // t = min(elapsed / duration, 1.0)
            let ratio = self.alloc_reg();
            self.emit(Op::Div { dst: ratio, a: elapsed, b: dur_reg });
            let one_reg = self.alloc_reg();
            self.emit(Op::LoadConst { dst: one_reg, idx: one_idx });
            let ge_one = self.alloc_reg();
            self.emit(Op::Ge { dst: ge_one, a: ratio, b: one_reg });
            let j_not_done = self.emit(Op::JumpIfFalse { cond: ge_one, target: 0 });
            self.emit(Op::Move { dst: t_reg, src: one_reg });
            let j_body = self.emit(Op::Jump { target: 0 });
            let clamp_else = self.code.len() as u32;
            self.patch_jump(j_not_done, clamp_else);
            self.emit(Op::Move { dst: t_reg, src: ratio });
            let body_pc = self.code.len() as u32;
            self.patch_jump(j_body, body_pc);

            self.compile_block(body);

            // If t >= 1.0 exit the loop
            let exit_jf = self.emit(Op::JumpIfFalse { cond: ge_one, target: 0 });
            let break_jmp = self.emit(Op::Jump { target: 0 });
            let next_pc = self.code.len() as u32;
            self.patch_jump(exit_jf, next_pc);

            let dt_reg = self.alloc_reg();
            self.emit(Op::CallNative {
                dst: dt_reg,
                name_idx: dt_str,
                args_start: 0,
                arg_count: 0,
            });
            self.emit(Op::Add { dst: elapsed, a: elapsed, b: dt_reg });
            self.emit(Op::WaitTick);
            self.emit(Op::Jump { target: loop_pc });

            let end_pc = self.code.len() as u32;
            self.patch_jump(break_jmp, end_pc);
            if let Some(scope) = self.loop_stack.pop() {
                for bj in scope.break_jumps {
                    self.patch_jump(bj, end_pc);
                }
            }
            self.locals = saved;
            return;
        }

        let list_reg = match iter {
            ForIter::Expr(e) => self.compile_expr(e),
            ForIter::Query(q) => self.compile_query(q),
            ForIter::Over { .. } => unreachable!(),
        };

        let len_reg = self.alloc_reg();
        self.emit(Op::ListLen { dst: len_reg, list: list_reg });
        let idx_reg = self.alloc_reg();
        let zero_idx = self.intern_const(Value::Int(0));
        let one_idx = self.intern_const(Value::Int(1));
        self.emit(Op::LoadConst { dst: idx_reg, idx: zero_idx });

        let zero_reg = self.alloc_reg();
        self.emit(Op::LoadConst { dst: zero_reg, idx: zero_idx });
        let is_empty_cond = self.alloc_reg();
        self.emit(Op::Eq { dst: is_empty_cond, a: len_reg, b: zero_reg });
        let skip_else = self.emit(Op::JumpIfFalse { cond: is_empty_cond, target: 0 });
        if let Some(eb) = else_block {
            self.compile_block(eb);
        }
        let jump_after_empty = self.emit(Op::Jump { target: 0 });

        let loop_pc = self.code.len() as u32;
        self.patch_jump(skip_else, loop_pc);

        let cond_reg = self.alloc_reg();
        self.emit(Op::Lt { dst: cond_reg, a: idx_reg, b: len_reg });
        let jf = self.emit(Op::JumpIfFalse { cond: cond_reg, target: 0 });

        let elem_reg = self.alloc_reg();
        self.emit(Op::ListGet { dst: elem_reg, list: list_reg, idx: idx_reg });

        let saved = self.locals.clone();
        if let ForPattern::Ident(id) = pattern {
            self.locals.insert(id.name.clone(), elem_reg);
        }

        let inc_pc = self.code.len() as u32;
        self.loop_stack.push(LoopScope {
            continue_pc: inc_pc,
            break_jumps: Vec::new(),
        });

        self.compile_block(body);

        let step_pc = self.code.len() as u32;
        if let Some(scope) = self.loop_stack.last_mut() {
            scope.continue_pc = step_pc;
        }
        let one_reg = self.alloc_reg();
        self.emit(Op::LoadConst { dst: one_reg, idx: one_idx });
        self.emit(Op::Add { dst: idx_reg, a: idx_reg, b: one_reg });
        self.emit(Op::Jump { target: loop_pc });

        let end_pc = self.code.len() as u32;
        self.patch_jump(jf, end_pc);
        self.patch_jump(jump_after_empty, end_pc);
        if let Some(scope) = self.loop_stack.pop() {
            for bj in scope.break_jumps {
                self.patch_jump(bj, end_pc);
            }
        }
        self.locals = saved;
    }

    fn compile_query(&mut self, q: &EntityQuery) -> Reg {
        let with_start = self.strings.len() as u32;
        for t in &q.terms {
            self.strings.push(t.component.name.clone());
        }
        let without_start = self.strings.len() as u32;
        for w in &q.without {
            self.strings.push(w.name.clone());
        }
        let (radius_reg, origin_reg) = if let Some((rad, orig)) = &q.within {
            (Some(self.compile_expr(rad)), Some(self.compile_expr(orig)))
        } else {
            (None, None)
        };
        let dst = self.alloc_reg();
        self.emit(Op::QueryEntities {
            dst,
            with_start,
            with_count: q.terms.len() as u16,
            without_start,
            without_count: q.without.len() as u16,
            radius_reg,
            origin_reg,
        });
        dst
    }

    fn resolve_component_base(&mut self, base: &Expr) -> (Reg, String) {
        match base {
            Expr::Ident(id) if self.requires.contains(&id.name) || id.name == "Transform" || id.name == "NavAgent" => {
                let self_reg = self.alloc_reg();
                self.emit(Op::GetSelfEntity { dst: self_reg });
                (self_reg, id.name.clone())
            }
            Expr::Field { base: entity_expr, field, .. } => {
                let ereg = self.compile_expr(entity_expr);
                (ereg, field.name.clone())
            }
            _ => {
                let r = self.compile_expr(base);
                (r, "Transform".to_string())
            }
        }
    }

    fn emit_bin_op(&mut self, op: AssignOp, a: Reg, b: Reg) -> Reg {
        let res = self.alloc_reg();
        match op {
            AssignOp::AddAssign => self.emit(Op::Add { dst: res, a, b }),
            AssignOp::SubAssign => self.emit(Op::Sub { dst: res, a, b }),
            AssignOp::MulAssign => self.emit(Op::Mul { dst: res, a, b }),
            AssignOp::DivAssign => self.emit(Op::Div { dst: res, a, b }),
            AssignOp::Assign => unreachable!(),
        };
        res
    }

    fn compile_expr(&mut self, expr: &Expr) -> Reg {
        match expr {
            Expr::Int(v, _) => {
                let dst = self.alloc_reg();
                let idx = self.intern_const(Value::Int(*v));
                self.emit(Op::LoadConst { dst, idx });
                dst
            }
            Expr::Float(v, _) => {
                let dst = self.alloc_reg();
                let idx = self.intern_const(Value::Float(*v));
                self.emit(Op::LoadConst { dst, idx });
                dst
            }
            Expr::Duration(v, _) => {
                let dst = self.alloc_reg();
                let idx = self.intern_const(Value::Duration(*v));
                self.emit(Op::LoadConst { dst, idx });
                dst
            }
            Expr::Angle(v, _) => {
                let dst = self.alloc_reg();
                let idx = self.intern_const(Value::Angle(*v));
                self.emit(Op::LoadConst { dst, idx });
                dst
            }
            Expr::String(s, _) => {
                let dst = self.alloc_reg();
                let idx = self.intern_const(Value::String(s.clone()));
                self.emit(Op::LoadConst { dst, idx });
                dst
            }
            Expr::Bool(b, _) => {
                let dst = self.alloc_reg();
                let idx = self.intern_const(Value::Bool(*b));
                self.emit(Op::LoadConst { dst, idx });
                dst
            }
            Expr::None(_) => {
                let dst = self.alloc_reg();
                let idx = self.intern_const(Value::None);
                self.emit(Op::LoadConst { dst, idx });
                dst
            }
            Expr::Ident(id) => {
                if id.name == "self" {
                    let dst = self.alloc_reg();
                    self.emit(Op::GetSelfEntity { dst });
                    return dst;
                }
                if let Some(&r) = self.locals.get(&id.name) {
                    return r;
                }
                if self.self_fields.contains(&id.name) {
                    let dst = self.alloc_reg();
                    let name_idx = self.intern_str(&id.name);
                    self.emit(Op::GetSelfField { dst, name_idx });
                    return dst;
                }
                // Symbolic constants of the Live namespaces (`Low`, `next_bar`, …)
                // reach the natives as text.
                let dst = self.alloc_reg();
                let value = if LIVE_SYMBOLS.contains(&id.name.as_str()) { Value::String(id.name.clone()) } else { Value::None };
                let idx = self.intern_const(value);
                self.emit(Op::LoadConst { dst, idx });
                dst
            }
            Expr::List(items, _) => {
                let mut regs = Vec::with_capacity(items.len());
                for it in items {
                    regs.push(self.compile_expr(it));
                }
                let base = self.next_reg;
                for r in &regs {
                    let slot = self.alloc_reg();
                    self.emit(Op::Move { dst: slot, src: *r });
                }
                let dst = self.alloc_reg();
                self.emit(Op::MakeList {
                    dst,
                    start: base,
                    count: regs.len() as u16,
                });
                dst
            }
            Expr::Range { start, end, inclusive, .. } => {
                let sr = self.compile_expr(start);
                let er = self.compile_expr(end);
                let dst = self.alloc_reg();
                self.emit(Op::MakeRange {
                    dst,
                    start: sr,
                    end: er,
                    inclusive: *inclusive,
                });
                dst
            }
            Expr::EntitiesQuery(q) => self.compile_query(q),
            Expr::Unary { op, expr, .. } => {
                let s = self.compile_expr(expr);
                let dst = self.alloc_reg();
                match op {
                    UnaryOp::Neg => self.emit(Op::Neg { dst, src: s }),
                    UnaryOp::Not => self.emit(Op::Not { dst, src: s }),
                };
                dst
            }
            Expr::Binary { left, op: BinaryOp::And, right, .. } => {
                let a = self.compile_expr(left);
                let dst = self.alloc_reg();
                self.emit(Op::Move { dst, src: a });
                let jf = self.emit(Op::JumpIfFalse { cond: a, target: 0 });
                let b = self.compile_expr(right);
                self.emit(Op::Move { dst, src: b });
                let end_pc = self.code.len() as u32;
                self.patch_jump(jf, end_pc);
                dst
            }
            Expr::Binary { left, op: BinaryOp::Or, right, .. } => {
                let a = self.compile_expr(left);
                let dst = self.alloc_reg();
                self.emit(Op::Move { dst, src: a });
                let not_a = self.alloc_reg();
                self.emit(Op::Not { dst: not_a, src: a });
                let jf = self.emit(Op::JumpIfFalse { cond: not_a, target: 0 });
                let b = self.compile_expr(right);
                self.emit(Op::Move { dst, src: b });
                let end_pc = self.code.len() as u32;
                self.patch_jump(jf, end_pc);
                dst
            }
            Expr::Binary { left, op, right, .. } => {
                let a = self.compile_expr(left);
                let b = self.compile_expr(right);
                let dst = self.alloc_reg();
                match op {
                    BinaryOp::Add => self.emit(Op::Add { dst, a, b }),
                    BinaryOp::Sub => self.emit(Op::Sub { dst, a, b }),
                    BinaryOp::Mul => self.emit(Op::Mul { dst, a, b }),
                    BinaryOp::Div => self.emit(Op::Div { dst, a, b }),
                    BinaryOp::Rem => self.emit(Op::Rem { dst, a, b }),
                    BinaryOp::Eq => self.emit(Op::Eq { dst, a, b }),
                    BinaryOp::Ne => self.emit(Op::Ne { dst, a, b }),
                    BinaryOp::Lt => self.emit(Op::Lt { dst, a, b }),
                    BinaryOp::Le => self.emit(Op::Le { dst, a, b }),
                    BinaryOp::Gt => self.emit(Op::Gt { dst, a, b }),
                    BinaryOp::Ge => self.emit(Op::Ge { dst, a, b }),
                    BinaryOp::And | BinaryOp::Or => unreachable!(),
                };
                dst
            }
            Expr::Try { expr, .. } => {
                let v = self.compile_expr(expr);
                let jn = self.emit(Op::JumpIfNone { val: v, target: 0 });
                let skip = self.emit(Op::Jump { target: 0 });
                let none_pc = self.code.len() as u32;
                self.patch_jump(jn, none_pc);
                self.emit(Op::Return { src: Some(v) });
                let after = self.code.len() as u32;
                self.patch_jump(skip, after);
                v
            }
            Expr::Coalesce { left, right, .. } => {
                let a = self.compile_expr(left);
                let dst = self.alloc_reg();
                self.emit(Op::Move { dst, src: a });
                let jn = self.emit(Op::JumpIfNone { val: a, target: 0 });
                let skip = self.emit(Op::Jump { target: 0 });
                let else_pc = self.code.len() as u32;
                self.patch_jump(jn, else_pc);
                let b = self.compile_expr(right);
                self.emit(Op::Move { dst, src: b });
                let after = self.code.len() as u32;
                self.patch_jump(skip, after);
                dst
            }
            Expr::Field { base, field, .. } => {
                if let Expr::Ident(b) = base.as_ref() {
                    if self.requires.contains(&b.name) || b.name == "Transform" || b.name == "NavAgent" {
                        let self_reg = self.alloc_reg();
                        self.emit(Op::GetSelfEntity { dst: self_reg });
                        let dst = self.alloc_reg();
                        let comp_idx = self.intern_str(&b.name);
                        let field_idx = self.intern_str(&field.name);
                        self.emit(Op::GetField {
                            dst,
                            base: self_reg,
                            comp_idx,
                            field_idx,
                        });
                        return dst;
                    }
                }
                if let Expr::Field { base: entity_expr, field: comp_id, .. } = base.as_ref() {
                    let base_is_builtin_comp = matches!(
                        entity_expr.as_ref(),
                        Expr::Ident(id)
                            if self.requires.contains(&id.name)
                                || id.name == "Transform"
                                || id.name == "NavAgent"
                    );
                    let comp_looks_like_component = comp_id
                        .name
                        .chars()
                        .next()
                        .is_some_and(|c| c.is_ascii_uppercase());
                    if !base_is_builtin_comp && comp_looks_like_component {
                        let ereg = self.compile_expr(entity_expr);
                        let dst = self.alloc_reg();
                        let comp_idx = self.intern_str(&comp_id.name);
                        let field_idx = self.intern_str(&field.name);
                        self.emit(Op::GetField {
                            dst,
                            base: ereg,
                            comp_idx,
                            field_idx,
                        });
                        return dst;
                    }
                }
                let breg = self.compile_expr(base);
                let dst = self.alloc_reg();
                let comp_idx = self.intern_str("");
                let field_idx = self.intern_str(&field.name);
                self.emit(Op::GetField {
                    dst,
                    base: breg,
                    comp_idx,
                    field_idx,
                });
                dst
            }
            Expr::Call { callee, args, .. } => {
                // `find_single(Player)` -> passes the component name as a string
                if let Expr::Ident(id) = callee.as_ref() {
                    if id.name == "find_single" || id.name == "count" {
                        let comp_name = args
                            .first()
                            .and_then(|a| match &a.value {
                                Expr::Ident(cid) => Some(cid.name.clone()),
                                _ => None,
                            })
                            .unwrap_or_default();
                        let sreg = self.alloc_reg();
                        let sidx = self.intern_const(Value::String(comp_name));
                        self.emit(Op::LoadConst { dst: sreg, idx: sidx });
                        let dst = self.alloc_reg();
                        let nidx = self.intern_str(&id.name);
                        self.emit(Op::CallNative {
                            dst,
                            name_idx: nidx,
                            args_start: sreg,
                            arg_count: 1,
                        });
                        return dst;
                    }
                }

                // `list.len()` and `dt.seconds()` read a value, as `list.len` does.
                if let Expr::Field { base, field, .. } = callee.as_ref()
                    && args.is_empty()
                    && matches!(field.name.as_str(), "len" | "is_empty" | "seconds")
                    && match base.as_ref() {
                        Expr::Ident(id) => self.locals.contains_key(&id.name) || self.self_fields.contains(&id.name),
                        _ => true,
                    }
                {
                    return self.compile_expr(callee);
                }

                let mut arg_regs = Vec::with_capacity(args.len());
                for a in args {
                    arg_regs.push(self.compile_expr(&a.value));
                }
                let base = self.next_reg;
                for r in &arg_regs {
                    let slot = self.alloc_reg();
                    self.emit(Op::Move { dst: slot, src: *r });
                }
                let dst = self.alloc_reg();

                if let Expr::Ident(id) = callee.as_ref() {
                    if let Some(&fn_idx) = self.fn_ids.get(&id.name) {
                        self.emit(Op::CallFn {
                            dst,
                            fn_idx,
                            args_start: base,
                            arg_count: arg_regs.len() as u8,
                        });
                        return dst;
                    }
                }

                let name = match callee.as_ref() {
                    Expr::Ident(id) => id.name.clone(),
                    Expr::Field { base, field, .. } => {
                        if let Expr::Ident(b) = base.as_ref() {
                            format!("{}.{}", b.name, field.name)
                        } else {
                            field.name.clone()
                        }
                    }
                    _ => "unknown".to_string(),
                };
                let name_idx = self.intern_str(&name);
                self.emit(Op::CallNative {
                    dst,
                    name_idx,
                    args_start: base,
                    arg_count: arg_regs.len() as u8,
                });
                dst
            }
            Expr::Ask { request, target, .. } => {
                let (req_name, arg_exprs): (&str, Vec<&Expr>) = match request.as_ref() {
                    Expr::Call { callee, args, .. } => {
                        let name = match callee.as_ref() {
                            Expr::Ident(id) => id.name.as_str(),
                            _ => "Request",
                        };
                        (name, args.iter().map(|a| &a.value).collect())
                    }
                    Expr::Ident(id) => (id.name.as_str(), Vec::new()),
                    _ => ("Request", Vec::new()),
                };
                let req_idx = self.intern_str(req_name);
                let mut arg_regs = Vec::with_capacity(arg_exprs.len());
                for e in arg_exprs {
                    arg_regs.push(self.compile_expr(e));
                }
                let base = self.next_reg;
                for r in &arg_regs {
                    let slot = self.alloc_reg();
                    self.emit(Op::Move { dst: slot, src: *r });
                }
                let t_reg = self.compile_expr(target);
                let dst = self.alloc_reg();
                self.emit(Op::EmitAsk {
                    dst,
                    req_idx,
                    args_start: base,
                    arg_count: arg_regs.len() as u8,
                    target_reg: t_reg,
                });
                dst
            }
            Expr::Spawn { prefab, overrides, .. } => {
                let prefab_idx = prefab.as_ref().map(|p| self.intern_str(&p.name));
                let fields_start = self.spawn_fields.len() as u32;
                for ov in overrides {
                    let path = ov.path.iter().map(|i| i.name.as_str()).collect::<Vec<_>>().join(".");
                    let k_idx = self.intern_str(&path);
                    let v_reg = self.compile_expr(&ov.value);
                    self.spawn_fields.push((k_idx, v_reg));
                }
                let dst = self.alloc_reg();
                self.emit(Op::EmitSpawn {
                    dst,
                    prefab_idx,
                    fields_start,
                    field_count: overrides.len() as u16,
                });
                dst
            }
            Expr::If { cond, then_block, else_block, .. } => {
                let c = self.compile_expr(cond);
                let dst = self.alloc_reg();
                let jf = self.emit(Op::JumpIfFalse { cond: c, target: 0 });
                if let Some(tr) = self.compile_block(then_block) {
                    self.emit(Op::Move { dst, src: tr });
                }
                if let Some(eb) = else_block {
                    let jmp_end = self.emit(Op::Jump { target: 0 });
                    let else_pc = self.code.len() as u32;
                    self.patch_jump(jf, else_pc);
                    if let Some(er) = self.compile_block(eb) {
                        self.emit(Op::Move { dst, src: er });
                    }
                    let end_pc = self.code.len() as u32;
                    self.patch_jump(jmp_end, end_pc);
                } else {
                    let end_pc = self.code.len() as u32;
                    self.patch_jump(jf, end_pc);
                }
                dst
            }
            Expr::Block(b) => self.compile_block(b).unwrap_or_else(|| self.alloc_reg()),
            Expr::Error(_) => {
                let dst = self.alloc_reg();
                let idx = self.intern_const(Value::None);
                self.emit(Op::LoadConst { dst, idx });
                dst
            }
        }
    }
}

fn eval_const(expr: &Expr) -> Value {
    match expr {
        Expr::Int(v, _) => Value::Int(*v),
        Expr::Float(v, _) => Value::Float(*v),
        Expr::Duration(v, _) => Value::Duration(*v),
        Expr::Angle(v, _) => Value::Angle(*v),
        Expr::String(s, _) => Value::String(s.clone()),
        Expr::Bool(b, _) => Value::Bool(*b),
        Expr::None(_) => Value::None,
        Expr::Unary { op: UnaryOp::Neg, expr, .. } => match eval_const(expr) {
            Value::Int(i) => Value::Int(-i),
            Value::Float(f) => Value::Float(-f),
            Value::Duration(d) => Value::Duration(-d),
            Value::Angle(a) => Value::Angle(-a),
            v => v,
        },
        Expr::List(items, _) => Value::List(items.iter().map(eval_const).collect()),
        _ => Value::None,
    }
}
