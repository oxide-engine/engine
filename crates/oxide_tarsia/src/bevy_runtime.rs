//! Integrazione Bevy 0.20.1 per Tarsia:
//! - `TarsiaPlugin`, `TarsiaScript`, `TarsiaRegistry`
//! - caricamento multi-file da `Content/` + hot-reload con migrazione campi
//! - isolamento di fase su `FixedUpdate`: lettura su snapshot, consegna deterministica `send`/`ask`/`spawn`/`despawn`
//! - ring-buffer di 600 tick per Time-Travel (`rewind`)

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;

use bevy::prelude::*;
use serde::{Deserialize, Serialize};

use crate::bytecode::{BytecodeModule, CompiledUnit};
use crate::diagnostic::Severity;
use crate::project::TarsiaProject;
use crate::types::{ComponentSchema, FieldSchema, WorldSchema};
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

/// Registro parallelo al `TypeRegistry` di Bevy con gli schemi di tutti i componenti `.ox`.
#[derive(Resource, Default, Clone, Debug, Serialize, Deserialize)]
pub struct TarsiaRegistry {
    pub components: HashMap<String, ComponentSchema>,
    pub systems: HashMap<String, ComponentSchema>,
}

impl TarsiaRegistry {
    pub fn update_from_project(&mut self, project: &TarsiaProject, world_schema: &WorldSchema) {
        self.components.clear();
        self.systems.clear();
        for f in project.files() {
            let lx = crate::lexer::lex(f.id, &f.source);
            let pr = crate::parser::parse(f.id, &lx);
            let chk = crate::checker::check_module(&pr.module, world_schema);
            for (name, ci) in chk.components {
                let fields = ci
                    .fields
                    .into_iter()
                    .map(|(fname, (ty, _, doc, _))| FieldSchema {
                        name: fname,
                        ty,
                        doc,
                        unit: None,
                        range: None,
                    })
                    .collect();
                self.components.insert(
                    name.clone(),
                    ComponentSchema {
                        name,
                        doc: ci.doc,
                        fields,
                        methods: ci.methods.into_values().collect(),
                        rust_source: None,
                    },
                );
            }
            for (name, si) in chk.systems {
                let fields = si
                    .fields
                    .into_iter()
                    .map(|(fname, (ty, _, doc, _))| FieldSchema {
                        name: fname,
                        ty,
                        doc,
                        unit: None,
                        range: None,
                    })
                    .collect();
                self.systems.insert(
                    name.clone(),
                    ComponentSchema {
                        name,
                        doc: si.doc,
                        fields,
                        methods: si.methods.into_values().collect(),
                        rust_source: None,
                    },
                );
            }
        }
    }
}

#[derive(Resource)]
pub struct TarsiaRuntime {
    pub project: TarsiaProject,
    pub units: HashMap<String, CompiledUnit>,
    pub registry: TarsiaRegistry,
    pub instances: HashMap<Entity, TaskInstance>,
    pub history: VecDeque<HashMap<Entity, TaskInstance>>,
    pub vm: Vm,
    pub last_errors: Vec<(Entity, String)>,
    pub next_ask_id: u64,
}

impl Default for TarsiaRuntime {
    fn default() -> Self {
        Self {
            project: TarsiaProject::new(),
            units: HashMap::new(),
            registry: TarsiaRegistry::default(),
            instances: HashMap::new(),
            history: VecDeque::with_capacity(MAX_HISTORY_TICKS),
            vm: Vm::default(),
            last_errors: Vec::new(),
            next_ask_id: 1,
        }
    }
}

impl TarsiaRuntime {
    /// Scansiona una cartella `Content/` e compila tutti gli script `.ox`.
    pub fn load_content_dir(&mut self, content_dir: &Path) -> Result<usize, Vec<String>> {
        if let Err(e) = self.project.load_dir(content_dir) {
            return Err(vec![e.to_string()]);
        }
        self.rebuild_project()
    }

    /// Compila e ricarica a caldo uno script `.ox`, preservando i campi esistenti delle entità attive.
    pub fn reload_source(&mut self, script_path: &str, source: &str) -> Result<usize, Vec<String>> {
        self.project.add_or_update(script_path, source);
        self.rebuild_project()
    }

    fn rebuild_project(&mut self) -> Result<usize, Vec<String>> {
        let schema = WorldSchema::with_oxide_builtins();
        let build = self.project.check_and_compile(&schema);
        let errors: Vec<String> = build
            .diagnostics
            .iter()
            .filter(|d| d.severity == Severity::Error)
            .map(|d| format!("[{}] {}", d.code, d.message))
            .collect();
        if !errors.is_empty() {
            return Err(errors);
        }

        let BytecodeModule { units, .. } = build.bytecode;
        let count = units.len();
        self.units.clear();
        for unit in units {
            self.units.insert(unit.name.clone(), unit);
        }
        self.registry.update_from_project(&self.project, &schema);

        // Migrazione a caldo dei campi sulle istanze già attive
        let units_ref = &self.units;
        for inst in self.instances.values_mut() {
            inst.wait_remaining = 0.0;
            // Se esiste una sola unità o corrisponde per stato, aggiorna i default mancanti
            for unit in units_ref.values() {
                for f in &unit.fields {
                    inst.fields
                        .entry(f.name.clone())
                        .or_insert_with(|| f.default.clone());
                }
            }
        }
        Ok(count)
    }

    pub fn resolve_unit(&self, script: &str, component: &str) -> Option<&CompiledUnit> {
        if !component.is_empty() {
            self.units.get(component)
        } else {
            let stem = Path::new(script)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or(script);
            self.units
                .get(stem)
                .or_else(|| self.units.values().next())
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
            .init_resource::<TarsiaRegistry>()
            .add_systems(FixedUpdate, step_tarsia_scripts);
    }
}

#[derive(Clone)]
struct EntitySnapshot {
    entity: Entity,
    pos: [f32; 3],
    rot: [f32; 4],
    scale: [f32; 3],
    name: Option<String>,
    script_component: Option<String>,
}

struct PendingSend {
    sender: u64,
    seq: u32,
    event: String,
    args: Vec<Value>,
    target: Option<u64>,
}

struct PendingAsk {
    sender: u64,
    seq: u32,
    ask_id: u64,
    request: String,
    args: Vec<Value>,
    target: u64,
}

struct PendingSpawn {
    prefab: Option<String>,
    fields: Vec<(String, Value)>,
}

struct BevyHostBridge<'a> {
    entity: Entity,
    dt: f32,
    snapshot: &'a HashMap<u64, EntitySnapshot>,
    self_pos: [f32; 3],
    self_rot: [f32; 4],
    self_scale: [f32; 3],
    self_dirty_transform: bool,
    seq: u32,
    next_ask_id: &'a mut u64,
    sends: Vec<PendingSend>,
    asks: Vec<PendingAsk>,
    spawns: Vec<PendingSpawn>,
    despawns: Vec<u64>,
}

impl<'a> BevyHostBridge<'a> {
    fn next_seq(&mut self) -> u32 {
        let s = self.seq;
        self.seq += 1;
        s
    }
}

impl<'a> HostBridge for BevyHostBridge<'a> {
    fn self_entity(&self) -> u64 {
        self.entity.to_bits()
    }

    fn call_native(&mut self, name: &str, args: &[Value]) -> Value {
        match name {
            "fixed_dt" => Value::Float(self.dt),
            "log" => {
                if let Some(first) = args.first() {
                    info!(entity = ?self.entity, "[Tarsia] {:?}", first);
                }
                Value::Void
            }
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
            "lerp" => {
                let a = args.first().map(|v| v.as_f32()).unwrap_or(0.0);
                let b = args.get(1).map(|v| v.as_f32()).unwrap_or(0.0);
                let t = args.get(2).map(|v| v.as_f32()).unwrap_or(0.0);
                Value::Float(a + (b - a) * t)
            }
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
            "sin" => Value::Float(args.first().map(|v| v.as_f32().sin()).unwrap_or(0.0)),
            "cos" => Value::Float(args.first().map(|v| v.as_f32().cos()).unwrap_or(0.0)),
            "sqrt" => Value::Float(args.first().map(|v| v.as_f32().sqrt()).unwrap_or(0.0)),
            "abs" => Value::Float(args.first().map(|v| v.as_f32().abs()).unwrap_or(0.0)),
            "Transform.rotate_y" => {
                let ang = args.first().map(|v| v.as_f32()).unwrap_or(0.0);
                let q = Quat::from_xyzw(
                    self.self_rot[0],
                    self.self_rot[1],
                    self.self_rot[2],
                    self.self_rot[3],
                ) * Quat::from_rotation_y(ang);
                self.self_rot = q.to_array();
                self.self_dirty_transform = true;
                Value::Void
            }
            "find_single" => {
                let target = match args.first() {
                    Some(Value::String(s)) => s.as_str(),
                    _ => return Value::None,
                };
                for snap in self.snapshot.values() {
                    if snap.script_component.as_deref() == Some(target)
                        || snap.name.as_deref() == Some(target)
                    {
                        return Value::Entity(snap.entity.to_bits());
                    }
                }
                Value::None
            }
            "count" => {
                let target = match args.first() {
                    Some(Value::String(s)) => s.as_str(),
                    _ => return Value::Int(0),
                };
                let c = self
                    .snapshot
                    .values()
                    .filter(|s| {
                        s.script_component.as_deref() == Some(target)
                            || s.name.as_deref() == Some(target)
                    })
                    .count() as i64;
                Value::Int(c)
            }
            _ => Value::None,
        }
    }

    fn get_component_field(&mut self, entity: u64, component: &str, field: &str) -> Value {
        if entity == self.entity.to_bits() && component == "Transform" {
            return match field {
                "position" => Value::Vec3(self.self_pos),
                "rotation" => Value::Quat(self.self_rot),
                "scale" => Value::Vec3(self.self_scale),
                _ => Value::None,
            };
        }
        let Some(snap) = self.snapshot.get(&entity) else {
            return Value::None;
        };
        if component == "Transform" {
            return match field {
                "position" => Value::Vec3(snap.pos),
                "rotation" => Value::Quat(snap.rot),
                "scale" => Value::Vec3(snap.scale),
                _ => Value::None,
            };
        }
        Value::None
    }

    fn set_component_field(&mut self, entity: u64, component: &str, field: &str, value: Value) {
        if entity == self.entity.to_bits() && component == "Transform" {
            match (field, value) {
                ("position", Value::Vec3(p)) => {
                    self.self_pos = p;
                    self.self_dirty_transform = true;
                }
                ("rotation", Value::Quat(q)) => {
                    self.self_rot = q;
                    self.self_dirty_transform = true;
                }
                ("scale", Value::Vec3(s)) => {
                    self.self_scale = s;
                    self.self_dirty_transform = true;
                }
                _ => {}
            }
        }
    }

    fn query_entities(
        &mut self,
        with: &[String],
        without: &[String],
        within: Option<(f32, [f32; 3])>,
    ) -> Vec<u64> {
        let mut out = Vec::new();
        for snap in self.snapshot.values() {
            let matches_term = |term: &str| {
                term == "Transform"
                    || snap.script_component.as_deref() == Some(term)
                    || snap.name.as_deref() == Some(term)
            };
            if !with.iter().all(|t| matches_term(t)) {
                continue;
            }
            if without.iter().any(|t| matches_term(t)) {
                continue;
            }
            if let Some((rad, orig)) = within {
                let dx = snap.pos[0] - orig[0];
                let dy = snap.pos[1] - orig[1];
                let dz = snap.pos[2] - orig[2];
                if dx * dx + dy * dy + dz * dz > rad * rad {
                    continue;
                }
            }
            out.push(snap.entity.to_bits());
        }
        out.sort_unstable();
        out
    }

    fn emit_send(&mut self, event_name: &str, args: Vec<Value>, target: Option<u64>) {
        let seq = self.next_seq();
        self.sends.push(PendingSend {
            sender: self.entity.to_bits(),
            seq,
            event: event_name.to_string(),
            args,
            target,
        });
    }

    fn emit_ask(&mut self, request_name: &str, args: Vec<Value>, target: u64) -> u64 {
        let ask_id = *self.next_ask_id;
        *self.next_ask_id += 1;
        let seq = self.next_seq();
        self.asks.push(PendingAsk {
            sender: self.entity.to_bits(),
            seq,
            ask_id,
            request: request_name.to_string(),
            args,
            target,
        });
        ask_id
    }

    fn emit_spawn(&mut self, prefab: Option<&str>, fields: Vec<(String, Value)>) -> u64 {
        self.spawns.push(PendingSpawn {
            prefab: prefab.map(str::to_string),
            fields,
        });
        0
    }

    fn emit_despawn(&mut self, entity: u64) {
        self.despawns.push(entity);
    }
}

fn step_tarsia_scripts(
    mut commands: Commands,
    time: Res<Time<Fixed>>,
    mut runtime: ResMut<TarsiaRuntime>,
    mut registry: ResMut<TarsiaRegistry>,
    mut all_entities: Query<(Entity, Option<&mut Transform>, Option<&Name>, Option<&TarsiaScript>)>,
) {
    let dt = time.delta_secs();
    runtime.last_errors.clear();
    *registry = runtime.registry.clone();

    // Fase 0: costruisce lo snapshot coerente di inizio tick
    let mut snapshot: HashMap<u64, EntitySnapshot> = HashMap::new();
    let mut script_entities: Vec<(Entity, String, String)> = Vec::new();
    let mut alive_set = HashSet::new();

    for (entity, tf, name, script) in &all_entities {
        alive_set.insert(entity);
        let (pos, rot, scale) = tf
            .as_ref()
            .map(|t| (t.translation.to_array(), t.rotation.to_array(), t.scale.to_array()))
            .unwrap_or(([0.0; 3], [0.0, 0.0, 0.0, 1.0], [1.0; 3]));
        let comp_name = script
            .filter(|s| s.enabled)
            .map(|s| s.component.clone());
        snapshot.insert(
            entity.to_bits(),
            EntitySnapshot {
                entity,
                pos,
                rot,
                scale,
                name: name.map(|n| n.as_str().to_string()),
                script_component: comp_name,
            },
        );
        if let Some(sc) = script.filter(|s| s.enabled) {
            script_entities.push((entity, sc.script.clone(), sc.component.clone()));
        }
    }

    // Ordine deterministico per ID entità
    script_entities.sort_by_key(|(e, _, _)| e.to_bits());

    runtime.instances.retain(|e, _| alive_set.contains(e));

    // Fase 1: esecuzione dei task/stati con isolamento (scritture solo su self, letture su snapshot)
    let mut all_sends: Vec<PendingSend> = Vec::new();
    let mut all_asks: Vec<PendingAsk> = Vec::new();
    let mut all_spawns: Vec<PendingSpawn> = Vec::new();
    let mut all_despawns: Vec<u64> = Vec::new();
    let mut tf_patches: HashMap<Entity, ([f32; 3], [f32; 4], [f32; 3])> = HashMap::new();

    for (entity, script_path, comp_name) in &script_entities {
        let Some(unit) = runtime.resolve_unit(script_path, comp_name).cloned() else {
            continue;
        };
        if !runtime.instances.contains_key(entity) {
            runtime.instances.insert(*entity, TaskInstance::from_unit(&unit));
        }

        let snap = snapshot.get(&entity.to_bits()).cloned().unwrap_or(EntitySnapshot {
            entity: *entity,
            pos: [0.0; 3],
            rot: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0; 3],
            name: None,
            script_component: None,
        });

        let mut next_ask = runtime.next_ask_id;
        let (step_res, dirty_tf, new_tf, sends, asks, spawns, despawns) = {
            let mut host = BevyHostBridge {
                entity: *entity,
                dt,
                snapshot: &snapshot,
                self_pos: snap.pos,
                self_rot: snap.rot,
                self_scale: snap.scale,
                self_dirty_transform: false,
                seq: 0,
                next_ask_id: &mut next_ask,
                sends: Vec::new(),
                asks: Vec::new(),
                spawns: Vec::new(),
                despawns: Vec::new(),
            };

            let rt = &mut *runtime;
            let inst = rt.instances.get_mut(entity).expect("inserted above");
            let res = rt.vm.step_tick(&unit, inst, dt, &mut host);
            (
                res,
                host.self_dirty_transform,
                (host.self_pos, host.self_rot, host.self_scale),
                host.sends,
                host.asks,
                host.spawns,
                host.despawns,
            )
        };
        runtime.next_ask_id = next_ask;

        if let Err(err) = step_res {
            warn!(entity = ?entity, script = %script_path, "Errore VM Tarsia: {err}");
            runtime.last_errors.push((*entity, err.to_string()));
            if let Some(inst) = runtime.instances.get_mut(entity) {
                inst.waiting_forever = true;
            }
        }
        if dirty_tf {
            tf_patches.insert(*entity, new_tf);
        }
        all_sends.extend(sends);
        all_asks.extend(asks);
        all_spawns.extend(spawns);
        all_despawns.extend(despawns);
    }

    for (entity, (pos, rot, scale)) in tf_patches {
        if let Ok((_, Some(mut tf), _, _)) = all_entities.get_mut(entity) {
            tf.translation = Vec3::from_array(pos);
            tf.rotation = Quat::from_xyzw(rot[0], rot[1], rot[2], rot[3]);
            tf.scale = Vec3::from_array(scale);
        }
    }

    // Fase 2: consegna deterministica ordinata per (mittente, progressivo)
    all_sends.sort_by_key(|s| (s.sender, s.seq));
    all_asks.sort_by_key(|a| (a.sender, a.seq));

    for send in all_sends {
        if let Some(target_bits) = send.target {
            let target_e = Entity::from_bits(target_bits);
            deliver_event_to(
                target_e,
                &send.event,
                &send.args,
                &script_entities,
                &mut runtime,
                &snapshot,
                &mut all_spawns,
                &mut all_despawns,
            );
        } else {
            for (e, _, _) in &script_entities {
                deliver_event_to(
                    *e,
                    &send.event,
                    &send.args,
                    &script_entities,
                    &mut runtime,
                    &snapshot,
                    &mut all_spawns,
                    &mut all_despawns,
                );
            }
        }
    }

    for ask in all_asks {
        let target_e = Entity::from_bits(ask.target);
        let ans = deliver_event_to(
            target_e,
            &ask.request,
            &ask.args,
            &script_entities,
            &mut runtime,
            &snapshot,
            &mut all_spawns,
            &mut all_despawns,
        )
        .unwrap_or(Value::None);
        let sender_e = Entity::from_bits(ask.sender);
        if let Some(sender_inst) = runtime.instances.get_mut(&sender_e) {
            sender_inst.ask_responses.insert(ask.ask_id, ans);
        }
    }

    for sp in all_spawns {
        let mut pos = Vec3::ZERO;
        for (k, v) in &sp.fields {
            if k == "Transform.position" {
                if let Value::Vec3(p) = v {
                    pos = Vec3::from_array(*p);
                }
            }
        }
        let mut ec = commands.spawn(Transform::from_translation(pos));
        if let Some(prefab) = sp.prefab {
            ec.insert(Name::new(prefab));
        }
    }

    for eid in all_despawns {
        let e = Entity::from_bits(eid);
        commands.entity(e).despawn();
    }

    // Snapshot per Time-Travel
    if runtime.history.len() >= MAX_HISTORY_TICKS {
        runtime.history.pop_front();
    }
    let snap = runtime.instances.clone();
    runtime.history.push_back(snap);
}

#[allow(clippy::too_many_arguments)]
fn deliver_event_to(
    target: Entity,
    event_name: &str,
    args: &[Value],
    script_entities: &[(Entity, String, String)],
    runtime: &mut TarsiaRuntime,
    snapshot: &HashMap<u64, EntitySnapshot>,
    all_spawns: &mut Vec<PendingSpawn>,
    all_despawns: &mut Vec<u64>,
) -> Option<Value> {
    let (_, script_path, comp_name) = script_entities.iter().find(|(e, _, _)| *e == target)?;
    let unit = runtime.resolve_unit(script_path, comp_name)?.clone();
    let &entry_pc = unit.handlers.get(event_name)?;
    let inst = runtime.instances.get_mut(&target)?;
    let mut next_ask = runtime.next_ask_id;
    let mut host = BevyHostBridge {
        entity: target,
        dt: 0.0,
        snapshot,
        self_pos: [0.0; 3],
        self_rot: [0.0, 0.0, 0.0, 1.0],
        self_scale: [1.0; 3],
        self_dirty_transform: false,
        seq: 0,
        next_ask_id: &mut next_ask,
        sends: Vec::new(),
        asks: Vec::new(),
        spawns: Vec::new(),
        despawns: Vec::new(),
    };
    let res = runtime
        .vm
        .invoke_handler(&unit, inst, entry_pc, args, &mut host)
        .ok();
    all_spawns.extend(host.spawns);
    all_despawns.extend(host.despawns);
    runtime.next_ask_id = next_ask;
    res
}
