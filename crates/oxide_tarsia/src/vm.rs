//! Capability-based register Virtual Machine with an instruction budget,
//! `when`/`sustained`/`race`/`sync`/`defer`, `fn`/`task` calls, `ask` and flat snapshots.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::bytecode::{CompiledState, CompiledUnit, Op, SpawnOp};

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
    Vec2([f32; 2]),
    Vec3([f32; 3]),
    Quat([f32; 4]),
    Color([f32; 4]),
    Entity(u64),
    List(Vec<Value>),
    /// `list.cycled()`: the items again and again, `count` in all or without end.
    Cycle { items: Vec<Value>, count: Option<i64> },
    Range { start: i64, end: i64, inclusive: bool },
    Map(Vec<(String, Value)>),
}

/// The value as a script author reads it: what `log()` prints.
impl std::fmt::Display for Value {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let number = |value: f32| {
            let text = format!("{value:.4}");
            let text = text.trim_end_matches('0').trim_end_matches('.');
            if text.is_empty() || text == "-" { "0".to_owned() } else { text.to_owned() }
        };
        match self {
            Self::Void | Self::None => f.write_str("none"),
            Self::Bool(on) => write!(f, "{on}"),
            Self::Int(value) => write!(f, "{value}"),
            Self::Float(value) => f.write_str(&number(*value)),
            Self::Duration(value) => write!(f, "{}s", number(*value)),
            Self::Angle(value) => write!(f, "{}deg", number(value.to_degrees())),
            Self::String(text) => f.write_str(text),
            Self::Vec2([x, y]) => write!(f, "({}, {})", number(*x), number(*y)),
            Self::Vec3([x, y, z]) => write!(f, "({}, {}, {})", number(*x), number(*y), number(*z)),
            Self::Quat([x, y, z, w]) => write!(f, "quat({}, {}, {}, {})", number(*x), number(*y), number(*z), number(*w)),
            Self::Color([r, g, b, a]) => write!(f, "color({}, {}, {}, {})", number(*r), number(*g), number(*b), number(*a)),
            Self::Entity(bits) => write!(f, "entity {bits}"),
            Self::List(items) => {
                f.write_str("[")?;
                for (index, item) in items.iter().enumerate() {
                    if index > 0 {
                        f.write_str(", ")?;
                    }
                    write!(f, "{item}")?;
                }
                f.write_str("]")
            }
            Self::Cycle { items, count } => {
                write!(f, "{} again and again", Self::List(items.clone()))?;
                count.map_or(Ok(()), |count| write!(f, ", {count} in all"))
            }
            Self::Range { start, end, inclusive } => write!(f, "{start}{}{end}", if *inclusive { "..=" } else { ".." }),
            Self::Map(entries) => {
                f.write_str("{")?;
                for (index, (key, value)) in entries.iter().enumerate() {
                    if index > 0 {
                        f.write_str(", ")?;
                    }
                    write!(f, "{key}: {value}")?;
                }
                f.write_str("}")
            }
        }
    }
}

impl Value {
    pub fn as_bool(&self) -> bool {
        matches!(self, Self::Bool(true))
    }

    pub fn is_some(&self) -> bool {
        !matches!(self, Self::None | Self::Void)
    }

    pub fn as_i64(&self) -> i64 {
        match self {
            Self::Int(i) => *i,
            Self::Float(f) => *f as i64,
            Self::Bool(b) => i64::from(*b),
            _ => 0,
        }
    }

    /// How many items a list has (the largest number, when it never ends).
    fn list_len(&self) -> i64 {
        match self {
            Self::List(items) => items.len() as i64,
            Self::Cycle { items, .. } if items.is_empty() => 0,
            Self::Cycle { count, .. } => count.unwrap_or(i64::MAX),
            Self::Range { start, end, inclusive } => (end - start + i64::from(*inclusive)).max(0),
            _ => 0,
        }
    }

    /// The item at `index`, `None` outside the list.
    fn list_item(&self, index: i64) -> Value {
        if index < 0 || index >= self.list_len() {
            return Self::None;
        }
        match self {
            Self::List(items) => items[index as usize].clone(),
            Self::Cycle { items, .. } => items[index as usize % items.len()].clone(),
            Self::Range { start, .. } => Self::Int(start + index),
            _ => Self::None,
        }
    }

    /// The first `count` items.
    fn list_take(&self, count: i64) -> Value {
        let count = count.max(0);
        match self {
            Self::List(items) => Self::List(items.iter().take(count as usize).cloned().collect()),
            Self::Cycle { items, count: all } => Self::Cycle { items: items.clone(), count: Some(all.map_or(count, |all| all.min(count))) },
            Self::Range { start, end, inclusive } => {
                let last = end + i64::from(*inclusive);
                Self::Range { start: *start, end: last.min(start.saturating_add(count)), inclusive: false }
            }
            _ => Self::None,
        }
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
    #[error("Exceeded the budget of {0} instructions in a single tick (possible loop without `wait`)")]
    InstructionBudgetExceeded(u32),
    #[error("Program counter out of bounds: {0}")]
    InvalidPc(u32),
    #[error("The script is in the middle of another version of its code: restart it")]
    OtherCode,
}

#[derive(Debug, Clone, PartialEq)]
pub enum StepOutcome {
    YieldedTick,
    WaitingDuration,
    WaitingAsk(u64),
    WaitingForever,
    Returned(Value),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CallFrame {
    pub pc: u32,
    pub ret_reg: Option<u16>,
    pub registers: Vec<Value>,
    pub defers: Vec<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WatchGuard {
    pub kind: WatchKind,
    pub cond_pc: u32,
    pub body_pc: u32,
    pub after_pc: u32,
    pub active: bool,
    pub saved_frame_depth: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WatchKind {
    When,
    Sustained,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Fiber {
    pub frames: Vec<CallFrame>,
    pub wait_remaining: f32,
    pub waiting_forever: bool,
    pub waiting_ask_id: Option<u64>,
    pub finished: bool,
}

impl Fiber {
    fn new(pc: u32, reg_count: u16) -> Self {
        Self {
            frames: vec![CallFrame {
                pc,
                ret_reg: None,
                registers: vec![Value::None; reg_count as usize],
                defers: Vec::new(),
            }],
            wait_remaining: 0.0,
            waiting_forever: false,
            waiting_ask_id: None,
            finished: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParallelGroup {
    pub is_race: bool,
    pub fibers: Vec<Fiber>,
    pub resume_pc: u32,
}

/// Flat state of an `.ox` component/system instance (ready for snapshots and Time-Travel).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskInstance {
    pub state_id: u16,
    pub pc: u32,
    pub wait_remaining: f32,
    pub waiting_forever: bool,
    pub waiting_ask_id: Option<u64>,
    pub registers: Vec<Value>,
    pub frames: Vec<CallFrame>,
    pub watches: Vec<WatchGuard>,
    pub parallel: Option<ParallelGroup>,
    pub fields: HashMap<String, Value>,
    pub ask_responses: HashMap<u64, Value>,
}

impl TaskInstance {
    pub fn from_unit(unit: &CompiledUnit) -> Self {
        let initial = unit
            .states
            .iter()
            .find(|s| s.is_initial)
            .or_else(|| unit.states.first());
        Self::starting_in(unit, initial)
    }

    /// Other code for the same component: its fields stay and the state it is in starts
    /// again. The first one, if that state is gone or needs values from a `become`.
    pub fn restarted(&self, old: Option<&CompiledUnit>, unit: &CompiledUnit) -> Self {
        let state = old.and_then(|old| old.states.iter().find(|state| state.id == self.state_id));
        let same = state.and_then(|state| unit.states.iter().find(|now| now.name == state.name && now.params == 0));
        let fresh = if same.is_some() { Self::starting_in(unit, same) } else { Self::from_unit(unit) };
        Self { fields: self.fields.clone(), ..fresh }
    }

    fn starting_in(unit: &CompiledUnit, state: Option<&CompiledState>) -> Self {
        let (state_id, pc) = state.map(|s| (s.id, s.entry_pc)).unwrap_or((0, 0));
        let mut fields = HashMap::new();
        for f in &unit.fields {
            fields.insert(f.name.clone(), f.default.clone());
        }
        let regs = vec![Value::None; unit.reg_count as usize];
        let frames = if unit.states.is_empty() {
            Vec::new()
        } else {
            vec![CallFrame {
                pc,
                ret_reg: None,
                registers: regs.clone(),
                defers: Vec::new(),
            }]
        };
        Self {
            state_id,
            pc,
            wait_remaining: 0.0,
            waiting_forever: unit.states.is_empty(),
            waiting_ask_id: None,
            registers: regs,
            frames,
            watches: Vec::new(),
            parallel: None,
            fields,
            ask_responses: HashMap::new(),
        }
    }
}

/// Capability level associated with a function exposed with `#[tarsia_fn]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TarsiaCapability {
    ModSafe,
    #[default]
    Gameplay,
    Dev,
}

/// Static descriptor generated by `#[tarsia_fn]`.
#[derive(Clone, Copy)]
pub struct TarsiaFnBinding {
    pub name: &'static str,
    pub capability: TarsiaCapability,
    pub schema: fn() -> crate::types::FnSchema,
    pub call: fn(&[Value]) -> Value,
}

#[derive(Default, Clone)]
pub struct TarsiaNativeRegistry {
    bindings: HashMap<String, TarsiaFnBinding>,
    pub allow_mod_only: bool,
    pub allow_dev: bool,
}

impl TarsiaNativeRegistry {
    pub fn register(&mut self, binding: TarsiaFnBinding) {
        self.bindings.insert(binding.name.to_string(), binding);
    }

    pub fn get(&self, name: &str) -> Option<&TarsiaFnBinding> {
        self.bindings.get(name)
    }

    pub fn call(&self, name: &str, args: &[Value]) -> Option<Value> {
        let binding = self.bindings.get(name)?;
        if binding.capability == TarsiaCapability::Dev && !self.allow_dev {
            return Some(Value::None);
        }
        if self.allow_mod_only && binding.capability != TarsiaCapability::ModSafe {
            return Some(Value::None);
        }
        Some((binding.call)(args))
    }

    pub fn iter(&self) -> impl Iterator<Item = &TarsiaFnBinding> {
        self.bindings.values()
    }
}

/// What a script asks to put in the world.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Spawn {
    /// An entity made of the components in the braces.
    Components,
    /// An entity that runs a component written in Tarsia.
    Component(String),
    /// An instance of an actor, by path or by name; empty if none was chosen.
    Actor(String),
}

/// Bridge to the outside world (Bevy ECS or a mock in tests) with a capability model.
pub trait HostBridge {
    fn self_entity(&self) -> u64 {
        0
    }
    fn call_native(&mut self, name: &str, args: &[Value]) -> Value;
    /// A random number, for `shuffled()`.
    fn random(&mut self) -> u64 {
        0
    }
    fn read_cvar(&mut self, name: &str) -> Value {
        let _ = name;
        Value::None
    }
    fn physics_raycast_any(&mut self, from: [f32; 3], to: [f32; 3], ignore: &[u64]) -> bool {
        let _ = (from, to, ignore);
        false
    }
    fn nav_move_to(&mut self, entity: u64, point: [f32; 3], speed: f32) -> bool {
        let _ = (entity, point, speed);
        true
    }
    fn nav_follow(&mut self, entity: u64, target: u64, speed: f32) {
        let _ = (entity, target, speed);
    }
    fn get_component_field(&mut self, entity: u64, component: &str, field: &str) -> Value {
        let _ = (entity, component, field);
        Value::None
    }
    fn set_component_field(&mut self, entity: u64, component: &str, field: &str, value: Value) {
        let _ = (entity, component, field, value);
    }
    fn query_entities(&mut self, with: &[String], without: &[String], within: Option<(f32, [f32; 3])>) -> Vec<u64> {
        let _ = (with, without, within);
        Vec::new()
    }
    fn emit_send(&mut self, event_name: &str, args: Vec<Value>, target: Option<u64>);
    fn emit_ask(&mut self, request_name: &str, args: Vec<Value>, target: u64) -> u64 {
        let _ = (request_name, args, target);
        0
    }
    fn emit_spawn(&mut self, what: Spawn, fields: Vec<(String, Value)>) -> u64 {
        let _ = (what, fields);
        0
    }
    fn emit_despawn(&mut self, entity: u64) {
        let _ = entity;
    }
}

#[derive(Default)]
pub struct NullHost {
    pub sent: Vec<(String, Vec<Value>, Option<u64>)>,
    next_ask: u64,
}

impl HostBridge for NullHost {
    fn call_native(&mut self, name: &str, args: &[Value]) -> Value {
        match name {
            "vec3" => Value::Vec3([
                args.first().map(|v| v.as_f32()).unwrap_or(0.0),
                args.get(1).map(|v| v.as_f32()).unwrap_or(0.0),
                args.get(2).map(|v| v.as_f32()).unwrap_or(0.0),
            ]),
            "vec2" => Value::Vec2([
                args.first().map(|v| v.as_f32()).unwrap_or(0.0),
                args.get(1).map(|v| v.as_f32()).unwrap_or(0.0),
            ]),
            "clamp" => {
                let x = args.first().map(|v| v.as_f32()).unwrap_or(0.0);
                let mn = args.get(1).map(|v| v.as_f32()).unwrap_or(0.0);
                let mx = args.get(2).map(|v| v.as_f32()).unwrap_or(1.0);
                Value::Float(x.clamp(mn, mx))
            }
            "lerp" | "mix" => mix_values(args),
            "distance" => {
                if let (Some(Value::Vec3(a)), Some(Value::Vec3(b))) = (args.first(), args.get(1)) {
                    let dx = a[0] - b[0];
                    let dy = a[1] - b[1];
                    let dz = a[2] - b[2];
                    Value::Float((dx * dx + dy * dy + dz * dz).sqrt())
                } else {
                    Value::Float(0.0)
                }
            }
            _ => Value::None,
        }
    }
    fn emit_send(&mut self, event_name: &str, args: Vec<Value>, target: Option<u64>) {
        self.sent.push((event_name.to_string(), args, target));
    }
    fn emit_ask(&mut self, _request_name: &str, _args: Vec<Value>, _target: u64) -> u64 {
        self.next_ask += 1;
        self.next_ask
    }
}

pub struct Vm {
    pub instruction_budget: u32,
    pub custom_fns: TarsiaNativeRegistry,
}

impl Default for Vm {
    fn default() -> Self {
        Self {
            instruction_budget: 10_000,
            custom_fns: TarsiaNativeRegistry::default(),
        }
    }
}

impl Vm {
    /// Runs a handler synchronously (`on Event` or `on Request -> R`).
    pub fn invoke_handler(
        &self,
        unit: &CompiledUnit,
        inst: &mut TaskInstance,
        entry_pc: u32,
        args: &[Value],
        host: &mut dyn HostBridge,
    ) -> Result<Value, VmError> {
        let mut frame = CallFrame {
            pc: entry_pc,
            ret_reg: None,
            registers: vec![Value::None; unit.reg_count as usize],
            defers: Vec::new(),
        };
        for (i, v) in args.iter().enumerate() {
            if i < frame.registers.len() {
                frame.registers[i] = v.clone();
            }
        }
        let mut frames = vec![frame];
        let mut watches = Vec::new();
        let mut budget = self.instruction_budget;
        let outcome = self.run_frames(
            unit,
            &mut frames,
            &mut inst.fields,
            &mut watches,
            &mut inst.ask_responses,
            None,
            0.0,
            &mut budget,
            host,
        )?;
        match outcome {
            RunSignal::Returned(v) => Ok(v),
            RunSignal::BecomeState(sid, bargs) => {
                self.switch_state(unit, inst, sid, &bargs, host)?;
                Ok(Value::Void)
            }
            _ => Ok(Value::Void),
        }
    }

    pub fn step_tick(
        &self,
        unit: &CompiledUnit,
        inst: &mut TaskInstance,
        dt_secs: f32,
        host: &mut dyn HostBridge,
    ) -> Result<StepOutcome, VmError> {
        if inst.waiting_forever && inst.watches.is_empty() {
            return Ok(StepOutcome::WaitingForever);
        }
        // A state taken from another version of the code (a snapshot) would read registers
        // that are not there.
        let fibers = inst.parallel.iter().flat_map(|group| group.fibers.iter().flat_map(|fiber| &fiber.frames));
        if inst.frames.iter().chain(fibers).any(|frame| frame.registers.len() < unit.reg_count as usize) {
            return Err(VmError::OtherCode);
        }

        let mut budget = self.instruction_budget;

        // 1. Re-evaluates the active `when` and `sustained` before advancing
        if let Some(outcome) = self.evaluate_watches(unit, inst, &mut budget, host)? {
            return Ok(outcome);
        }

        // 2. If there is a parallel group (`race` / `sync` / `sync for` / `race for`), advances its branches
        if let Some(mut group) = inst.parallel.take() {
            let mut any_finished = false;
            let mut all_finished = true;
            for fiber in &mut group.fibers {
                if fiber.finished {
                    any_finished = true;
                    continue;
                }
                if let Some(aid) = fiber.waiting_ask_id {
                    if let Some(ans) = inst.ask_responses.remove(&aid) {
                        fiber.waiting_ask_id = None;
                        if let Some(top) = fiber.frames.last_mut() {
                            if let Some(rr) = top.ret_reg {
                                top.registers[rr as usize] = ans;
                            }
                        }
                    } else {
                        all_finished = false;
                        continue;
                    }
                }
                if fiber.wait_remaining > 0.0 {
                    fiber.wait_remaining = (fiber.wait_remaining - dt_secs).max(0.0);
                    if fiber.wait_remaining > 0.0 {
                        all_finished = false;
                        continue;
                    }
                }
                let sig = self.run_frames(
                    unit,
                    &mut fiber.frames,
                    &mut inst.fields,
                    &mut inst.watches,
                    &mut inst.ask_responses,
                    None,
                    dt_secs,
                    &mut budget,
                    host,
                )?;
                match sig {
                    RunSignal::Returned(_) | RunSignal::WaitForever => {
                        fiber.finished = true;
                        any_finished = true;
                    }
                    RunSignal::BecomeState(sid, bargs) => {
                        self.switch_state(unit, inst, sid, &bargs, host)?;
                        return self.step_tick(unit, inst, 0.0, host);
                    }
                    RunSignal::WaitTick => {
                        all_finished = false;
                    }
                    RunSignal::WaitDuration(s) => {
                        fiber.wait_remaining = s;
                        all_finished = false;
                    }
                    RunSignal::WaitAsk(id) => {
                        fiber.waiting_ask_id = Some(id);
                        all_finished = false;
                    }
                    RunSignal::SpawnParallel(_) => {
                        all_finished = false;
                    }
                }
            }

            let done = if group.is_race { any_finished } else { all_finished };
            if done {
                // Runs any `defer` of the interrupted branches
                for fiber in &mut group.fibers {
                    self.run_defers(unit, &mut fiber.frames, &mut inst.fields, &mut budget, host)?;
                }
                if let Some(top) = inst.frames.last_mut() {
                    top.pc = group.resume_pc;
                }
            } else {
                inst.parallel = Some(group);
                return Ok(StepOutcome::YieldedTick);
            }
        }

        // 3. Checks the wait on `ask` or `wait duration` of the main flow
        if let Some(aid) = inst.waiting_ask_id {
            if let Some(ans) = inst.ask_responses.remove(&aid) {
                inst.waiting_ask_id = None;
                if let Some(top) = inst.frames.last_mut() {
                    if let Some(rr) = top.ret_reg {
                        top.registers[rr as usize] = ans;
                    }
                }
            } else {
                return Ok(StepOutcome::WaitingAsk(aid));
            }
        }

        if inst.wait_remaining > 0.0 {
            inst.wait_remaining = (inst.wait_remaining - dt_secs).max(0.0);
            if inst.wait_remaining > 0.0 {
                return Ok(StepOutcome::WaitingDuration);
            }
        }

        if inst.waiting_forever {
            return Ok(StepOutcome::WaitingForever);
        }

        if inst.frames.is_empty() {
            inst.frames.push(CallFrame {
                pc: inst.pc,
                ret_reg: None,
                registers: inst.registers.clone(),
                defers: Vec::new(),
            });
        }

        let sig = self.run_frames(
            unit,
            &mut inst.frames,
            &mut inst.fields,
            &mut inst.watches,
            &mut inst.ask_responses,
            None,
            dt_secs,
            &mut budget,
            host,
        )?;

        // Synchronizes `pc` / `registers` on the top level for compatibility with simple snapshots
        if let Some(top) = inst.frames.first() {
            inst.pc = top.pc;
            inst.registers = top.registers.clone();
        }

        match sig {
            RunSignal::WaitTick => Ok(StepOutcome::YieldedTick),
            RunSignal::WaitDuration(secs) => {
                inst.wait_remaining = secs;
                Ok(StepOutcome::WaitingDuration)
            }
            RunSignal::WaitAsk(id) => {
                inst.waiting_ask_id = Some(id);
                Ok(StepOutcome::WaitingAsk(id))
            }
            RunSignal::WaitForever => {
                inst.waiting_forever = true;
                Ok(StepOutcome::WaitingForever)
            }
            RunSignal::Returned(v) => Ok(StepOutcome::Returned(v)),
            RunSignal::BecomeState(sid, bargs) => {
                self.switch_state(unit, inst, sid, &bargs, host)?;
                self.step_tick(unit, inst, 0.0, host)
            }
            RunSignal::SpawnParallel(group) => {
                inst.parallel = Some(group);
                self.step_tick(unit, inst, 0.0, host)
            }
        }
    }

    fn evaluate_watches(
        &self,
        unit: &CompiledUnit,
        inst: &mut TaskInstance,
        budget: &mut u32,
        host: &mut dyn HostBridge,
    ) -> Result<Option<StepOutcome>, VmError> {
        let mut idx = 0;
        let parent_regs: Vec<Value> = inst
            .frames
            .first()
            .map(|f| f.registers.clone())
            .unwrap_or_else(|| inst.registers.clone());
        while idx < inst.watches.len() {
            let w = inst.watches[idx].clone();
            let cond_val = self.eval_subprogram_with_regs(
                unit,
                w.cond_pc,
                &parent_regs,
                &mut inst.fields,
                budget,
                host,
            )?;
            match w.kind {
                WatchKind::When => {
                    let triggered = match &cond_val {
                        Value::Bool(b) => *b,
                        Value::None | Value::Void => false,
                        _ => true,
                    };
                    if triggered {
                        // Injects any binding (`when let player = ...`) into the first register of the body
                        let mut body_frames = vec![CallFrame {
                            pc: w.body_pc,
                            ret_reg: None,
                            registers: {
                                let mut r = vec![Value::None; unit.reg_count as usize];
                                if !r.is_empty() {
                                    r[0] = cond_val;
                                }
                                r
                            },
                            defers: Vec::new(),
                        }];
                        let sig = self.run_frames(
                            unit,
                            &mut body_frames,
                            &mut inst.fields,
                            &mut inst.watches,
                            &mut inst.ask_responses,
                            None,
                            0.0,
                            budget,
                            host,
                        )?;
                        if let RunSignal::BecomeState(sid, bargs) = sig {
                            self.switch_state(unit, inst, sid, &bargs, host)?;
                            return Ok(Some(self.step_tick(unit, inst, 0.0, host)?));
                        }
                    }
                }
                WatchKind::Sustained => {
                    if w.active && !cond_val.as_bool() {
                        // The continuous condition has dropped: cancels the body, runs the defers and jumps past the block
                        inst.watches.remove(idx);
                        inst.parallel = None;
                        while inst.frames.len() > w.saved_frame_depth {
                            let mut f = inst.frames.pop().unwrap();
                            self.run_frame_defers(unit, &mut f, &mut inst.fields, budget, host)?;
                        }
                        if let Some(top) = inst.frames.last_mut() {
                            self.run_frame_defers(unit, top, &mut inst.fields, budget, host)?;
                            top.pc = w.after_pc;
                        }
                        inst.wait_remaining = 0.0;
                        inst.waiting_forever = false;
                        continue;
                    }
                }
            }
            idx += 1;
        }
        Ok(None)
    }

    fn eval_subprogram(
        &self,
        unit: &CompiledUnit,
        entry_pc: u32,
        fields: &mut HashMap<String, Value>,
        budget: &mut u32,
        host: &mut dyn HostBridge,
    ) -> Result<Value, VmError> {
        self.eval_subprogram_with_regs(unit, entry_pc, &[], fields, budget, host)
    }

    fn eval_subprogram_with_regs(
        &self,
        unit: &CompiledUnit,
        entry_pc: u32,
        seed_regs: &[Value],
        fields: &mut HashMap<String, Value>,
        budget: &mut u32,
        host: &mut dyn HostBridge,
    ) -> Result<Value, VmError> {
        let mut registers = vec![Value::None; unit.reg_count as usize];
        for (i, v) in seed_regs.iter().enumerate() {
            if i < registers.len() {
                registers[i] = v.clone();
            }
        }
        let mut frames = vec![CallFrame {
            pc: entry_pc,
            ret_reg: None,
            registers,
            defers: Vec::new(),
        }];
        let mut watches = Vec::new();
        let mut asks = HashMap::new();
        match self.run_frames(
            unit,
            &mut frames,
            fields,
            &mut watches,
            &mut asks,
            None,
            0.0,
            budget,
            host,
        )? {
            RunSignal::Returned(v) => Ok(v),
            _ => Ok(Value::None),
        }
    }

    fn switch_state(
        &self,
        unit: &CompiledUnit,
        inst: &mut TaskInstance,
        state_id: u16,
        args: &[Value],
        host: &mut dyn HostBridge,
    ) -> Result<(), VmError> {
        let mut budget = self.instruction_budget;
        self.run_defers(unit, &mut inst.frames, &mut inst.fields, &mut budget, host)?;
        inst.watches.clear();
        inst.parallel = None;
        inst.wait_remaining = 0.0;
        inst.waiting_forever = false;
        inst.waiting_ask_id = None;

        if let Some(st) = unit.states.iter().find(|s| s.id == state_id) {
            inst.state_id = st.id;
            inst.pc = st.entry_pc;
            let mut regs = vec![Value::None; unit.reg_count as usize];
            for (i, v) in args.iter().enumerate() {
                if i < regs.len() {
                    regs[i] = v.clone();
                }
            }
            inst.registers = regs.clone();
            inst.frames = vec![CallFrame {
                pc: st.entry_pc,
                ret_reg: None,
                registers: regs,
                defers: Vec::new(),
            }];
        }
        Ok(())
    }

    fn run_defers(
        &self,
        unit: &CompiledUnit,
        frames: &mut Vec<CallFrame>,
        fields: &mut HashMap<String, Value>,
        budget: &mut u32,
        host: &mut dyn HostBridge,
    ) -> Result<(), VmError> {
        while let Some(mut f) = frames.pop() {
            self.run_frame_defers(unit, &mut f, fields, budget, host)?;
        }
        Ok(())
    }

    fn run_frame_defers(
        &self,
        unit: &CompiledUnit,
        frame: &mut CallFrame,
        fields: &mut HashMap<String, Value>,
        budget: &mut u32,
        host: &mut dyn HostBridge,
    ) -> Result<(), VmError> {
        while let Some(defer_pc) = frame.defers.pop() {
            let _ = self.eval_subprogram(unit, defer_pc, fields, budget, host)?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn run_frames(
        &self,
        unit: &CompiledUnit,
        frames: &mut Vec<CallFrame>,
        fields: &mut HashMap<String, Value>,
        watches: &mut Vec<WatchGuard>,
        _ask_responses: &mut HashMap<u64, Value>,
        _pending_ret: Option<Value>,
        _dt_secs: f32,
        budget: &mut u32,
        host: &mut dyn HostBridge,
    ) -> Result<RunSignal, VmError> {
        loop {
            if *budget == 0 {
                return Err(VmError::InstructionBudgetExceeded(self.instruction_budget));
            }
            *budget -= 1;

            let Some(frame) = frames.last_mut() else {
                return Ok(RunSignal::Returned(Value::Void));
            };
            let op = unit
                .code
                .get(frame.pc as usize)
                .ok_or(VmError::InvalidPc(frame.pc))?;
            frame.pc += 1;

            match op {
                Op::LoadConst { dst, idx } => {
                    frame.registers[*dst as usize] = unit.constants[*idx as usize].clone();
                }
                Op::Move { dst, src } => {
                    frame.registers[*dst as usize] = frame.registers[*src as usize].clone();
                }
                Op::Neg { dst, src } => {
                    frame.registers[*dst as usize] = match &frame.registers[*src as usize] {
                        Value::Int(i) => Value::Int(-i),
                        Value::Float(f) => Value::Float(-f),
                        Value::Duration(d) => Value::Duration(-d),
                        Value::Angle(a) => Value::Angle(-a),
                        Value::Vec2(v) => Value::Vec2(v.map(|part| -part)),
                        Value::Vec3(v) => Value::Vec3(v.map(|part| -part)),
                        v => v.clone(),
                    };
                }
                Op::Not { dst, src } => {
                    frame.registers[*dst as usize] = Value::Bool(!frame.registers[*src as usize].as_bool());
                }
                Op::IsSome { dst, src } => {
                    frame.registers[*dst as usize] = Value::Bool(frame.registers[*src as usize].is_some());
                }
                Op::Add { dst, a, b } => {
                    frame.registers[*dst as usize] = add_val(&frame.registers[*a as usize], &frame.registers[*b as usize]);
                }
                Op::Sub { dst, a, b } => {
                    frame.registers[*dst as usize] = sub_val(&frame.registers[*a as usize], &frame.registers[*b as usize]);
                }
                Op::Mul { dst, a, b } => {
                    frame.registers[*dst as usize] = mul_val(&frame.registers[*a as usize], &frame.registers[*b as usize]);
                }
                Op::Div { dst, a, b } => {
                    frame.registers[*dst as usize] = div_val(&frame.registers[*a as usize], &frame.registers[*b as usize]);
                }
                Op::Rem { dst, a, b } => {
                    frame.registers[*dst as usize] = bin_num(&frame.registers[*a as usize], &frame.registers[*b as usize], |x, y| if y != 0 { x % y } else { 0 }, |x, y| x % y);
                }
                Op::Eq { dst, a, b } => {
                    frame.registers[*dst as usize] = Value::Bool(same_value(&frame.registers[*a as usize], &frame.registers[*b as usize]));
                }
                Op::Ne { dst, a, b } => {
                    frame.registers[*dst as usize] = Value::Bool(!same_value(&frame.registers[*a as usize], &frame.registers[*b as usize]));
                }
                Op::Lt { dst, a, b } => {
                    frame.registers[*dst as usize] = Value::Bool(frame.registers[*a as usize].as_f32() < frame.registers[*b as usize].as_f32());
                }
                Op::Le { dst, a, b } => {
                    frame.registers[*dst as usize] = Value::Bool(frame.registers[*a as usize].as_f32() <= frame.registers[*b as usize].as_f32());
                }
                Op::Gt { dst, a, b } => {
                    frame.registers[*dst as usize] = Value::Bool(frame.registers[*a as usize].as_f32() > frame.registers[*b as usize].as_f32());
                }
                Op::Ge { dst, a, b } => {
                    frame.registers[*dst as usize] = Value::Bool(frame.registers[*a as usize].as_f32() >= frame.registers[*b as usize].as_f32());
                }
                Op::Jump { target } => {
                    frame.pc = *target;
                }
                Op::JumpIfFalse { cond, target } => {
                    if !frame.registers[*cond as usize].as_bool() {
                        frame.pc = *target;
                    }
                }
                Op::JumpIfNone { val, target } => {
                    if !frame.registers[*val as usize].is_some() {
                        frame.pc = *target;
                    }
                }
                Op::GetSelfField { dst, name_idx } => {
                    let name = &unit.strings[*name_idx as usize];
                    frame.registers[*dst as usize] = fields.get(name).cloned().unwrap_or(Value::None);
                }
                Op::SetSelfField { name_idx, src } => {
                    let name = unit.strings[*name_idx as usize].clone();
                    fields.insert(name, frame.registers[*src as usize].clone());
                }
                Op::GetSelfEntity { dst } => {
                    frame.registers[*dst as usize] = Value::Entity(host.self_entity());
                }
                Op::MakeList { dst, start, count } => {
                    let s = *start as usize;
                    let items = frame.registers[s..s + *count as usize].to_vec();
                    frame.registers[*dst as usize] = Value::List(items);
                }
                Op::MakeRange { dst, start, end, inclusive } => {
                    let a = frame.registers[*start as usize].as_i64();
                    let b = frame.registers[*end as usize].as_i64();
                    frame.registers[*dst as usize] = Value::Range {
                        start: a,
                        end: b,
                        inclusive: *inclusive,
                    };
                }
                Op::ListLen { dst, list } => {
                    frame.registers[*dst as usize] = Value::Int(frame.registers[*list as usize].list_len());
                }
                Op::ListGet { dst, list, idx } => {
                    let i = frame.registers[*idx as usize].as_i64();
                    frame.registers[*dst as usize] = frame.registers[*list as usize].list_item(i);
                }
                Op::GetField { dst, base, comp_idx, field_idx } => {
                    let comp = &unit.strings[*comp_idx as usize];
                    let field = &unit.strings[*field_idx as usize];
                    let out = match &frame.registers[*base as usize] {
                        // The script's own fields as they are now, not at the start of the tick.
                        Value::Entity(eid) if *eid == host.self_entity() && *comp == unit.name => {
                            fields.get(field).cloned().unwrap_or(Value::None)
                        }
                        Value::Entity(eid) => host.get_component_field(*eid, comp, field),
                        Value::Vec3(v) => match field.as_str() {
                            "x" => Value::Float(v[0]),
                            "y" => Value::Float(v[1]),
                            "z" => Value::Float(v[2]),
                            _ => Value::None,
                        },
                        Value::Vec2(v) => match field.as_str() {
                            "x" => Value::Float(v[0]),
                            "y" => Value::Float(v[1]),
                            _ => Value::None,
                        },
                        // The `dt` of `on tick` is a plain number of seconds.
                        Value::Duration(s) | Value::Float(s) if field == "seconds" => Value::Float(*s),
                        list @ (Value::List(_) | Value::Cycle { .. } | Value::Range { .. }) => match field.as_str() {
                            "is_empty" => Value::Bool(list.list_len() == 0),
                            "len" => Value::Int(list.list_len()),
                            _ => Value::None,
                        },
                        _ => Value::None,
                    };
                    frame.registers[*dst as usize] = out;
                }
                Op::SetField { base, comp_idx, field_idx, src } => {
                    let comp = &unit.strings[*comp_idx as usize];
                    let field = &unit.strings[*field_idx as usize];
                    let val = frame.registers[*src as usize].clone();
                    if let Value::Entity(eid) = frame.registers[*base as usize] {
                        if eid == host.self_entity() && *comp == unit.name {
                            fields.insert(field.clone(), val);
                        } else {
                            host.set_component_field(eid, comp, field, val);
                        }
                    }
                }
                Op::SetAxis { vec, axis_idx, src } => {
                    let value = frame.registers[*src as usize].as_f32();
                    let axis = match unit.strings[*axis_idx as usize].as_str() {
                        "x" => 0,
                        "y" => 1,
                        _ => 2,
                    };
                    let parts: &mut [f32] = match &mut frame.registers[*vec as usize] {
                        Value::Vec2(parts) => parts,
                        Value::Vec3(parts) => parts,
                        _ => &mut [],
                    };
                    if let Some(part) = parts.get_mut(axis) {
                        *part = value;
                    }
                }
                Op::QueryEntities { dst, with_start, with_count, without_start, without_count, radius_reg, origin_reg } => {
                    let with: Vec<String> = unit.strings[*with_start as usize..*with_start as usize + *with_count as usize].to_vec();
                    let without: Vec<String> = unit.strings[*without_start as usize..*without_start as usize + *without_count as usize].to_vec();
                    let within = radius_reg.zip(*origin_reg).and_then(|(rr, or)| {
                        let rad = frame.registers[rr as usize].as_f32();
                        match frame.registers[or as usize] {
                            Value::Vec3(pos) => Some((rad, pos)),
                            _ => None,
                        }
                    });
                    let ids = host.query_entities(&with, &without, within);
                    frame.registers[*dst as usize] = Value::List(ids.into_iter().map(Value::Entity).collect());
                }
                Op::CallNative { dst, name_idx, args_start, arg_count } => {
                    let name = &unit.strings[*name_idx as usize];
                    let start = *args_start as usize;
                    let end = start + *arg_count as usize;
                    let slice = &frame.registers[start..end];
                    match name.as_str() {
                        "NavAgent.move_to" => {
                            let point = match slice.first() {
                                Some(Value::Vec3(p)) => *p,
                                _ => [0.0; 3],
                            };
                            let speed = slice.get(1).filter(|v| v.is_some()).map_or(3.0, Value::as_f32);
                            if !host.nav_move_to(host.self_entity(), point, speed) {
                                frame.pc -= 1;
                                return Ok(RunSignal::WaitTick);
                            }
                            frame.registers[*dst as usize] = Value::Bool(true);
                        }
                        "NavAgent.follow" => {
                            let target = match slice.first() {
                                Some(Value::Entity(e)) => *e,
                                _ => 0,
                            };
                            let speed = slice.get(1).filter(|v| v.is_some()).map_or(3.0, Value::as_f32);
                            host.nav_follow(host.self_entity(), target, speed);
                            frame.registers[*dst as usize] = Value::Void;
                        }
                        "Physics.raycast_any" => {
                            let from = match slice.first() {
                                Some(Value::Vec3(p)) => *p,
                                _ => [0.0; 3],
                            };
                            let to = match slice.get(1) {
                                Some(Value::Vec3(p)) => *p,
                                _ => from,
                            };
                            let ignore: Vec<u64> = match slice.get(2) {
                                Some(Value::List(items)) => items
                                    .iter()
                                    .filter_map(|v| match v {
                                        Value::Entity(e) => Some(*e),
                                        _ => None,
                                    })
                                    .collect(),
                                _ => Vec::new(),
                            };
                            let hit = host.physics_raycast_any(from, to, &ignore);
                            frame.registers[*dst as usize] = Value::Bool(hit);
                        }
                        "[].get" => {
                            let index = slice.get(1).map_or(0, Value::as_i64);
                            let item = slice.first().map_or(Value::None, |list| list.list_item(index));
                            frame.registers[*dst as usize] = item;
                        }
                        "[].take" => {
                            let count = slice.get(1).map_or(0, Value::as_i64);
                            let taken = slice.first().map_or(Value::None, |list| list.list_take(count));
                            frame.registers[*dst as usize] = taken;
                        }
                        "[].cycled" => {
                            let cycle = match slice.first() {
                                Some(Value::List(items)) => Value::Cycle { items: items.clone(), count: None },
                                other => other.cloned().unwrap_or(Value::None),
                            };
                            frame.registers[*dst as usize] = cycle;
                        }
                        "[].shuffled" => {
                            let mut list = slice.first().cloned().unwrap_or(Value::None);
                            if let Value::List(items) = &mut list {
                                for last in (1..items.len()).rev() {
                                    items.swap(last, (host.random() % (last as u64 + 1)) as usize);
                                }
                            }
                            frame.registers[*dst as usize] = list;
                        }
                        "cvar.get" | "cvar.get_float" => {
                            let cname = match slice.first() {
                                Some(Value::String(s)) => s.as_str(),
                                _ => "",
                            };
                            let v = host.read_cvar(cname);
                            frame.registers[*dst as usize] = Value::Float(v.as_f32());
                        }
                        "cvar.get_int" => {
                            let cname = match slice.first() {
                                Some(Value::String(s)) => s.as_str(),
                                _ => "",
                            };
                            let v = host.read_cvar(cname);
                            frame.registers[*dst as usize] = Value::Int(v.as_i64());
                        }
                        "cvar.get_bool" => {
                            let cname = match slice.first() {
                                Some(Value::String(s)) => s.as_str(),
                                _ => "",
                            };
                            let v = host.read_cvar(cname);
                            frame.registers[*dst as usize] = Value::Bool(v.as_bool());
                        }
                        "cvar.get_string" => {
                            let cname = match slice.first() {
                                Some(Value::String(s)) => s.as_str(),
                                _ => "",
                            };
                            let v = host.read_cvar(cname);
                            let s = match v {
                                Value::String(s) => s,
                                Value::Bool(b) => b.to_string(),
                                Value::Int(i) => i.to_string(),
                                Value::Float(f) => f.to_string(),
                                _ => String::new(),
                            };
                            frame.registers[*dst as usize] = Value::String(s);
                        }
                        _ => {
                            let out = if let Some(val) = self.custom_fns.call(name, slice) {
                                val
                            } else {
                                host.call_native(name, slice)
                            };
                            frame.registers[*dst as usize] = out;
                        }
                    }
                }
                Op::CallFn { dst, fn_idx, args_start, arg_count } => {
                    let fdef = &unit.functions[*fn_idx as usize];
                    let mut child_regs = vec![Value::None; fdef.reg_count.max(unit.reg_count) as usize];
                    let s = *args_start as usize;
                    for i in 0..*arg_count as usize {
                        child_regs[i] = frame.registers[s + i].clone();
                    }
                    frames.push(CallFrame {
                        pc: fdef.entry_pc,
                        ret_reg: Some(*dst),
                        registers: child_regs,
                        defers: Vec::new(),
                    });
                }
                Op::RegisterWatch { kind, cond_pc, body_pc, after_pc } => {
                    let depth = frames.len();
                    watches.push(WatchGuard {
                        kind: *kind,
                        cond_pc: *cond_pc,
                        body_pc: *body_pc,
                        after_pc: *after_pc,
                        active: true,
                        saved_frame_depth: depth,
                    });
                }
                Op::UnregisterWatch => {
                    if let Some(pos) = watches.iter().rposition(|w| w.kind == WatchKind::Sustained) {
                        watches.remove(pos);
                    }
                }
                Op::PushDefer { defer_pc } => {
                    frame.defers.push(*defer_pc);
                }
                Op::PopAndRunDefer => {
                    if let Some(dpc) = frame.defers.pop() {
                        let _ = self.eval_subprogram(unit, dpc, fields, budget, host)?;
                    }
                }
                Op::SpawnParallel { is_race, branches_start, branch_count, resume_pc } => {
                    let mut fibers = Vec::with_capacity(*branch_count as usize);
                    for i in 0..*branch_count as usize {
                        let bpc = unit.branch_pcs[*branches_start as usize + i];
                        let mut f = Fiber::new(bpc, unit.reg_count);
                        // Copies the current local registers so closures see the variables
                        f.frames[0].registers = frame.registers.clone();
                        fibers.push(f);
                    }
                    return Ok(RunSignal::SpawnParallel(ParallelGroup {
                        is_race: *is_race,
                        fibers,
                        resume_pc: *resume_pc,
                    }));
                }
                Op::WaitTick => {
                    return Ok(RunSignal::WaitTick);
                }
                Op::WaitDuration { secs_reg } => {
                    let secs = frame.registers[*secs_reg as usize].as_f32();
                    if secs > 0.0 {
                        return Ok(RunSignal::WaitDuration(secs));
                    }
                }
                Op::WaitForever => {
                    return Ok(RunSignal::WaitForever);
                }
                Op::BecomeState { state_id, args_start, arg_count } => {
                    let s = *args_start as usize;
                    let args = frame.registers[s..s + *arg_count as usize].to_vec();
                    return Ok(RunSignal::BecomeState(*state_id, args));
                }
                Op::EmitSend { event_idx, args_start, arg_count, target_reg } => {
                    let ev = &unit.strings[*event_idx as usize];
                    let s = *args_start as usize;
                    let args = frame.registers[s..s + *arg_count as usize].to_vec();
                    let target = target_reg.and_then(|r| match frame.registers[r as usize] {
                        Value::Entity(id) => Some(id),
                        _ => None,
                    });
                    host.emit_send(ev, args, target);
                }
                Op::EmitAsk { dst, req_idx, args_start, arg_count, target_reg } => {
                    let req = &unit.strings[*req_idx as usize];
                    let s = *args_start as usize;
                    let args = frame.registers[s..s + *arg_count as usize].to_vec();
                    let target = match frame.registers[*target_reg as usize] {
                        Value::Entity(id) => id,
                        _ => 0,
                    };
                    frame.ret_reg = Some(*dst);
                    let ask_id = host.emit_ask(req, args, target);
                    return Ok(RunSignal::WaitAsk(ask_id));
                }
                Op::EmitSpawn { dst, what, fields_start, field_count } => {
                    let what = match what {
                        SpawnOp::Components => Spawn::Components,
                        SpawnOp::Component(name) => Spawn::Component(unit.strings[*name as usize].clone()),
                        SpawnOp::Actor(name) => Spawn::Actor(unit.strings[*name as usize].clone()),
                        SpawnOp::Value(reg) => match &frame.registers[*reg as usize] {
                            Value::String(actor) => Spawn::Actor(actor.clone()),
                            _ => Spawn::Actor(String::new()),
                        },
                    };
                    let mut pairs = Vec::with_capacity(*field_count as usize);
                    for i in 0..*field_count as usize {
                        let (k_idx, v_reg) = unit.spawn_fields[*fields_start as usize + i];
                        pairs.push((unit.strings[k_idx as usize].clone(), frame.registers[v_reg as usize].clone()));
                    }
                    let eid = host.emit_spawn(what, pairs);
                    frame.registers[*dst as usize] = Value::Entity(eid);
                }
                Op::EmitDespawn { target_reg } => {
                    if let Value::Entity(eid) = frame.registers[*target_reg as usize] {
                        host.emit_despawn(eid);
                    }
                }
                Op::Return { src } => {
                    let val = src
                        .map(|r| frame.registers[r as usize].clone())
                        .unwrap_or(Value::Void);
                    let mut popped = frames.pop().unwrap();
                    self.run_frame_defers(unit, &mut popped, fields, budget, host)?;
                    if let Some(caller) = frames.last_mut() {
                        if let Some(rr) = popped.ret_reg {
                            caller.registers[rr as usize] = val;
                        }
                    } else {
                        return Ok(RunSignal::Returned(val));
                    }
                }
            }
        }
    }
}

enum RunSignal {
    WaitTick,
    WaitDuration(f32),
    WaitAsk(u64),
    WaitForever,
    Returned(Value),
    BecomeState(u16, Vec<Value>),
    SpawnParallel(ParallelGroup),
}

fn add_val(a: &Value, b: &Value) -> Value {
    match (a, b) {
        (Value::Vec3(x), Value::Vec3(y)) => Value::Vec3([x[0] + y[0], x[1] + y[1], x[2] + y[2]]),
        (Value::Vec2(x), Value::Vec2(y)) => Value::Vec2([x[0] + y[0], x[1] + y[1]]),
        (Value::String(x), Value::String(y)) => Value::String(format!("{x}{y}")),
        _ => bin_num(a, b, |x, y| x + y, |x, y| x + y),
    }
}

fn sub_val(a: &Value, b: &Value) -> Value {
    match (a, b) {
        (Value::Vec3(x), Value::Vec3(y)) => Value::Vec3([x[0] - y[0], x[1] - y[1], x[2] - y[2]]),
        (Value::Vec2(x), Value::Vec2(y)) => Value::Vec2([x[0] - y[0], x[1] - y[1]]),
        _ => bin_num(a, b, |x, y| x - y, |x, y| x - y),
    }
}

fn mul_val(a: &Value, b: &Value) -> Value {
    by_part(a, b, |x, y| x * y).unwrap_or_else(|| bin_num(a, b, |x, y| x * y, |x, y| x * y))
}

fn div_val(a: &Value, b: &Value) -> Value {
    let divide = |x: f32, y: f32| if y != 0.0 { x / y } else { 0.0 };
    match (a, b) {
        // How many times one goes in the other.
        (Value::Duration(x), Value::Duration(y)) | (Value::Angle(x), Value::Angle(y)) => Value::Float(divide(*x, *y)),
        _ => by_part(a, b, divide).unwrap_or_else(|| bin_num(a, b, |x, y| if y != 0 { x / y } else { 0 }, divide)),
    }
}

/// `a op b` for `+ - * /`, `None` for the other operators.
pub(crate) fn arithmetic(op: crate::ast::BinaryOp, a: &Value, b: &Value) -> Option<Value> {
    use crate::ast::BinaryOp;
    Some(match op {
        BinaryOp::Add => add_val(a, b),
        BinaryOp::Sub => sub_val(a, b),
        BinaryOp::Mul => mul_val(a, b),
        BinaryOp::Div => div_val(a, b),
        _ => return None,
    })
}

/// `f` on each part of two vectors or colours, or of one of them and a number;
/// `None` when neither has parts.
fn by_part(a: &Value, b: &Value, f: impl Fn(f32, f32) -> f32) -> Option<Value> {
    use std::array::from_fn;
    let number = |value: &Value| {
        matches!(value, Value::Int(_) | Value::Float(_) | Value::Duration(_) | Value::Angle(_)).then(|| value.as_f32())
    };
    Some(match (a, b) {
        (Value::Vec2(x), Value::Vec2(y)) => Value::Vec2(from_fn(|i| f(x[i], y[i]))),
        (Value::Vec3(x), Value::Vec3(y)) => Value::Vec3(from_fn(|i| f(x[i], y[i]))),
        (Value::Color(x), Value::Color(y)) => Value::Color(from_fn(|i| f(x[i], y[i]))),
        (Value::Vec2(x), y) => number(y).map(|y| Value::Vec2(x.map(|x| f(x, y))))?,
        (Value::Vec3(x), y) => number(y).map(|y| Value::Vec3(x.map(|x| f(x, y))))?,
        (Value::Color(x), y) => number(y).map(|y| Value::Color(x.map(|x| f(x, y))))?,
        (x, Value::Vec2(y)) => number(x).map(|x| Value::Vec2(y.map(|y| f(x, y))))?,
        (x, Value::Vec3(y)) => number(x).map(|x| Value::Vec3(y.map(|y| f(x, y))))?,
        (x, Value::Color(y)) => number(x).map(|x| Value::Color(y.map(|y| f(x, y))))?,
        _ => return None,
    })
}

/// `lerp(a, b, t)`: between numbers, vectors, colours, durations and angles.
pub fn mix_values(args: &[Value]) -> Value {
    let part = |index: usize| args.get(index).cloned().unwrap_or(Value::Float(0.0));
    let (a, b, t) = (part(0), part(1), part(2).as_f32());
    let blend = |x: f32, y: f32| x + (y - x) * t;
    match (&a, &b) {
        (Value::Duration(x), Value::Duration(y)) => Value::Duration(blend(*x, *y)),
        (Value::Angle(x), Value::Angle(y)) => Value::Angle(blend(*x, *y)),
        _ => by_part(&a, &b, blend).unwrap_or_else(|| Value::Float(blend(a.as_f32(), b.as_f32()))),
    }
}

/// `a == b`: `2` and `2.0` are the same number.
fn same_value(a: &Value, b: &Value) -> bool {
    let number = |value: &Value| matches!(value, Value::Int(_) | Value::Float(_) | Value::Duration(_) | Value::Angle(_));
    match (a, b) {
        (Value::Int(x), Value::Int(y)) => x == y,
        _ if number(a) && number(b) => a.as_f32() == b.as_f32(),
        _ => a == b,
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
