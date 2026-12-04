//! Bytecode tipizzato a registri (`.oxbc`) e compilatore dall'AST di Tarsia.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::ast::*;
use crate::vm::Value;

pub const OXBC_MAGIC: &[u8; 4] = b"OXBC";
pub const OXBC_VERSION: u32 = 1;

pub type Reg = u16;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Op {
    LoadConst { dst: Reg, idx: u32 },
    Move { dst: Reg, src: Reg },
    Neg { dst: Reg, src: Reg },
    Not { dst: Reg, src: Reg },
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
    GetSelfField { dst: Reg, name_idx: u32 },
    SetSelfField { name_idx: u32, src: Reg },
    CallNative { dst: Reg, name_idx: u32, args_start: Reg, arg_count: u8 },
    WaitTick,
    WaitDuration { secs_reg: Reg },
    WaitForever,
    BecomeState { state_id: u16 },
    EmitSend { event_idx: u32, target_reg: Option<Reg> },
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
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompiledUnit {
    pub name: String,
    pub is_system: bool,
    pub fields: Vec<CompiledField>,
    pub states: Vec<CompiledState>,
    pub handlers: HashMap<String, u32>,
    pub code: Vec<Op>,
    pub constants: Vec<Value>,
    pub strings: Vec<String>,
    pub reg_count: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BytecodeModule {
    pub version: u32,
    pub units: Vec<CompiledUnit>,
}

impl BytecodeModule {
    pub fn compile(module: &Module) -> Self {
        let mut units = Vec::new();
        for item in &module.items {
            match item {
                Item::Component(c) => units.push(compile_unit(&c.name.name, false, &c.members)),
                Item::System(s) => units.push(compile_unit(&s.name.name, true, &s.members)),
                _ => {}
            }
        }
        Self {
            version: OXBC_VERSION,
            units,
        }
    }
}

fn compile_unit(name: &str, is_system: bool, members: &[Member]) -> CompiledUnit {
    let mut compiler = UnitCompiler {
        code: Vec::new(),
        constants: Vec::new(),
        strings: Vec::new(),
        locals: HashMap::new(),
        self_fields: std::collections::HashSet::new(),
        state_ids: HashMap::new(),
        next_reg: 0,
        max_reg: 0,
    };

    let mut fields = Vec::new();
    let mut states = Vec::new();
    let mut handlers = HashMap::new();

    for m in members {
        if let Member::Field(f) = m {
            let def = f
                .default
                .as_ref()
                .map(eval_const)
                .unwrap_or(Value::None);
            compiler.self_fields.insert(f.name.name.clone());
            fields.push(CompiledField {
                name: f.name.name.clone(),
                default: def,
                is_private: f.is_private,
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

    for m in members {
        match m {
            Member::State(st) => {
                let id = compiler.state_ids[&st.name.name];
                let entry_pc = compiler.code.len() as u32;
                compiler.locals.clear();
                compiler.next_reg = 0;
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
                compiler.compile_block(&h.body);
                compiler.emit(Op::Return { src: None });
                handlers.insert(h.event.name.clone(), entry_pc);
            }
            _ => {}
        }
    }

    CompiledUnit {
        name: name.to_string(),
        is_system,
        fields,
        states,
        handlers,
        code: compiler.code,
        constants: compiler.constants,
        strings: compiler.strings,
        reg_count: compiler.max_reg.max(1),
    }
}

struct UnitCompiler {
    code: Vec<Op>,
    constants: Vec<Value>,
    strings: Vec<String>,
    locals: HashMap<String, Reg>,
    self_fields: std::collections::HashSet<String>,
    state_ids: HashMap<String, u16>,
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
        for s in &block.stmts {
            self.compile_stmt(s);
        }
        block.tail_expr.as_ref().map(|e| self.compile_expr(e))
    }

    fn compile_stmt(&mut self, stmt: &Stmt) {
        match stmt {
            Stmt::Let { name, value, .. } => {
                let v = self.compile_expr(value);
                let dst = self.alloc_reg();
                self.emit(Op::Move { dst, src: v });
                self.locals.insert(name.name.clone(), dst);
            }
            Stmt::Assign { target, op, value, .. } => {
                let rhs = self.compile_expr(value);
                if let Expr::Ident(id) = target {
                    if self.self_fields.contains(&id.name) {
                        let nidx = self.intern_str(&id.name);
                        if *op == AssignOp::Assign {
                            self.emit(Op::SetSelfField { name_idx: nidx, src: rhs });
                        } else {
                            let cur = self.alloc_reg();
                            self.emit(Op::GetSelfField { dst: cur, name_idx: nidx });
                            let res = self.alloc_reg();
                            match op {
                                AssignOp::AddAssign => self.emit(Op::Add { dst: res, a: cur, b: rhs }),
                                AssignOp::SubAssign => self.emit(Op::Sub { dst: res, a: cur, b: rhs }),
                                AssignOp::MulAssign => self.emit(Op::Mul { dst: res, a: cur, b: rhs }),
                                AssignOp::DivAssign => self.emit(Op::Div { dst: res, a: cur, b: rhs }),
                                AssignOp::Assign => unreachable!(),
                            };
                            self.emit(Op::SetSelfField { name_idx: nidx, src: res });
                        }
                        return;
                    }
                    if let Some(&reg) = self.locals.get(&id.name) {
                        match op {
                            AssignOp::Assign => self.emit(Op::Move { dst: reg, src: rhs }),
                            AssignOp::AddAssign => self.emit(Op::Add { dst: reg, a: reg, b: rhs }),
                            AssignOp::SubAssign => self.emit(Op::Sub { dst: reg, a: reg, b: rhs }),
                            AssignOp::MulAssign => self.emit(Op::Mul { dst: reg, a: reg, b: rhs }),
                            AssignOp::DivAssign => self.emit(Op::Div { dst: reg, a: reg, b: rhs }),
                        };
                    }
                }
            }
            Stmt::If { cond, then_block, else_block, .. } => {
                let c = self.compile_expr(cond);
                let jf = self.emit(Op::JumpIfFalse { cond: c, target: 0 });
                self.compile_block(then_block);
                if let Some(eb) = else_block {
                    let jmp_end = self.emit(Op::Jump { target: 0 });
                    let else_pc = self.code.len() as u32;
                    if let Op::JumpIfFalse { target, .. } = &mut self.code[jf] {
                        *target = else_pc;
                    }
                    self.compile_block(eb);
                    let end_pc = self.code.len() as u32;
                    if let Op::Jump { target } = &mut self.code[jmp_end] {
                        *target = end_pc;
                    }
                } else {
                    let end_pc = self.code.len() as u32;
                    if let Op::JumpIfFalse { target, .. } = &mut self.code[jf] {
                        *target = end_pc;
                    }
                }
            }
            Stmt::Loop { body, .. } => {
                let start_pc = self.code.len() as u32;
                self.compile_block(body);
                self.emit(Op::Jump { target: start_pc });
            }
            Stmt::While { cond, body, .. } => {
                let start_pc = self.code.len() as u32;
                let c = self.compile_expr(cond);
                let jf = self.emit(Op::JumpIfFalse { cond: c, target: 0 });
                self.compile_block(body);
                self.emit(Op::Jump { target: start_pc });
                let end_pc = self.code.len() as u32;
                if let Op::JumpIfFalse { target, .. } = &mut self.code[jf] {
                    *target = end_pc;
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
                    if let Op::JumpIfFalse { target, .. } = &mut self.code[jf] {
                        *target = wait_pc;
                    }
                    self.emit(Op::WaitTick);
                    self.emit(Op::Jump { target: loop_pc });
                    let end_pc = self.code.len() as u32;
                    if let Op::Jump { target } = &mut self.code[done] {
                        *target = end_pc;
                    }
                }
            },
            Stmt::Become { state, .. } => {
                if let Some(&id) = self.state_ids.get(&state.name) {
                    self.emit(Op::BecomeState { state_id: id });
                }
            }
            Stmt::Send { event, target, .. } => {
                let ev_name = match event {
                    Expr::Call { callee, .. } => match callee.as_ref() {
                        Expr::Ident(id) => id.name.as_str(),
                        _ => "Event",
                    },
                    Expr::Ident(id) => id.name.as_str(),
                    _ => "Event",
                };
                let ev_idx = self.intern_str(ev_name);
                let t_reg = target.as_ref().map(|t| self.compile_expr(t));
                self.emit(Op::EmitSend {
                    event_idx: ev_idx,
                    target_reg: t_reg,
                });
            }
            Stmt::Return { value, .. } => {
                let src = value.as_ref().map(|v| self.compile_expr(v));
                self.emit(Op::Return { src });
            }
            Stmt::Expr { expr, .. } => {
                let _ = self.compile_expr(expr);
            }
            _ => {}
        }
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
                if let Some(&r) = self.locals.get(&id.name) {
                    return r;
                }
                if self.self_fields.contains(&id.name) {
                    let dst = self.alloc_reg();
                    let name_idx = self.intern_str(&id.name);
                    self.emit(Op::GetSelfField { dst, name_idx });
                    return dst;
                }
                let dst = self.alloc_reg();
                let idx = self.intern_const(Value::None);
                self.emit(Op::LoadConst { dst, idx });
                dst
            }
            Expr::Unary { op, expr, .. } => {
                let s = self.compile_expr(expr);
                let dst = self.alloc_reg();
                match op {
                    UnaryOp::Neg => self.emit(Op::Neg { dst, src: s }),
                    UnaryOp::Not => self.emit(Op::Not { dst, src: s }),
                };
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
                    BinaryOp::And | BinaryOp::Or => self.emit(Op::Eq { dst, a, b }),
                };
                dst
            }
            Expr::Call { callee, args, .. } => {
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
                let args_start = self.next_reg;
                let mut arg_regs = Vec::with_capacity(args.len());
                for a in args {
                    arg_regs.push(self.compile_expr(&a.value));
                }
                // Allinea gli argomenti contigui per CallNative
                let base = self.next_reg;
                for r in &arg_regs {
                    let slot = self.alloc_reg();
                    self.emit(Op::Move { dst: slot, src: *r });
                }
                let _ = args_start;
                let dst = self.alloc_reg();
                let name_idx = self.intern_str(&name);
                self.emit(Op::CallNative {
                    dst,
                    name_idx,
                    args_start: base,
                    arg_count: arg_regs.len() as u8,
                });
                dst
            }
            _ => {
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
        _ => Value::None,
    }
}
