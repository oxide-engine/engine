//! Virtual Machine a registri capability-based con budget d'istruzioni e stato piatto serializzabile.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::bytecode::{CompiledUnit, Op};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Value {
    Void,
    None,
    Bool(bool),
    Int(i64),
    Float(f32),
    Duration(f32),
    Angle(f32),
    String(String),
    Vec3([f32; 3]),
    Entity(u64),
    List(Vec<Value>),
}

impl Value {
    pub fn as_bool(&self) -> bool {
        matches!(self, Self::Bool(true))
    }

    pub fn as_f32(&self) -> f32 {
        match self {
            Self::Float(v) | Self::Duration(v) | Self::Angle(v) => *v,
            Self::Int(i) => *i as f32,
            _ => 0.0,
        }
    }
}

#[derive(Debug, Error)]
pub enum VmError {
    #[error("Superato il budget di {0} istruzioni in un singolo tick (possibile loop senza `wait`)")]
    InstructionBudgetExceeded(u32),
    #[error("Program counter fuori limite: {0}")]
    InvalidPc(u32),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepOutcome {
    YieldedTick,
    WaitingDuration,
    WaitingForever,
    Returned(usize),
}

/// Stato piatto di un'istanza di componente/sistema `.ox` (pronto per snapshot e Time-Travel).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskInstance {
    pub state_id: u16,
    pub pc: u32,
    pub wait_remaining: f32,
    pub waiting_forever: bool,
    pub registers: Vec<Value>,
    pub fields: HashMap<String, Value>,
}

impl TaskInstance {
    pub fn from_unit(unit: &CompiledUnit) -> Self {
        let initial = unit
            .states
            .iter()
            .find(|s| s.is_initial)
            .or_else(|| unit.states.first());
        let (state_id, pc) = initial.map(|s| (s.id, s.entry_pc)).unwrap_or((0, 0));
        let mut fields = HashMap::new();
        for f in &unit.fields {
            fields.insert(f.name.clone(), f.default.clone());
        }
        Self {
            state_id,
            pc,
            wait_remaining: 0.0,
            waiting_forever: unit.states.is_empty(),
            registers: vec![Value::None; unit.reg_count as usize],
            fields,
        }
    }
}

/// Ponte verso il mondo esterno (ECS Bevy o mock nei test) con modello a capability.
pub trait HostBridge {
    fn call_native(&mut self, name: &str, args: &[Value]) -> Value;
    fn emit_send(&mut self, event_name: &str, target: Option<u64>);
}

#[derive(Default)]
pub struct NullHost;

impl HostBridge for NullHost {
    fn call_native(&mut self, _name: &str, _args: &[Value]) -> Value {
        Value::None
    }
    fn emit_send(&mut self, _event_name: &str, _target: Option<u64>) {}
}

pub struct Vm {
    pub instruction_budget: u32,
}

impl Default for Vm {
    fn default() -> Self {
        Self {
            instruction_budget: 10_000,
        }
    }
}

impl Vm {
    pub fn step_tick(
        &self,
        unit: &CompiledUnit,
        inst: &mut TaskInstance,
        dt_secs: f32,
        host: &mut dyn HostBridge,
    ) -> Result<StepOutcome, VmError> {
        if inst.waiting_forever {
            return Ok(StepOutcome::WaitingForever);
        }
        if inst.wait_remaining > 0.0 {
            inst.wait_remaining = (inst.wait_remaining - dt_secs).max(0.0);
            if inst.wait_remaining > 0.0 {
                return Ok(StepOutcome::WaitingDuration);
            }
        }

        let mut executed = 0u32;
        loop {
            if executed >= self.instruction_budget {
                return Err(VmError::InstructionBudgetExceeded(self.instruction_budget));
            }
            executed += 1;

            let op = unit
                .code
                .get(inst.pc as usize)
                .ok_or(VmError::InvalidPc(inst.pc))?;
            inst.pc += 1;

            match op {
                Op::LoadConst { dst, idx } => {
                    inst.registers[*dst as usize] = unit.constants[*idx as usize].clone();
                }
                Op::Move { dst, src } => {
                    inst.registers[*dst as usize] = inst.registers[*src as usize].clone();
                }
                Op::Neg { dst, src } => {
                    inst.registers[*dst as usize] = match &inst.registers[*src as usize] {
                        Value::Int(i) => Value::Int(-i),
                        Value::Float(f) => Value::Float(-f),
                        v => v.clone(),
                    };
                }
                Op::Not { dst, src } => {
                    inst.registers[*dst as usize] = Value::Bool(!inst.registers[*src as usize].as_bool());
                }
                Op::Add { dst, a, b } => {
                    inst.registers[*dst as usize] = bin_num(&inst.registers[*a as usize], &inst.registers[*b as usize], |x, y| x + y, |x, y| x + y);
                }
                Op::Sub { dst, a, b } => {
                    inst.registers[*dst as usize] = bin_num(&inst.registers[*a as usize], &inst.registers[*b as usize], |x, y| x - y, |x, y| x - y);
                }
                Op::Mul { dst, a, b } => {
                    inst.registers[*dst as usize] = bin_num(&inst.registers[*a as usize], &inst.registers[*b as usize], |x, y| x * y, |x, y| x * y);
                }
                Op::Div { dst, a, b } => {
                    inst.registers[*dst as usize] = bin_num(&inst.registers[*a as usize], &inst.registers[*b as usize], |x, y| if y != 0 { x / y } else { 0 }, |x, y| if y != 0.0 { x / y } else { 0.0 });
                }
                Op::Rem { dst, a, b } => {
                    inst.registers[*dst as usize] = bin_num(&inst.registers[*a as usize], &inst.registers[*b as usize], |x, y| if y != 0 { x % y } else { 0 }, |x, y| x % y);
                }
                Op::Eq { dst, a, b } => {
                    inst.registers[*dst as usize] = Value::Bool(inst.registers[*a as usize] == inst.registers[*b as usize]);
                }
                Op::Ne { dst, a, b } => {
                    inst.registers[*dst as usize] = Value::Bool(inst.registers[*a as usize] != inst.registers[*b as usize]);
                }
                Op::Lt { dst, a, b } => {
                    inst.registers[*dst as usize] = Value::Bool(inst.registers[*a as usize].as_f32() < inst.registers[*b as usize].as_f32());
                }
                Op::Le { dst, a, b } => {
                    inst.registers[*dst as usize] = Value::Bool(inst.registers[*a as usize].as_f32() <= inst.registers[*b as usize].as_f32());
                }
                Op::Gt { dst, a, b } => {
                    inst.registers[*dst as usize] = Value::Bool(inst.registers[*a as usize].as_f32() > inst.registers[*b as usize].as_f32());
                }
                Op::Ge { dst, a, b } => {
                    inst.registers[*dst as usize] = Value::Bool(inst.registers[*a as usize].as_f32() >= inst.registers[*b as usize].as_f32());
                }
                Op::Jump { target } => {
                    inst.pc = *target;
                }
                Op::JumpIfFalse { cond, target } => {
                    if !inst.registers[*cond as usize].as_bool() {
                        inst.pc = *target;
                    }
                }
                Op::GetSelfField { dst, name_idx } => {
                    let name = &unit.strings[*name_idx as usize];
                    inst.registers[*dst as usize] = inst.fields.get(name).cloned().unwrap_or(Value::None);
                }
                Op::SetSelfField { name_idx, src } => {
                    let name = unit.strings[*name_idx as usize].clone();
                    inst.fields.insert(name, inst.registers[*src as usize].clone());
                }
                Op::CallNative {
                    dst,
                    name_idx,
                    args_start,
                    arg_count,
                } => {
                    let name = &unit.strings[*name_idx as usize];
                    let start = *args_start as usize;
                    let end = start + *arg_count as usize;
                    let slice = &inst.registers[start..end];
                    inst.registers[*dst as usize] = host.call_native(name, slice);
                }
                Op::WaitTick => {
                    return Ok(StepOutcome::YieldedTick);
                }
                Op::WaitDuration { secs_reg } => {
                    let secs = inst.registers[*secs_reg as usize].as_f32();
                    if secs > 0.0 {
                        inst.wait_remaining = secs;
                        return Ok(StepOutcome::WaitingDuration);
                    }
                }
                Op::WaitForever => {
                    inst.waiting_forever = true;
                    return Ok(StepOutcome::WaitingForever);
                }
                Op::BecomeState { state_id } => {
                    if let Some(st) = unit.states.iter().find(|s| s.id == *state_id) {
                        inst.state_id = st.id;
                        inst.pc = st.entry_pc;
                        inst.wait_remaining = 0.0;
                        inst.waiting_forever = false;
                    }
                }
                Op::EmitSend { event_idx, target_reg } => {
                    let ev = &unit.strings[*event_idx as usize];
                    let target = target_reg.and_then(|r| match inst.registers[r as usize] {
                        Value::Entity(id) => Some(id),
                        _ => None,
                    });
                    host.emit_send(ev, target);
                }
                Op::Return { .. } => {
                    return Ok(StepOutcome::Returned(0));
                }
            }
        }
    }
}

fn bin_num(
    a: &Value,
    b: &Value,
    fi: impl FnOnce(i64, i64) -> i64,
    ff: impl FnOnce(f32, f32) -> f32,
) -> Value {
    match (a, b) {
        (Value::Int(x), Value::Int(y)) => Value::Int(fi(*x, *y)),
        (Value::Duration(x), Value::Duration(y)) => Value::Duration(ff(*x, *y)),
        (Value::Angle(x), Value::Angle(y)) => Value::Angle(ff(*x, *y)),
        _ => Value::Float(ff(a.as_f32(), b.as_f32())),
    }
}
