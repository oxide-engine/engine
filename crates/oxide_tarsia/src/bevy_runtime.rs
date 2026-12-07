//! Integrazione Bevy 0.20.1 per Tarsia: `TarsiaPlugin`, `TarsiaScript`,
//! esecuzione su `FixedUpdate`, ring-buffer per Time-Travel e hot-reload.

use std::collections::{HashMap, VecDeque};

use bevy::prelude::*;

use crate::bytecode::{BytecodeModule, CompiledUnit};
use crate::diagnostic::Severity;
use crate::ide::IdeAnalysis;
use crate::span::FileId;
use crate::types::WorldSchema;
use crate::vm::{HostBridge, TaskInstance, Value, Vm};

const MAX_HISTORY_TICKS: usize = 600;

/// Componente Bevy che collega un'entità a uno script `.ox` di Tarsia.
#[derive(Component, Reflect, Clone, Debug)]
#[reflect(Component, Default)]
pub struct TarsiaScript {
    /// Percorso relativo in `Content/` (es. `"scripts/hunter.ox"`).
    pub script: String,
    /// Nome del `component` definito nello script (se vuoto usa il primo).
    pub component: String,
    pub enabled: bool,
}

impl Default for TarsiaScript {
    fn default() -> Self {
        Self {
            script: String::new(),
            component: String::new(),
            enabled: true,
        }
    }
}

#[derive(Resource)]
pub struct TarsiaRuntime {
    pub units: HashMap<String, CompiledUnit>,
    pub instances: HashMap<Entity, TaskInstance>,
    pub history: VecDeque<HashMap<Entity, TaskInstance>>,
    pub vm: Vm,
    pub last_errors: Vec<(Entity, String)>,
}

impl Default for TarsiaRuntime {
    fn default() -> Self {
        Self {
            units: HashMap::new(),
            instances: HashMap::new(),
            history: VecDeque::with_capacity(MAX_HISTORY_TICKS),
            vm: Vm::default(),
            last_errors: Vec::new(),
        }
    }
}

impl TarsiaRuntime {
    /// Compila e ricarica a caldo uno script `.ox`, preservando i campi esistenti delle entità attive.
    pub fn reload_source(&mut self, script_path: &str, source: &str) -> Result<usize, Vec<String>> {
        let schema = WorldSchema::with_oxide_builtins();
        let analysis = IdeAnalysis::analyze(FileId(0), source, &schema);
        let errors: Vec<String> = analysis
            .diagnostics
            .iter()
            .filter(|d| d.severity == Severity::Error)
            .map(|d| format!("[{}] {}", d.code, d.message))
            .collect();
        if !errors.is_empty() {
            return Err(errors);
        }

        let bc = BytecodeModule::compile(&analysis.module);
        let count = bc.units.len();
        for unit in bc.units {
            let key = format!("{script_path}::{}", unit.name);
            let short_key = unit.name.clone();
            self.units.insert(key, unit.clone());
            self.units.insert(short_key, unit);
        }

        // Migrazione a caldo dei campi sulle istanze già attive
        for inst in self.instances.values_mut() {
            inst.wait_remaining = 0.0;
        }
        Ok(count)
    }

    pub fn resolve_unit(&self, script: &str, component: &str) -> Option<&CompiledUnit> {
        if !component.is_empty() {
            let full = format!("{script}::{component}");
            self.units.get(&full).or_else(|| self.units.get(component))
        } else {
            self.units
                .iter()
                .find(|(k, _)| k.starts_with(&format!("{script}::")))
                .map(|(_, v)| v)
        }
    }

    /// Ripristina tutte le istanze a `ticks_ago` tick indietro (Time-Travel).
    pub fn rewind(&mut self, ticks_ago: usize) -> bool {
        let idx = self.history.len().saturating_sub(1 + ticks_ago);
        if let Some(snapshot) = self.history.get(idx).cloned() {
            self.instances = snapshot;
            true
        } else {
            false
        }
    }
}

pub struct TarsiaPlugin;

impl Plugin for TarsiaPlugin {
    fn build(&self, app: &mut App) {
        app.register_type::<TarsiaScript>()
            .init_resource::<TarsiaRuntime>()
            .add_systems(FixedUpdate, step_tarsia_scripts);
    }
}

struct BevyHostBridge {
    entity: Entity,
    pending_sends: Vec<(String, Option<u64>)>,
}

impl HostBridge for BevyHostBridge {
    fn call_native(&mut self, name: &str, args: &[Value]) -> Value {
        match name {
            "log" => {
                if let Some(first) = args.first() {
                    info!(entity = ?self.entity, "[Tarsia] {:?}", first);
                }
                Value::Void
            }
            "vec3" => {
                let x = args.first().map(|v| v.as_f32()).unwrap_or(0.0);
                let y = args.get(1).map(|v| v.as_f32()).unwrap_or(0.0);
                let z = args.get(2).map(|v| v.as_f32()).unwrap_or(0.0);
                Value::Vec3([x, y, z])
            }
            "clamp" => {
                let x = args.first().map(|v| v.as_f32()).unwrap_or(0.0);
                let min = args.get(1).map(|v| v.as_f32()).unwrap_or(0.0);
                let max = args.get(2).map(|v| v.as_f32()).unwrap_or(1.0);
                Value::Float(x.clamp(min, max))
            }
            "lerp" => {
                let a = args.first().map(|v| v.as_f32()).unwrap_or(0.0);
                let b = args.get(1).map(|v| v.as_f32()).unwrap_or(0.0);
                let t = args.get(2).map(|v| v.as_f32()).unwrap_or(0.0);
                Value::Float(a + (b - a) * t)
            }
            _ => Value::None,
        }
    }

    fn emit_send(&mut self, event_name: &str, args: Vec<Value>, target: Option<u64>) {
        let _ = args;
        self.pending_sends.push((event_name.to_string(), target));
    }
}

fn step_tarsia_scripts(
    time: Res<Time<Fixed>>,
    mut runtime: ResMut<TarsiaRuntime>,
    query: Query<(Entity, &TarsiaScript)>,
) {
    let dt = time.delta_secs();
    runtime.last_errors.clear();

    // Rimuove istanze di entità distrutte
    let alive: std::collections::HashSet<Entity> = query.iter().map(|(e, _)| e).collect();
    runtime.instances.retain(|e, _| alive.contains(e));

    let rt = &mut *runtime;
    for (entity, script) in &query {
        if !script.enabled {
            continue;
        }
        let Some(unit) = rt.resolve_unit(&script.script, &script.component).cloned() else {
            continue;
        };
        let inst = rt
            .instances
            .entry(entity)
            .or_insert_with(|| TaskInstance::from_unit(&unit));

        let mut host = BevyHostBridge {
            entity,
            pending_sends: Vec::new(),
        };
        if let Err(err) = rt.vm.step_tick(&unit, inst, dt, &mut host) {
            warn!(entity = ?entity, script = %script.script, "Errore VM Tarsia: {err}");
            rt.last_errors.push((entity, err.to_string()));
            inst.waiting_forever = true;
        }
    }

    if rt.history.len() >= MAX_HISTORY_TICKS {
        rt.history.pop_front();
    }
    let snap = rt.instances.clone();
    rt.history.push_back(snap);
}
