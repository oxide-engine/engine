//! Bevy 0.20.1 integration for Tarsia:
//! - `TarsiaPlugin`, `TarsiaScript`, `TarsiaRegistry`
//! - multi-file loading from `Content/` + hot-reload with field migration
//! - phase isolation on `FixedUpdate`: reads on a snapshot, deterministic delivery of `send`/`ask`/`spawn`/`despawn`
//! - ring buffer of 600 ticks for Time-Travel (`rewind`)

use std::alloc::Layout;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::Arc;

use bevy::ecs::component::{ComponentCloneBehavior, ComponentDescriptor, ComponentId, StorageType};
use bevy::prelude::*;
use bevy::ptr::OwningPtr;
use oxide_cvar::{
    CvarAccess, CvarAppExt, CvarDesc, CvarFlags, CvarHelp, CvarKind, CvarRange, CvarRegistry,
    CvarValue, IntType, list_cvars, register_cvar,
};
use serde::{Deserialize, Serialize};

use crate::bytecode::{BytecodeModule, CompiledUnit};
use crate::diagnostic::Severity;
use crate::project::TarsiaProject;
use crate::types::{ComponentSchema, FieldSchema, Type, WorldSchema};
use crate::vm::{HostBridge, TarsiaFnBinding, TaskInstance, Value, Vm};

const MAX_HISTORY_TICKS: usize = 600;

/// Serializable override value (RON/JSON/Details) for a field of an `.ox` script.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Reflect)]
pub struct TarsiaFieldOverride {
    pub name: String,
    pub value: String,
}

/// Bevy component that links an entity to a Tarsia `.ox` script.
#[derive(Component, Reflect, Clone, Debug)]
#[reflect(Component, Default)]
pub struct TarsiaScript {
    /// Path relative to `Content/` (e.g. `"scripts/hunter.ox"`).
    pub script: String,
    /// Name of the `component` defined in the script (if empty it uses the first).
    pub component: String,
    pub enabled: bool,
    /// Per-instance overrides editable from Details and saved in `.scn.ron` scenes.
    pub overrides: Vec<TarsiaFieldOverride>,
}

impl Default for TarsiaScript {
    fn default() -> Self {
        Self {
            script: String::new(),
            component: String::new(),
            enabled: true,
            overrides: Vec::new(),
        }
    }
}

/// Tarsia runtime parameters exposed through `oxide_cvar` (`tarsia.*`).
#[derive(Resource, Reflect, Clone, Debug)]
#[reflect(Resource)]
pub struct TarsiaCvarSettings {
    #[reflect(@CvarRange::new(100.0, 1_000_000.0), @CvarHelp("Maximum Tarsia VM instructions per entity per fixed tick."))]
    pub instruction_budget: u32,
    #[reflect(@CvarHelp("Record Tarsia VM snapshots for Time-Travel rewind."))]
    pub time_travel: bool,
    #[reflect(@CvarRange::new(0.0, 3600.0), @CvarHelp("Number of fixed ticks kept in the Tarsia Time-Travel ring buffer."))]
    pub time_travel_ticks: u32,
}

impl Default for TarsiaCvarSettings {
    fn default() -> Self {
        Self {
            instruction_budget: 10_000,
            time_travel: true,
            time_travel_ticks: MAX_HISTORY_TICKS as u32,
        }
    }
}

/// Tick-start snapshot of the non-`DEV` console variables accessible from `.ox` scripts.
#[derive(Resource, Default, Clone)]
pub struct TarsiaCvarSnapshot {
    pub values: HashMap<String, Value>,
}

/// Lightweight AABB collider used by the fallback of `Physics.raycast_any` when no external physics hook is active.
#[derive(Component, Reflect, Clone, Copy, Debug)]
#[reflect(Component, Default)]
pub struct TarsiaCollider {
    pub half_extents: Vec3,
}

impl Default for TarsiaCollider {
    fn default() -> Self {
        Self {
            half_extents: Vec3::splat(0.5),
        }
    }
}

/// Navigation command emitted by `NavAgent.move_to` / `NavAgent.follow`.
#[derive(Clone, Copy, Debug)]
pub struct TarsiaNavIntent {
    pub entity: Entity,
    pub destination: Vec3,
    pub speed: f32,
    pub arrived: bool,
}

/// A native namespace served by the host: `(full name, args) -> value`
/// (`None` if the function does not exist).
pub type NativeHook = Arc<dyn Fn(&str, &[Value]) -> Option<Value> + Send + Sync>;

/// Hooks the host can extend (e.g. `oxide_runtime` with `PhysicsQuery`/colliders and `NavAgent`).
#[derive(Resource, Default, Clone)]
pub struct TarsiaNativeHooks {
    /// Native namespaces served by other crates (`audio`, `clock`, `music`,
    /// `level`, `midi`, `osc`), by namespace name. Read at the fixed tick.
    pub natives: HashMap<String, NativeHook>,
    pub raycast_any: Option<Arc<dyn Fn([f32; 3], [f32; 3], &[u64]) -> bool + Send + Sync>>,
    /// Entities with an external `NavAgent` (`oxide_gameplay`): navigation commands
    /// emit `pending_nav` without directly moving `Transform` in the kinematic fallback.
    pub external_nav_entities: HashSet<Entity>,
    /// Arrival state `(arrived, goal)` read from an external `NavPath` for each entity.
    pub external_nav_status: HashMap<Entity, (bool, [f32; 3])>,
    pub pending_nav: Vec<TarsiaNavIntent>,
}

/// Data stored in the dynamic ECS columns (`ComponentDescriptor::new_with_layout`).
#[derive(Clone, Debug)]
pub struct DynamicTarsiaData {
    pub component: String,
    pub fields: Vec<(String, Value)>,
}

unsafe fn drop_dynamic_tarsia_data(ptr: OwningPtr<'_>) {
    // Safety: registered with `Layout::new::<DynamicTarsiaData>()` and allocated through `OwningPtr::make`.
    unsafe {
        ptr.drop_as::<DynamicTarsiaData>();
    }
}

/// Registry parallel to Bevy's `TypeRegistry` with the schemas of all `.ox` components.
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
            let (imports, _) = project.resolve_imports_for(f.id, &pr.module.uses, world_schema);
            let chk = crate::checker::check_module_with_imports(&pr.module, world_schema, &imports);
            for (name, ci) in chk.components {
                let fields = ci
                    .fields
                    .into_iter()
                    .map(|(fname, (ty, _, doc, _))| {
                        let meta = ci.field_meta.get(&fname);
                        FieldSchema {
                            name: fname,
                            ty,
                            doc,
                            unit: meta.and_then(|m| m.unit.clone()),
                            range: meta.and_then(|m| m.range),
                            cvar: meta.and_then(|m| m.cvar.clone()),
                        }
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
                    .map(|(fname, (ty, _, doc, _))| {
                        let meta = si.field_meta.get(&fname);
                        FieldSchema {
                            name: fname,
                            ty,
                            doc,
                            unit: meta.and_then(|m| m.unit.clone()),
                            range: meta.and_then(|m| m.range),
                            cvar: meta.and_then(|m| m.cvar.clone()),
                        }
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

    /// Rebuilds the schemas from the metadata saved in `.oxbc` (for packaged builds without `.ox`).
    pub fn update_from_units(&mut self, units: &HashMap<String, CompiledUnit>) {
        self.components.clear();
        self.systems.clear();
        for (name, unit) in units {
            let fields = unit
                .fields
                .iter()
                .map(|f| FieldSchema {
                    name: f.name.clone(),
                    ty: value_to_type(&f.default),
                    doc: f.doc.clone(),
                    unit: f.unit.clone(),
                    range: f.range,
                    cvar: f.cvar.clone(),
                })
                .collect();
            let schema = ComponentSchema {
                name: name.clone(),
                doc: None,
                fields,
                methods: Vec::new(),
                rust_source: None,
            };
            if unit.is_system {
                self.systems.insert(name.clone(), schema);
            } else {
                self.components.insert(name.clone(), schema);
            }
        }
    }
}

fn value_to_type(v: &Value) -> Type {
    match v {
        Value::Bool(_) => Type::Bool,
        Value::Int(_) => Type::Int,
        Value::Float(_) => Type::Float,
        Value::Duration(_) => Type::Duration,
        Value::Angle(_) => Type::Angle,
        Value::String(_) => Type::String,
        Value::Vec2(_) => Type::Vec2,
        Value::Vec3(_) => Type::Vec3,
        Value::Quat(_) => Type::Quat,
        Value::Color(_) => Type::Color,
        Value::Entity(_) => Type::Entity(vec![]),
        Value::List(_) => Type::List(Box::new(Type::Unknown)),
        _ => Type::Unknown,
    }
}

#[derive(Resource)]
pub struct TarsiaRuntime {
    pub project: TarsiaProject,
    pub schema: WorldSchema,
    pub units: HashMap<String, CompiledUnit>,
    pub unit_scripts: HashMap<String, String>,
    /// The components each script declares, in the order of the file.
    pub script_components: HashMap<String, Vec<String>>,
    /// The unit each running instance was made from.
    pub instance_units: HashMap<Entity, String>,
    pub registry: TarsiaRegistry,
    pub dynamic_components: HashMap<String, ComponentId>,
    pub instances: HashMap<Entity, TaskInstance>,
    pub system_instances: HashMap<String, TaskInstance>,
    pub history: VecDeque<HashMap<Entity, TaskInstance>>,
    pub system_history: VecDeque<HashMap<String, TaskInstance>>,
    pub vm: Vm,
    pub time_travel_enabled: bool,
    pub max_history_ticks: usize,
    pub generation: u64,
    pub cvar_generation: u64,
    pub last_errors: Vec<(Entity, String)>,
    pub next_ask_id: u64,
    /// Compiled Live patches (signals and binds), by name.
    pub patches: HashMap<String, crate::live::PatchProgram>,
    /// Systems and patches that do not run (a disabled patch, a level patch
    /// outside its level).
    pub disabled_systems: HashSet<String>,
}

impl Default for TarsiaRuntime {
    fn default() -> Self {
        Self {
            project: TarsiaProject::new(),
            schema: WorldSchema::with_oxide_builtins(),
            units: HashMap::new(),
            unit_scripts: HashMap::new(),
            script_components: HashMap::new(),
            instance_units: HashMap::new(),
            registry: TarsiaRegistry::default(),
            dynamic_components: HashMap::new(),
            instances: HashMap::new(),
            system_instances: HashMap::new(),
            history: VecDeque::with_capacity(MAX_HISTORY_TICKS),
            system_history: VecDeque::with_capacity(MAX_HISTORY_TICKS),
            vm: Vm::default(),
            time_travel_enabled: true,
            max_history_ticks: MAX_HISTORY_TICKS,
            generation: 0,
            cvar_generation: 0,
            last_errors: Vec::new(),
            next_ask_id: 1,
            patches: HashMap::new(),
            disabled_systems: HashSet::new(),
        }
    }
}

impl TarsiaRuntime {
    /// Registers a Rust function annotated with `#[tarsia_fn]` in the schema and in the VM.
    pub fn register_tarsia_fn(&mut self, binding: TarsiaFnBinding) {
        self.schema.register_tarsia_fn(binding);
        self.vm.custom_fns.register(binding);
    }

    /// Registers or returns the ID of the dynamic ECS column associated with an `.ox` component.
    pub fn ensure_dynamic_component_id(
        &mut self,
        world: &mut World,
        component_name: &str,
    ) -> ComponentId {
        if let Some(&id) = self.dynamic_components.get(component_name) {
            return id;
        }
        let desc = unsafe {
            ComponentDescriptor::new_with_layout(
                format!("tarsia::{component_name}"),
                StorageType::Table,
                Layout::new::<DynamicTarsiaData>(),
                Some(drop_dynamic_tarsia_data),
                true,
                false,
                ComponentCloneBehavior::Ignore,
                None,
            )
        };
        let id = world.register_component_with_descriptor(desc);
        self.dynamic_components.insert(component_name.to_string(), id);
        id
    }

    /// Reads the data of the dynamic ECS column for an `.ox` component on a given entity.
    pub fn read_dynamic_component<'w>(
        &self,
        world: &'w World,
        entity: Entity,
        component_name: &str,
    ) -> Option<&'w DynamicTarsiaData> {
        let &comp_id = self.dynamic_components.get(component_name)?;
        let ptr = world.get_entity(entity).ok()?.get_by_id(comp_id).ok()?;
        // Safety: `comp_id` was registered exactly with `Layout::new::<DynamicTarsiaData>()`.
        Some(unsafe { ptr.deref::<DynamicTarsiaData>() })
    }

    /// Scans a `Content/` folder and compiles all `.ox` scripts.
    pub fn load_content_dir(&mut self, content_dir: &Path) -> Result<usize, Vec<String>> {
        if let Err(e) = self.project.load_dir(content_dir) {
            return Err(vec![e.to_string()]);
        }
        // The game may register its `#[tarsia_fn]` functions after its scripts load.
        if let Some(root) = content_dir.parent() {
            self.schema.add_rust_fns(root);
        }
        self.rebuild_project()
    }

    /// Compiles and hot-reloads an `.ox` script, preserving the existing fields of the active entities.
    pub fn reload_source(&mut self, script_path: &str, source: &str) -> Result<usize, Vec<String>> {
        self.project.add_or_update(script_path, source);
        self.rebuild_project()
    }

    /// Loads precompiled `.oxbc` bytecode (used in packaged builds without `.ox` sources).
    pub fn load_oxbc_bytes(&mut self, bytes: &[u8]) -> Result<usize, String> {
        let module = BytecodeModule::from_oxbc_bytes(bytes)?;
        let count = module.units.len();
        let old_defaults = self.field_defaults();
        self.units.clear();
        self.unit_scripts.clear();
        self.script_components.clear();
        for unit in module.units {
            self.units.insert(unit.name.clone(), unit);
        }
        self.patches = module.patches.into_iter().map(|patch| (patch.name.clone(), patch)).collect();
        self.registry.update_from_units(&self.units);
        self.sync_runtime_instances(&old_defaults);
        self.generation += 1;
        Ok(count)
    }

    fn rebuild_project(&mut self) -> Result<usize, Vec<String>> {
        let build = self.project.check_and_compile(&self.schema);
        let errors: Vec<String> = build
            .diagnostics
            .iter()
            .filter(|d| d.severity == Severity::Error)
            .map(|d| format!("[{}] {}", d.code, d.message))
            .collect();
        if !errors.is_empty() {
            return Err(errors);
        }

        let BytecodeModule { units, patches, .. } = build.bytecode;
        let count = units.len();
        let old_defaults = self.field_defaults();
        self.units.clear();
        for unit in units {
            self.units.insert(unit.name.clone(), unit);
        }
        self.registry.update_from_project(&self.project, &self.schema);
        self.unit_scripts.clear();
        self.script_components.clear();
        for f in self.project.files() {
            let lx = crate::lexer::lex(f.id, &f.source);
            let pr = crate::parser::parse(f.id, &lx);
            for item in &pr.module.items {
                match item {
                    crate::ast::Item::Component(c) => {
                        self.unit_scripts.insert(c.name.name.clone(), f.path.clone());
                        self.script_components.entry(script_key(&f.path)).or_default().push(c.name.name.clone());
                    }
                    crate::ast::Item::System(s) => {
                        self.unit_scripts.insert(s.name.name.clone(), f.path.clone());
                    }
                    crate::ast::Item::Patch(p) => {
                        self.unit_scripts.insert(p.name.name.clone(), f.path.clone());
                    }
                    _ => {}
                }
            }
        }
        self.patches = patches
            .into_iter()
            .map(|mut patch| {
                patch.script = self.unit_scripts.get(&patch.name).cloned().unwrap_or_default();
                (patch.name.clone(), patch)
            })
            .collect();

        self.sync_runtime_instances(&old_defaults);
        self.generation += 1;
        Ok(count)
    }

    /// The default of every field of every unit, by unit name.
    fn field_defaults(&self) -> HashMap<String, HashMap<String, Value>> {
        self.units
            .iter()
            .map(|(name, unit)| (name.clone(), unit.fields.iter().map(|field| (field.name.clone(), field.default.clone())).collect()))
            .collect()
    }

    /// After new code is loaded, running instances keep the values the game
    /// gave their fields. A field still at the old default takes the new
    /// default, a new field starts at its default and a removed one goes.
    fn sync_runtime_instances(&mut self, old_defaults: &HashMap<String, HashMap<String, Value>>) {
        let units = &self.units;
        for (entity, inst) in self.instances.iter_mut() {
            inst.wait_remaining = 0.0;
            let Some(unit) = self.instance_units.get(entity).and_then(|name| units.get(name)) else {
                continue;
            };
            migrate_fields(&mut inst.fields, unit, old_defaults.get(&unit.name));
        }
        // Initialization / migration of the singleton `system`s
        self.system_instances.retain(|name, _| {
            self.units.get(name).is_some_and(|u| u.is_system)
        });
        for (name, unit) in &self.units {
            if !unit.is_system {
                continue;
            }
            if let Some(inst) = self.system_instances.get_mut(name) {
                inst.wait_remaining = 0.0;
                migrate_fields(&mut inst.fields, unit, old_defaults.get(name));
            } else {
                self.system_instances
                    .insert(name.clone(), TaskInstance::from_unit(unit));
            }
        }
    }

    /// The unit an entity runs: the named component, or with no name the
    /// first component of the script (the one named like the file in
    /// packaged games, which keep no sources).
    pub fn resolve_unit(&self, script: &str, component: &str) -> Option<&CompiledUnit> {
        if !component.is_empty() {
            return self.units.get(component);
        }
        if let Some(first) = self.script_components.get(&script_key(script)).and_then(|names| names.first()) {
            return self.units.get(first);
        }
        let stem = Path::new(script).file_stem().and_then(|s| s.to_str()).unwrap_or(script);
        self.units.get(stem)
    }

    /// The components a script declares, in order; empty if it is not loaded.
    pub fn components_of(&self, script: &str) -> &[String] {
        self.script_components.get(&script_key(script)).map(Vec::as_slice).unwrap_or_default()
    }

    /// Restores a scripted instance to its initial state, preserving or re-initializing the fields.
    pub fn reset_entity_instance(&mut self, entity: Entity, script: &str, component: &str) {
        if let Some(unit) = self.resolve_unit(script, component).cloned() {
            self.instances.insert(entity, TaskInstance::from_unit(&unit));
            self.instance_units.insert(entity, unit.name.clone());
        }
    }

    /// Every script starts again from its first state, with the values of its
    /// fields as they are written: a new Play knows nothing of the last one.
    /// (New code loaded while playing keeps the values instead.)
    pub fn restart(&mut self) {
        // The instances of the entities are made again at their next step.
        self.instances.clear();
        self.instance_units.clear();
        self.system_instances =
            self.units.iter().filter(|(_, unit)| unit.is_system).map(|(name, unit)| (name.clone(), TaskInstance::from_unit(unit))).collect();
        self.history.clear();
        self.system_history.clear();
        self.last_errors.clear();
    }

    /// Restores all instances to `ticks_ago` ticks back (Time-Travel).
    pub fn rewind(&mut self, ticks_ago: usize) -> bool {
        let idx = self.history.len().saturating_sub(1 + ticks_ago);
        if let Some(snapshot) = self.history.get(idx).cloned() {
            self.instances = snapshot;
            if let Some(sys_snap) = self.system_history.get(idx).cloned() {
                self.system_instances = sys_snap;
            }
            true
        } else {
            false
        }
    }
}

pub struct TarsiaPlugin;

#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub enum TarsiaSchedule {
    PrepareCvars,
    StepScripts,
    SyncColumns,
}

impl Plugin for TarsiaPlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<oxide_cvar::CvarPlugin>() {
            app.add_plugins(oxide_cvar::CvarPlugin);
        }
        app.register_type::<TarsiaScript>()
            .register_type::<TarsiaFieldOverride>()
            .register_type::<TarsiaCollider>()
            .register_cvars::<TarsiaCvarSettings>("tarsia")
            .init_resource::<TarsiaRuntime>()
            .init_resource::<TarsiaRegistry>()
            .init_resource::<TarsiaCvarSnapshot>()
            .init_resource::<TarsiaNativeHooks>()
            .configure_sets(
                FixedUpdate,
                (
                    TarsiaSchedule::PrepareCvars,
                    TarsiaSchedule::StepScripts,
                    TarsiaSchedule::SyncColumns,
                )
                    .chain(),
            )
            .add_systems(FixedUpdate, sync_tarsia_cvars.in_set(TarsiaSchedule::PrepareCvars))
            .add_systems(FixedUpdate, step_tarsia_scripts.in_set(TarsiaSchedule::StepScripts))
            .add_systems(FixedUpdate, sync_dynamic_ecs_columns.in_set(TarsiaSchedule::SyncColumns));
    }
}

struct TarsiaFieldCvarAccess {
    owner: String,
    field: String,
    is_system: bool,
}

fn value_to_cvar(val: &Value, kind: &CvarKind) -> Option<CvarValue> {
    match kind {
        CvarKind::Bool => Some(CvarValue::Bool(val.as_bool())),
        CvarKind::Int { .. } => Some(CvarValue::Int(val.as_i64() as i128)),
        CvarKind::Float { .. } => Some(CvarValue::Float(val.as_f32() as f64)),
        CvarKind::String | CvarKind::Enum { .. } => Some(CvarValue::String(match val {
            Value::String(s) => s.clone(),
            Value::Bool(b) => b.to_string(),
            Value::Int(i) => i.to_string(),
            Value::Float(f) | Value::Duration(f) | Value::Angle(f) => f.to_string(),
            _ => String::new(),
        })),
    }
}

fn cvar_to_value(cvar: &CvarValue, template: &Value) -> Value {
    match (cvar, template) {
        (CvarValue::Bool(b), _) => Value::Bool(*b),
        (CvarValue::Int(i), _) => Value::Int(*i as i64),
        (CvarValue::Float(f), Value::Duration(_)) => Value::Duration(*f as f32),
        (CvarValue::Float(f), Value::Angle(_)) => Value::Angle(*f as f32),
        (CvarValue::Float(f), _) => Value::Float(*f as f32),
        (CvarValue::String(s), _) => Value::String(s.clone()),
        (CvarValue::Enum(s), _) => Value::String((*s).to_string()),
    }
}

fn type_to_cvar_kind(ty: &Type) -> Option<CvarKind> {
    match ty {
        Type::Bool => Some(CvarKind::Bool),
        Type::Int => Some(CvarKind::Int {
            primitive: IntType::I64,
        }),
        Type::Float | Type::Duration | Type::Angle => Some(CvarKind::Float { double: false }),
        Type::String => Some(CvarKind::String),
        _ => None,
    }
}

impl CvarAccess for TarsiaFieldCvarAccess {
    fn read(&self, world: &World) -> Option<CvarValue> {
        let rt = world.get_resource::<TarsiaRuntime>()?;
        let unit = rt.units.get(&self.owner)?;
        let kind = unit
            .fields
            .iter()
            .find(|f| f.name == self.field)
            .and_then(|f| type_to_cvar_kind(&value_to_type(&f.default)))?;
        let val = if self.is_system {
            rt.system_instances
                .get(&self.owner)
                .and_then(|inst| inst.fields.get(&self.field))
                .or_else(|| {
                    unit.fields
                        .iter()
                        .find(|f| f.name == self.field)
                        .map(|f| &f.default)
                })?
        } else {
            rt.instances
                .values()
                .find_map(|inst| inst.fields.get(&self.field))
                .or_else(|| {
                    unit.fields
                        .iter()
                        .find(|f| f.name == self.field)
                        .map(|f| &f.default)
                })?
        };
        value_to_cvar(val, &kind)
    }

    fn write(&self, world: &mut World, value: &CvarValue) -> Result<(), String> {
        let Some(mut rt) = world.get_resource_mut::<TarsiaRuntime>() else {
            return Err("TarsiaRuntime missing".to_string());
        };
        let Some(unit) = rt.units.get_mut(&self.owner) else {
            return Err(format!("Tarsia unit `{}` not loaded", self.owner));
        };
        let Some(field) = unit.fields.iter_mut().find(|f| f.name == self.field) else {
            return Err(format!("Tarsia field `{}.{}` not found", self.owner, self.field));
        };
        let converted = cvar_to_value(value, &field.default);
        field.default = converted.clone();
        if self.is_system {
            if let Some(inst) = rt.system_instances.get_mut(&self.owner) {
                inst.fields.insert(self.field.clone(), converted);
            }
        } else {
            let matching_entities: Vec<Entity> = world
                .try_query::<(Entity, &TarsiaScript)>()
                .map(|mut q| {
                    q.iter(world)
                        .filter(|(_, sc)| sc.component == self.owner)
                        .map(|(e, _)| e)
                        .collect()
                })
                .unwrap_or_default();
            for e in matching_entities {
                if let Some(inst) = world.resource_mut::<TarsiaRuntime>().instances.get_mut(&e) {
                    inst.fields.insert(self.field.clone(), converted.clone());
                }
            }
        }
        Ok(())
    }
}

/// A script path as the runtime keys it: forward slashes, no leading slash.
fn script_key(path: &str) -> String {
    path.replace('\\', "/").trim_start_matches('/').to_owned()
}

/// The fields of an instance after a reload of its unit (see
/// [`TarsiaRuntime::sync_runtime_instances`]).
fn migrate_fields(fields: &mut HashMap<String, Value>, unit: &CompiledUnit, old_defaults: Option<&HashMap<String, Value>>) {
    fields.retain(|name, _| unit.fields.iter().any(|field| field.name == *name));
    for field in &unit.fields {
        match fields.get_mut(&field.name) {
            Some(value) if old_defaults.and_then(|old| old.get(&field.name)) == Some(&*value) => *value = field.default.clone(),
            Some(_) => {}
            None => {
                fields.insert(field.name.clone(), field.default.clone());
            }
        }
    }
}

/// The warning for an entity whose script has no component of that name.
fn missing_component_message(who: &str, script: &str, component: &str, declared: &[String]) -> String {
    let script = if script.is_empty() { "(no script)" } else { script };
    let wanted = if component.is_empty() { "component".to_owned() } else { format!("component named `{component}`") };
    if declared.is_empty() {
        format!("{who}: the script {script} has no {wanted}, so it does not run. Check the Tarsia Script component in Details.")
    } else {
        format!("{who}: the script {script} has no {wanted}, so it does not run. It declares: {}.", declared.join(", "))
    }
}

/// Registers in `oxide_cvar::CvarRegistry` all `.ox` fields annotated with `@cvar("name")`.
pub fn register_tarsia_cvars(world: &mut World) {
    let mut to_register: Vec<(CvarDesc, TarsiaFieldCvarAccess)> = Vec::new();
    {
        let rt = world.resource::<TarsiaRuntime>();
        let existing = world.get_resource::<CvarRegistry>();
        for (owner, schema, is_system) in rt
            .registry
            .systems
            .iter()
            .map(|(n, s)| (n, s, true))
            .chain(rt.registry.components.iter().map(|(n, s)| (n, s, false)))
        {
            for field in &schema.fields {
                let Some(ref cvar_name) = field.cvar else { continue };
                if existing.is_some_and(|reg| reg.contains(cvar_name)) {
                    continue;
                }
                let Some(kind) = type_to_cvar_kind(&field.ty) else { continue };
                let desc = CvarDesc {
                    name: cvar_name.clone(),
                    help: field
                        .doc
                        .clone()
                        .unwrap_or_else(|| format!("Tarsia `{owner}.{}`", field.name)),
                    kind,
                    flags: CvarFlags::GAMEPLAY,
                    range: field.range.map(|(mn, mx)| CvarRange::new(mn as f64, mx as f64)),
                };
                to_register.push((
                    desc,
                    TarsiaFieldCvarAccess {
                        owner: owner.clone(),
                        field: field.name.clone(),
                        is_system,
                    },
                ));
            }
        }
    }
    for (desc, access) in to_register {
        register_cvar(world, desc, Box::new(access));
    }
    let cur_gen = world.resource::<TarsiaRuntime>().generation;
    world.resource_mut::<TarsiaRuntime>().cvar_generation = cur_gen;
}

/// Synchronizes `TarsiaCvarSettings` and exports the non-`DEV` console variables into the tick snapshot.
fn sync_tarsia_cvars(world: &mut World) {
    let needs_reg = {
        let rt = world.resource::<TarsiaRuntime>();
        rt.generation != rt.cvar_generation
    };
    if needs_reg {
        register_tarsia_cvars(world);
    }

    let settings = world.resource::<TarsiaCvarSettings>().clone();
    {
        let mut rt = world.resource_mut::<TarsiaRuntime>();
        rt.vm.instruction_budget = settings.instruction_budget.max(100);
        rt.time_travel_enabled = settings.time_travel;
        rt.max_history_ticks = settings.time_travel_ticks as usize;
        while rt.history.len() > rt.max_history_ticks {
            rt.history.pop_front();
        }
        while rt.system_history.len() > rt.max_history_ticks {
            rt.system_history.pop_front();
        }
    }

    let infos = list_cvars(world, "");
    let mut snap = HashMap::with_capacity(infos.len());
    for info in infos {
        if info.flags.contains(&"dev") {
            continue;
        }
        let Some(raw) = info.value else { continue };
        let val = match info.kind {
            CvarKind::Bool => Value::Bool(matches!(
                raw.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "on" | "yes"
            )),
            CvarKind::Int { .. } => raw.trim().parse::<i64>().map(Value::Int).unwrap_or(Value::Int(0)),
            CvarKind::Float { .. } => raw.trim().parse::<f32>().map(Value::Float).unwrap_or(Value::Float(0.0)),
            CvarKind::Enum { .. } | CvarKind::String => Value::String(raw),
        };
        snap.insert(info.name, val);
    }
    world.resource_mut::<TarsiaCvarSnapshot>().values = snap;
}

/// Updates the dynamic ECS columns (`ComponentDescriptor::new_with_layout`) for all scripted entities.
fn sync_dynamic_ecs_columns(world: &mut World) {
    let mut entries: Vec<(Entity, String, Vec<(String, Value)>)> = Vec::new();
    {
        let mut q = world.query::<(Entity, &TarsiaScript)>();
        let rt = world.resource::<TarsiaRuntime>();
        for (entity, sc) in q.iter(world) {
            if !sc.enabled {
                continue;
            }
            let Some(unit) = rt.resolve_unit(&sc.script, &sc.component) else {
                continue;
            };
            let Some(inst) = rt.instances.get(&entity) else {
                continue;
            };
            let mut fields: Vec<(String, Value)> =
                inst.fields.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
            fields.sort_unstable_by(|a, b| a.0.cmp(&b.0));
            entries.push((entity, unit.name.clone(), fields));
        }
    }

    for (entity, comp_name, fields) in entries {
        let comp_id = world.resource_scope(|world, mut rt: Mut<TarsiaRuntime>| {
            rt.ensure_dynamic_component_id(world, &comp_name)
        });
        let data = DynamicTarsiaData {
            component: comp_name,
            fields,
        };
        OwningPtr::make(data, |ptr| unsafe {
            if let Ok(mut ent) = world.get_entity_mut(entity) {
                ent.insert_by_id(comp_id, ptr);
            }
        });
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
    /// Seconds of game time, for `time()`.
    time: f32,
    snapshot: &'a HashMap<u64, EntitySnapshot>,
    cvar_snapshot: &'a HashMap<String, Value>,
    colliders: &'a [(u64, [f32; 3], [f32; 3])],
    raycast_hook: Option<&'a (dyn Fn([f32; 3], [f32; 3], &[u64]) -> bool + Send + Sync)>,
    natives: &'a HashMap<String, NativeHook>,
    use_external_nav: bool,
    external_nav_status: Option<(bool, [f32; 3])>,
    nav_intent: Option<TarsiaNavIntent>,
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

    fn read_cvar(&mut self, name: &str) -> Value {
        self.cvar_snapshot
            .get(&name.to_ascii_lowercase())
            .cloned()
            .unwrap_or(Value::None)
    }

    fn physics_raycast_any(&mut self, from: [f32; 3], to: [f32; 3], ignore: &[u64]) -> bool {
        if let Some(hook) = self.raycast_hook {
            return hook(from, to, ignore);
        }
        self.colliders
            .iter()
            .filter(|(eid, _, _)| !ignore.contains(eid))
            .any(|(_, center, half)| segment_hits_aabb(from, to, *center, *half))
    }

    fn nav_move_to(&mut self, _entity: u64, point: [f32; 3], speed: f32) -> bool {
        if self.use_external_nav {
            let arrived = self.external_nav_status.is_some_and(|(done, goal)| {
                done && ((goal[0] - point[0]).powi(2)
                    + (goal[1] - point[1]).powi(2)
                    + (goal[2] - point[2]).powi(2))
                    <= 0.05 * 0.05
            });
            self.nav_intent = Some(TarsiaNavIntent {
                entity: self.entity,
                destination: Vec3::from_array(point),
                speed,
                arrived,
            });
            return arrived;
        }
        let dx = point[0] - self.self_pos[0];
        let dy = point[1] - self.self_pos[1];
        let dz = point[2] - self.self_pos[2];
        let dist = (dx * dx + dy * dy + dz * dz).sqrt();
        const ARRIVE_EPS: f32 = 0.15;
        if dist <= ARRIVE_EPS {
            self.nav_intent = Some(TarsiaNavIntent {
                entity: self.entity,
                destination: Vec3::from_array(point),
                speed,
                arrived: true,
            });
            return true;
        }
        if self.dt > 0.0 && speed > 0.0 {
            let step = (speed * self.dt).min(dist);
            let inv = step / dist;
            self.self_pos[0] += dx * inv;
            self.self_pos[1] += dy * inv;
            self.self_pos[2] += dz * inv;
            self.self_dirty_transform = true;
            let rem = dist - step;
            let arrived = rem <= ARRIVE_EPS;
            self.nav_intent = Some(TarsiaNavIntent {
                entity: self.entity,
                destination: Vec3::from_array(point),
                speed,
                arrived,
            });
            return arrived;
        }
        self.nav_intent = Some(TarsiaNavIntent {
            entity: self.entity,
            destination: Vec3::from_array(point),
            speed,
            arrived: false,
        });
        false
    }

    fn nav_follow(&mut self, _entity: u64, target: u64, speed: f32) {
        let Some(goal) = self.snapshot.get(&target).map(|s| s.pos) else {
            return;
        };
        let _ = self.nav_move_to(self.entity.to_bits(), goal, speed);
    }

    fn call_native(&mut self, name: &str, args: &[Value]) -> Value {
        match name {
            "fixed_dt" => Value::Float(self.dt),
            "log" => {
                if let Some(first) = args.first() {
                    let who = self.snapshot.get(&self.entity.to_bits()).and_then(|snap| snap.name.clone()).unwrap_or_else(|| format!("{}", self.entity));
                    info!(target: "tarsia", "{who}: {first}");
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
            "min" | "max" => {
                let a = args.first().map(|v| v.as_f32()).unwrap_or(0.0);
                let b = args.get(1).map(|v| v.as_f32()).unwrap_or(a);
                Value::Float(if name == "min" { a.min(b) } else { a.max(b) })
            }
            "time" => Value::Float(self.time),
            "Entity" => {
                let Some(Value::String(wanted)) = args.first() else { return Value::None };
                self.snapshot
                    .values()
                    .find(|snap| snap.name.as_deref() == Some(wanted))
                    .map_or(Value::None, |snap| Value::Entity(snap.entity.to_bits()))
            }
            "lerp" | "mix" => {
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
            "Transform.rotate_z" => {
                let ang = args.first().map(|v| v.as_f32()).unwrap_or(0.0);
                let q = Quat::from_xyzw(
                    self.self_rot[0],
                    self.self_rot[1],
                    self.self_rot[2],
                    self.self_rot[3],
                ) * Quat::from_rotation_z(ang);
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
            _ => name
                .split_once('.')
                .and_then(|(namespace, _)| self.natives.get(namespace))
                .and_then(|hook| hook(name, args))
                .unwrap_or(Value::None),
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

#[allow(clippy::too_many_arguments)]
fn step_tarsia_scripts(
    mut commands: Commands,
    time: Res<Time<Fixed>>,
    mut runtime: ResMut<TarsiaRuntime>,
    mut registry: ResMut<TarsiaRegistry>,
    cvar_snapshot: Res<TarsiaCvarSnapshot>,
    mut hooks: ResMut<TarsiaNativeHooks>,
    mut all_entities: Query<(
        Entity,
        Option<&mut Transform>,
        Option<&Name>,
        Option<&TarsiaScript>,
        Option<&TarsiaCollider>,
    )>,
    scripts: Query<&TarsiaScript>,
    mut warned: Local<(u64, HashSet<(Entity, String, String)>)>,
) {
    let dt = if time.delta_secs() > 0.0 {
        time.delta_secs()
    } else {
        time.timestep().as_secs_f32()
    };
    runtime.last_errors.clear();
    *registry = runtime.registry.clone();
    hooks.pending_nav.clear();
    // With nothing to run (scripts on the entities, or systems, which need none) the
    // snapshot below is not needed: it copies every entity, and with the twelve thousand
    // of a landscape it took 2.5 ms per step.
    let systems = runtime.units.iter().any(|(name, unit)| unit.is_system && !runtime.disabled_systems.contains(name));
    if !systems && !scripts.iter().any(|script| script.enabled) {
        runtime.instances.retain(|e, _| all_entities.contains(*e));
        runtime.instance_units.retain(|e, _| all_entities.contains(*e));
        return;
    }
    let raycast_hook = hooks.raycast_any.clone();
    let natives = hooks.natives.clone();
    let external_nav = hooks.external_nav_entities.clone();
    let external_nav_status = hooks.external_nav_status.clone();

    // Phase 0: builds the consistent tick-start snapshot
    let mut snapshot: HashMap<u64, EntitySnapshot> = HashMap::new();
    let mut colliders: Vec<(u64, [f32; 3], [f32; 3])> = Vec::new();
    let mut script_entities: Vec<(Entity, String, String, Vec<TarsiaFieldOverride>)> = Vec::new();
    let mut alive_set = HashSet::new();

    for (entity, tf, name, script, collider) in &all_entities {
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
        if let Some(col) = collider {
            colliders.push((entity.to_bits(), pos, col.half_extents.to_array()));
        }
        if let Some(sc) = script.filter(|s| s.enabled) {
            script_entities.push((
                entity,
                sc.script.clone(),
                sc.component.clone(),
                sc.overrides.clone(),
            ));
        }
    }

    // Deterministic order by entity ID
    script_entities.sort_by_key(|(e, _, _, _)| e.to_bits());

    runtime.instances.retain(|e, _| alive_set.contains(e));
    runtime.instance_units.retain(|e, _| alive_set.contains(e));

    // Phase 1: execution of tasks/states with isolation (writes only on self, reads on the snapshot)
    let mut all_sends: Vec<PendingSend> = Vec::new();
    let mut all_asks: Vec<PendingAsk> = Vec::new();
    let mut all_spawns: Vec<PendingSpawn> = Vec::new();
    let mut all_despawns: Vec<u64> = Vec::new();
    let mut tf_patches: HashMap<Entity, ([f32; 3], [f32; 4], [f32; 3])> = HashMap::new();

    if warned.0 != runtime.generation {
        *warned = (runtime.generation, HashSet::new());
    }
    for (entity, script_path, comp_name, overrides) in &script_entities {
        let Some(unit) = runtime.resolve_unit(script_path, comp_name).cloned() else {
            if !runtime.units.is_empty() && warned.1.insert((*entity, script_path.clone(), comp_name.clone())) {
                let who = snapshot.get(&entity.to_bits()).and_then(|snap| snap.name.clone()).unwrap_or_else(|| format!("{entity}"));
                warn!(target: "tarsia", "{}", missing_component_message(&who, script_path, comp_name, runtime.components_of(script_path)));
            }
            continue;
        };
        if !runtime.instances.contains_key(entity) {
            let mut inst = TaskInstance::from_unit(&unit);
            for ov in overrides {
                if let Some(cur) = inst.fields.get_mut(&ov.name) {
                    if let Some(parsed) = parse_override_value(&ov.value, cur) {
                        *cur = parsed;
                    }
                }
            }
            runtime.instances.insert(*entity, inst);
            runtime.instance_units.insert(*entity, unit.name.clone());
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
        let (step_res, dirty_tf, new_tf, sends, asks, spawns, despawns, nav_intent) = {
            let mut host = BevyHostBridge {
                entity: *entity,
                dt,
                time: time.elapsed_secs(),
                snapshot: &snapshot,
                cvar_snapshot: &cvar_snapshot.values,
                colliders: &colliders,
                raycast_hook: raycast_hook.as_deref(),
                natives: &natives,
                use_external_nav: external_nav.contains(entity),
                external_nav_status: external_nav_status.get(entity).copied(),
                nav_intent: None,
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
            let mut res = if !unit.states.is_empty() {
                rt.vm.step_tick(&unit, inst, dt, &mut host)
            } else {
                Ok(crate::vm::StepOutcome::WaitingForever)
            };
            if res.is_ok() {
                if let Some(&tick_pc) = unit.handlers.get("tick") {
                    if let Err(e) =
                        rt.vm
                            .invoke_handler(&unit, inst, tick_pc, &[Value::Float(dt)], &mut host)
                    {
                        res = Err(e);
                    }
                }
            }
            (
                res,
                host.self_dirty_transform,
                (host.self_pos, host.self_rot, host.self_scale),
                host.sends,
                host.asks,
                host.spawns,
                host.despawns,
                host.nav_intent,
            )
        };
        runtime.next_ask_id = next_ask;

        if let Some(intent) = nav_intent {
            hooks.pending_nav.push(intent);
        }
        if let Err(err) = step_res {
            warn!(entity = ?entity, script = %script_path, "Tarsia VM error: {err}");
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

    // Phase 1b: execution of the `system`s (Director / Batch singleton)
    let mut system_names: Vec<String> = runtime
        .units
        .iter()
        .filter(|(n, u)| u.is_system && !runtime.disabled_systems.contains(*n))
        .map(|(n, _)| n.clone())
        .collect();
    system_names.sort();

    for sys_name in &system_names {
        let Some(unit) = runtime.units.get(sys_name).cloned() else {
            continue;
        };
        if !runtime.system_instances.contains_key(sys_name) {
            runtime
                .system_instances
                .insert(sys_name.clone(), TaskInstance::from_unit(&unit));
        }

        let mut next_ask = runtime.next_ask_id;
        let (step_res, sends, asks, spawns, despawns) = {
            let mut host = BevyHostBridge {
                entity: Entity::PLACEHOLDER,
                dt,
                time: time.elapsed_secs(),
                snapshot: &snapshot,
                cvar_snapshot: &cvar_snapshot.values,
                colliders: &colliders,
                raycast_hook: raycast_hook.as_deref(),
                natives: &natives,
                use_external_nav: false,
                external_nav_status: None,
                nav_intent: None,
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

            let rt = &mut *runtime;
            let inst = rt
                .system_instances
                .get_mut(sys_name)
                .expect("inserted above");
            let mut res = if !unit.states.is_empty() {
                rt.vm.step_tick(&unit, inst, dt, &mut host)
            } else {
                Ok(crate::vm::StepOutcome::WaitingForever)
            };
            if res.is_ok() {
                if let Some(&tick_pc) = unit.handlers.get("tick") {
                    if let Err(e) =
                        rt.vm
                            .invoke_handler(&unit, inst, tick_pc, &[Value::Float(dt)], &mut host)
                    {
                        res = Err(e);
                    }
                }
            }
            (res, host.sends, host.asks, host.spawns, host.despawns)
        };
        runtime.next_ask_id = next_ask;
        if let Err(err) = step_res {
            warn!(system = %sys_name, "Tarsia VM error (`system`): {err}");
            runtime
                .last_errors
                .push((Entity::PLACEHOLDER, format!("{sys_name}: {err}")));
        }
        all_sends.extend(sends);
        all_asks.extend(asks);
        all_spawns.extend(spawns);
        all_despawns.extend(despawns);
    }

    for (entity, (pos, rot, scale)) in tf_patches {
        if let Ok((_, Some(mut tf), _, _, _)) = all_entities.get_mut(entity) {
            tf.translation = Vec3::from_array(pos);
            tf.rotation = Quat::from_xyzw(rot[0], rot[1], rot[2], rot[3]);
            tf.scale = Vec3::from_array(scale);
        }
    }

    // Phase 2: deterministic delivery ordered by (sender, sequence number)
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
                &cvar_snapshot.values,
                &colliders,
                raycast_hook.as_deref(),
                &natives,
                &mut all_spawns,
                &mut all_despawns,
            );
        } else {
            for (e, _, _, _) in &script_entities {
                deliver_event_to(
                    *e,
                    &send.event,
                    &send.args,
                    &script_entities,
                    &mut runtime,
                    &snapshot,
                    &cvar_snapshot.values,
                    &colliders,
                    raycast_hook.as_deref(),
                    &natives,
                    &mut all_spawns,
                    &mut all_despawns,
                );
            }
            for sys_name in &system_names {
                deliver_event_to_system(
                    sys_name,
                    &send.event,
                    &send.args,
                    &mut runtime,
                    &snapshot,
                    &cvar_snapshot.values,
                    &colliders,
                    raycast_hook.as_deref(),
                    &natives,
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
            &cvar_snapshot.values,
            &colliders,
            raycast_hook.as_deref(),
            &natives,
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
        let mut overrides = Vec::new();
        for (k, v) in &sp.fields {
            if k == "Transform.position" || k == "position" {
                if let Value::Vec3(p) = v {
                    pos = Vec3::from_array(*p);
                }
            } else {
                overrides.push(TarsiaFieldOverride {
                    name: k.clone(),
                    value: format_value_override(v),
                });
            }
        }
        let mut ec = commands.spawn(Transform::from_translation(pos));
        if let Some(prefab) = sp.prefab {
            if runtime.units.get(&prefab).is_some_and(|u| !u.is_system) {
                let script = runtime
                    .unit_scripts
                    .get(&prefab)
                    .cloned()
                    .unwrap_or_default();
                ec.insert(TarsiaScript {
                    script,
                    component: prefab.clone(),
                    enabled: true,
                    overrides,
                });
            }
            ec.insert(Name::new(prefab));
        }
    }

    for eid in all_despawns {
        let e = Entity::from_bits(eid);
        commands.entity(e).despawn();
    }

    // Snapshot for Time-Travel (controlled by `tarsia.time_travel` and `tarsia.time_travel_ticks`)
    if runtime.time_travel_enabled && runtime.max_history_ticks > 0 {
        while runtime.history.len() >= runtime.max_history_ticks {
            runtime.history.pop_front();
        }
        while runtime.system_history.len() >= runtime.max_history_ticks {
            runtime.system_history.pop_front();
        }
        let snap = runtime.instances.clone();
        runtime.history.push_back(snap);
        let sys_snap = runtime.system_instances.clone();
        runtime.system_history.push_back(sys_snap);
    }
}

#[allow(clippy::too_many_arguments)]
fn deliver_event_to(
    target: Entity,
    event_name: &str,
    args: &[Value],
    script_entities: &[(Entity, String, String, Vec<TarsiaFieldOverride>)],
    runtime: &mut TarsiaRuntime,
    snapshot: &HashMap<u64, EntitySnapshot>,
    cvar_snapshot: &HashMap<String, Value>,
    colliders: &[(u64, [f32; 3], [f32; 3])],
    raycast_hook: Option<&(dyn Fn([f32; 3], [f32; 3], &[u64]) -> bool + Send + Sync)>,
    natives: &HashMap<String, NativeHook>,
    all_spawns: &mut Vec<PendingSpawn>,
    all_despawns: &mut Vec<u64>,
) -> Option<Value> {
    let (_, script_path, comp_name, _) = script_entities.iter().find(|(e, _, _, _)| *e == target)?;
    let unit = runtime.resolve_unit(script_path, comp_name)?.clone();
    let &entry_pc = unit.handlers.get(event_name)?;
    let inst = runtime.instances.get_mut(&target)?;
    let mut next_ask = runtime.next_ask_id;
    let mut host = BevyHostBridge {
        entity: target,
        dt: 0.0,
        time: 0.0,
        snapshot,
        cvar_snapshot,
        colliders,
        raycast_hook,
        natives,
        use_external_nav: false,
        external_nav_status: None,
        nav_intent: None,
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

#[allow(clippy::too_many_arguments)]
fn deliver_event_to_system(
    sys_name: &str,
    event_name: &str,
    args: &[Value],
    runtime: &mut TarsiaRuntime,
    snapshot: &HashMap<u64, EntitySnapshot>,
    cvar_snapshot: &HashMap<String, Value>,
    colliders: &[(u64, [f32; 3], [f32; 3])],
    raycast_hook: Option<&(dyn Fn([f32; 3], [f32; 3], &[u64]) -> bool + Send + Sync)>,
    natives: &HashMap<String, NativeHook>,
    all_spawns: &mut Vec<PendingSpawn>,
    all_despawns: &mut Vec<u64>,
) -> Option<Value> {
    let unit = runtime.units.get(sys_name)?.clone();
    let &entry_pc = unit.handlers.get(event_name)?;
    let inst = runtime.system_instances.get_mut(sys_name)?;
    let mut next_ask = runtime.next_ask_id;
    let mut host = BevyHostBridge {
        entity: Entity::PLACEHOLDER,
        dt: 0.0,
        time: 0.0,
        snapshot,
        cvar_snapshot,
        colliders,
        raycast_hook,
        natives,
        use_external_nav: false,
        external_nav_status: None,
        nav_intent: None,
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

fn format_value_override(v: &Value) -> String {
    match v {
        Value::Bool(b) => b.to_string(),
        Value::Int(i) => i.to_string(),
        Value::Float(f) | Value::Duration(f) | Value::Angle(f) => f.to_string(),
        Value::String(s) => s.clone(),
        Value::Vec3(a) => format!("[{}, {}, {}]", a[0], a[1], a[2]),
        Value::Vec2(a) => format!("[{}, {}]", a[0], a[1]),
        _ => String::new(),
    }
}

fn segment_hits_aabb(from: [f32; 3], to: [f32; 3], center: [f32; 3], half: [f32; 3]) -> bool {
    let mut tmin = 0.0f32;
    let mut tmax = 1.0f32;
    for i in 0..3 {
        let d = to[i] - from[i];
        let mn = center[i] - half[i];
        let mx = center[i] + half[i];
        if d.abs() < 1e-6 {
            if from[i] < mn || from[i] > mx {
                return false;
            }
        } else {
            let inv = 1.0 / d;
            let mut t1 = (mn - from[i]) * inv;
            let mut t2 = (mx - from[i]) * inv;
            if t1 > t2 {
                std::mem::swap(&mut t1, &mut t2);
            }
            tmin = tmin.max(t1);
            tmax = tmax.min(t2);
            if tmin > tmax {
                return false;
            }
        }
    }
    true
}

pub fn parse_override_value(text: &str, template: &Value) -> Option<Value> {
    let s = text.trim();
    match template {
        Value::Bool(_) => match s.to_ascii_lowercase().as_str() {
            "true" | "1" | "on" | "yes" => Some(Value::Bool(true)),
            "false" | "0" | "off" | "no" => Some(Value::Bool(false)),
            _ => None,
        },
        Value::Int(_) => s.parse::<i64>().ok().map(Value::Int),
        Value::Float(_) => s.parse::<f32>().ok().map(Value::Float),
        Value::Duration(_) => s.trim_end_matches('s').parse::<f32>().ok().map(Value::Duration),
        Value::Angle(_) => s.trim_end_matches("deg").parse::<f32>().ok().map(Value::Angle),
        Value::String(_) => {
            let unquoted = s.strip_prefix('"').and_then(|x| x.strip_suffix('"')).unwrap_or(s);
            Some(Value::String(unquoted.to_string()))
        }
        Value::Vec3(_) => {
            let inner = s
                .trim_start_matches("vec3(")
                .trim_start_matches('(')
                .trim_start_matches('[')
                .trim_end_matches(')')
                .trim_end_matches(']');
            let nums: Vec<f32> = inner
                .split(',')
                .filter_map(|p| p.trim().parse::<f32>().ok())
                .collect();
            if nums.len() == 3 {
                Some(Value::Vec3([nums[0], nums[1], nums[2]]))
            } else {
                None
            }
        }
        Value::Vec2(_) => {
            let inner = s
                .trim_start_matches("vec2(")
                .trim_start_matches('(')
                .trim_start_matches('[')
                .trim_end_matches(')')
                .trim_end_matches(']');
            let nums: Vec<f32> = inner
                .split(',')
                .filter_map(|p| p.trim().parse::<f32>().ok())
                .collect();
            if nums.len() == 2 {
                Some(Value::Vec2([nums[0], nums[1]]))
            } else {
                None
            }
        }
        Value::Color(_) => {
            // "r, g, b, a" (linear), optionally inside `color(...)`; without alpha it is opaque.
            let inner = s.trim_start_matches("color(").trim_start_matches('(').trim_end_matches(')');
            let nums: Vec<f32> = inner.split(',').filter_map(|p| p.trim().parse::<f32>().ok()).collect();
            match nums.as_slice() {
                [r, g, b] => Some(Value::Color([*r, *g, *b, 1.0])),
                [r, g, b, a] => Some(Value::Color([*r, *g, *b, *a])),
                _ => None,
            }
        }
        Value::List(_) => {
            if let Ok(vecs) = serde_json::from_str::<Vec<[f32; 3]>>(s) {
                return Some(Value::List(vecs.into_iter().map(Value::Vec3).collect()));
            }
            if let Ok(ints) = serde_json::from_str::<Vec<i64>>(s) {
                return Some(Value::List(ints.into_iter().map(Value::Int).collect()));
            }
            if let Ok(floats) = serde_json::from_str::<Vec<f32>>(s) {
                return Some(Value::List(floats.into_iter().map(Value::Float).collect()));
            }
            if let Ok(strs) = serde_json::from_str::<Vec<String>>(s) {
                return Some(Value::List(strs.into_iter().map(Value::String).collect()));
            }
            None
        }
        _ => None,
    }
}

#[cfg(test)]
mod missing_component_tests {
    use super::*;

    #[test]
    fn the_warning_names_what_the_script_declares() {
        let declared = vec!["NewBehavior".to_owned()];
        assert_eq!(
            missing_component_message("Player", "Player.ox", "NewBehaviour", &declared),
            "Player: the script Player.ox has no component named `NewBehaviour`, so it does not run. It declares: NewBehavior."
        );
        assert!(missing_component_message("Player", "", "", &[]).contains("(no script)"));
    }

    #[test]
    fn step_system_has_no_access_conflicts() {
        let mut world = World::new();
        IntoSystem::into_system(step_tarsia_scripts).initialize(&mut world);
    }
}
