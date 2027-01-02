//! Bevy 0.20.1 integration for Tarsia:
//! - `TarsiaPlugin`, `TarsiaScript`, `TarsiaRegistry`
//! - multi-file loading from `Content/` + hot-reload with field migration
//! - phase isolation on `FixedUpdate`: scripts read the world as it was at the start of the tick, deterministic delivery of `send`/`ask`/`spawn`/`despawn`
//! - ring buffer of 600 ticks for Time-Travel (`rewind`)

use std::alloc::Layout;
use std::cell::OnceCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::Arc;

use bevy::ecs::entity::EntityHashSet;
use bevy::ecs::component::{ComponentCloneBehavior, ComponentDescriptor, ComponentId, StorageType};
use bevy::ecs::system::{StaticSystemParam, SystemParam, SystemParamItem};
use bevy::prelude::*;
use bevy::ptr::OwningPtr;
use oxide_cvar::{
    CvarAccess, CvarAppExt, CvarDesc, CvarFlags, CvarHelp, CvarKind, CvarRange, CvarRegistry,
    CvarValue, IntType, list_cvars, register_cvar,
};
use serde::{Deserialize, Serialize};

use crate::actors::{ActorSchema, ActorsKnown};
use crate::bytecode::{BytecodeModule, CompiledField, CompiledUnit};
use crate::diagnostic::Severity;
use crate::project::TarsiaProject;
use crate::types::{ComponentSchema, FieldSchema, Type, WorldSchema};
use crate::vm::{HostBridge, Spawn, TarsiaFnBinding, TaskInstance, Value, Vm, mix_values};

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

/// A box for `Physics.raycast_any` in a world without physics (see [`ScriptPhysics`]).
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

/// What answers the `Physics.*` functions of the scripts: `oxide_runtime` gives
/// them the physics engine, through [`answer_physics_with`].
pub trait ScriptPhysics: Send + Sync + 'static {
    /// What the answers are read from.
    type Param: SystemParam + 'static;

    /// Whether something solid stands between two points, `ignore` aside.
    /// `None` in a world without physics: the [`TarsiaCollider`]s answer.
    fn raycast_any(physics: &SystemParamItem<Self::Param>, from: Vec3, to: Vec3, ignore: &[Entity]) -> Option<bool>;
}

/// A world without physics.
struct NoPhysics;

impl ScriptPhysics for NoPhysics {
    type Param = ();

    fn raycast_any(_: &(), _: Vec3, _: Vec3, _: &[Entity]) -> Option<bool> {
        None
    }
}

/// The scripts are run by the system that [`answer_physics_with`] added.
#[derive(Resource)]
struct PhysicsAnswers;

/// Gives the scripts of `app` the physics that `P` reads, before or after
/// [`TarsiaPlugin`]. The first one stays.
pub fn answer_physics_with<P: ScriptPhysics>(app: &mut App) {
    if app.world().contains_resource::<PhysicsAnswers>() {
        return;
    }
    app.insert_resource(PhysicsAnswers).add_systems(FixedUpdate, step_tarsia_scripts::<P>.in_set(TarsiaSchedule::StepScripts));
}

/// What gives the scripts the actors of the game: `oxide_runtime` implements it and
/// puts it in [`TarsiaActors`].
pub trait ScriptActors: Send + Sync + 'static {
    /// The actors and the components of the game, to check the scripts with. What an actor
    /// has on its root is only needed for the ones that `spawned` names.
    fn describe(&self, world: &mut World, spawned: &[String]) -> GameActors;

    /// Makes `entity` an instance of an actor. `Ok` holds what is wrong with the fields that
    /// could not be written; with an error there is no instance.
    fn spawn(&self, world: &mut World, entity: Entity, actor: &str, fields: Vec<(String, Value)>) -> Result<Vec<String>, String>;

    /// Puts a Rust component, by short name, on `entity`: its default with these fields.
    fn insert(&self, world: &mut World, entity: Entity, component: &str, fields: Vec<(String, Value)>) -> Result<(), String>;
}

/// What [`ScriptActors::describe`] tells.
#[derive(Default)]
pub struct GameActors {
    pub actors: Vec<ActorSchema>,
    pub components: HashMap<String, ComponentSchema>,
}

/// See [`ScriptActors`]. Without it a script can spawn only what is written in Tarsia.
#[derive(Resource, Clone)]
pub struct TarsiaActors(pub Arc<dyn ScriptActors>);

/// Hooks the host can extend (e.g. `oxide_runtime` with `NavAgent`).
#[derive(Resource, Default, Clone)]
pub struct TarsiaNativeHooks {
    /// Native namespaces served by other crates (`audio`, `clock`, `music`,
    /// `level`, `midi`, `osc`), by namespace name. Read at the fixed tick.
    pub natives: HashMap<String, NativeHook>,
    /// Entities with an external `NavAgent` (`oxide_gameplay`): navigation commands
    /// emit `pending_nav` without directly moving `Transform` in the kinematic fallback.
    pub external_nav_entities: HashSet<Entity>,
    /// Arrival state `(arrived, goal)` read from an external `NavPath` for each entity.
    pub external_nav_status: HashMap<Entity, (bool, [f32; 3])>,
    pub pending_nav: Vec<TarsiaNavIntent>,
    /// The characters that players move: `Player` in the scripts, whatever they are called.
    pub players: HashSet<Entity>,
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
    pub fn update_from_units(&mut self, units: &HashMap<String, Arc<CompiledUnit>>) {
        self.components.clear();
        self.systems.clear();
        for (name, unit) in units {
            let fields = unit
                .fields
                .iter()
                .map(|f| FieldSchema {
                    name: f.name.clone(),
                    ty: f.ty.clone(),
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

pub fn type_of_value(v: &Value) -> Type {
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
    pub units: HashMap<String, Arc<CompiledUnit>>,
    pub unit_scripts: HashMap<String, String>,
    /// The components each script declares, in the order of the file.
    pub script_components: HashMap<String, Vec<String>>,
    /// The unit each running instance was made from.
    pub instance_units: HashMap<Entity, String>,
    /// Values that `spawn` gave to entities whose script has not started yet.
    given: HashMap<Entity, Vec<(String, Value)>>,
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
    /// What the log already says of the entities that scripts spawn: a script can ask at every tick.
    logged: HashSet<String>,
    pub next_ask_id: u64,
    /// Compiled Live patches (signals and binds), by name.
    pub patches: HashMap<String, crate::live::PatchProgram>,
    /// Systems and patches that do not run (a disabled patch, a level patch
    /// outside its level).
    pub disabled_systems: HashSet<String>,
    /// The fields of each script component that some script reads on another
    /// entity: the only ones a tick copies.
    read_fields: HashMap<String, Vec<String>>,
    /// Some script reads the console variables (`cvar.get…`).
    reads_cvars: bool,
    /// Events sent by the handlers of a tick, delivered in the next one.
    late_sends: Vec<PendingSend>,
    /// Of `shuffled()`: another at each Play, the same when the time is rewound.
    random_seed: u64,
}

fn new_random_seed() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    std::collections::hash_map::RandomState::new().build_hasher().finish()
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
            given: HashMap::new(),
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
            logged: HashSet::new(),
            next_ask_id: 1,
            patches: HashMap::new(),
            disabled_systems: HashSet::new(),
            read_fields: HashMap::new(),
            reads_cvars: false,
            late_sends: Vec::new(),
            random_seed: new_random_seed(),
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

    /// Scans a `Content/` folder and compiles all `.ox` scripts, with the actors that
    /// are known: [`load_scripts`] asks the game for them.
    pub fn load_content_dir(&mut self, content_dir: &Path) -> Result<usize, Vec<String>> {
        self.read_content_dir(content_dir)?;
        self.rebuild_project()
    }

    fn read_content_dir(&mut self, content_dir: &Path) -> Result<(), Vec<String>> {
        if let Err(e) = self.project.load_dir(content_dir) {
            return Err(vec![e.to_string()]);
        }
        // The game may register its `#[tarsia_fn]` functions after its scripts load.
        if let Some(root) = content_dir.parent() {
            self.schema.add_rust_fns(root);
        }
        Ok(())
    }

    /// Gives a value to a field of the script of `entity`, which has not started
    /// yet: for the values that an override cannot write, an entity or a list.
    pub fn give(&mut self, entity: Entity, field: impl Into<String>, value: Value) {
        self.given.entry(entity).or_default().push((field.into(), value));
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
        let old = std::mem::take(&mut self.units);
        self.set_units(module.units);
        self.patches = module.patches.into_iter().map(|patch| (patch.name.clone(), patch)).collect();
        self.registry.update_from_units(&self.units);
        self.sync_runtime_instances(&old);
        self.generation += 1;
        Ok(count)
    }

    /// Takes the place of the units, and of what says which script declares which:
    /// the order of `units` is that of the files and of the declarations in them.
    fn set_units(&mut self, units: Vec<CompiledUnit>) {
        self.units.clear();
        self.unit_scripts.clear();
        self.script_components.clear();
        for unit in units {
            self.unit_scripts.insert(unit.name.clone(), unit.script.clone());
            if !unit.is_system {
                self.script_components.entry(script_key(&unit.script)).or_default().push(unit.name.clone());
            }
            self.units.insert(unit.name.clone(), Arc::new(unit));
        }
        self.reads_cvars = self.units.values().any(|unit| unit.reads_cvars());
        self.read_fields.clear();
        for (component, field) in self.units.values().flat_map(|unit| unit.component_reads()) {
            let public = self.units.get(component).filter(|unit| !unit.is_system);
            if public.is_some_and(|unit| unit.fields.iter().any(|known| known.name == field)) {
                let fields = self.read_fields.entry(component.to_owned()).or_default();
                if !fields.iter().any(|known| known == field) {
                    fields.push(field.to_owned());
                }
            }
        }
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
        let old = std::mem::take(&mut self.units);
        self.set_units(units);
        self.registry.update_from_project(&self.project, &self.schema);
        self.patches = patches.into_iter().map(|patch| (patch.name.clone(), patch)).collect();
        self.sync_runtime_instances(&old);
        self.generation += 1;
        Ok(count)
    }

    /// After new code is loaded, running instances keep the values the game gave
    /// their fields. A field still at the old default takes the new default, a new
    /// field starts at its default and a removed one goes.
    ///
    /// A script whose code is the same goes on from where it is, in the middle of a
    /// wait too. One whose code changed starts the state it is in again: where it was
    /// is a place in instructions that are no longer there.
    fn sync_runtime_instances(&mut self, old: &HashMap<String, Arc<CompiledUnit>>) {
        let mut restarted = false;
        let mut follow = |inst: &mut TaskInstance, unit: &CompiledUnit| {
            let old = old.get(&unit.name).map(|old| &**old);
            if !old.is_some_and(|old| old.same_code(unit)) {
                *inst = inst.restarted(old, unit);
                restarted = true;
            }
            migrate_fields(&mut inst.fields, unit, old);
        };
        for (entity, inst) in self.instances.iter_mut() {
            if let Some(unit) = self.instance_units.get(entity).and_then(|name| self.units.get(name)) {
                follow(inst, unit);
            }
        }
        // Initialization / migration of the singleton `system`s
        self.system_instances.retain(|name, _| self.units.get(name).is_some_and(|unit| unit.is_system));
        for (name, unit) in self.units.iter().filter(|(_, unit)| unit.is_system) {
            match self.system_instances.get_mut(name) {
                Some(inst) => follow(inst, unit),
                None => {
                    self.system_instances.insert(name.clone(), TaskInstance::from_unit(unit));
                }
            }
        }
        if restarted {
            // The ticks before are places in the old code.
            self.history.clear();
            self.system_history.clear();
        }
    }

    /// The unit an entity runs: the named component, or with no name the
    /// first component of the script.
    pub fn resolve_unit(&self, script: &str, component: &str) -> Option<&Arc<CompiledUnit>> {
        if !component.is_empty() {
            return self.units.get(component);
        }
        self.units.get(self.components_of(script).first()?)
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

    /// The fields of the script of `entity` that others may read, in the order they are
    /// written. `None` if it has no script that runs.
    pub fn public_fields(&self, entity: Entity) -> Option<(&str, Vec<(&str, &Value)>)> {
        let instance = self.instances.get(&entity)?;
        let unit = self.units.get(self.instance_units.get(&entity)?)?;
        let fields = unit.fields.iter().filter(|field| !field.is_private);
        Some((&unit.name, fields.filter_map(|field| Some((field.name.as_str(), instance.fields.get(&field.name)?))).collect()))
    }

    /// Where the script itself does not run (on the machine of a player who joined): what
    /// its fields are where it does.
    pub fn follow_fields(&mut self, entity: Entity, component: &str, values: impl IntoIterator<Item = (String, Value)>) {
        let Some(unit) = self.units.get(component) else { return };
        if self.instance_units.get(&entity).is_none_or(|name| name != component) {
            self.instances.insert(entity, TaskInstance::from_unit(unit));
            self.instance_units.insert(entity, component.to_owned());
        }
        let Some(instance) = self.instances.get_mut(&entity) else { return };
        for (name, value) in values {
            if let Some(field) = instance.fields.get_mut(&name) {
                *field = value;
            }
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
        self.logged.clear();
        self.late_sends.clear();
        self.random_seed = new_random_seed();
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

/// Asks the game for its actors, if the scripts have to do with them. Returns whether they
/// are not the ones that the scripts were compiled with.
fn read_actors(world: &mut World) -> bool {
    let Some(TarsiaActors(hook)) = world.get_resource::<TarsiaActors>().cloned() else { return false };
    let Some(spawned) = world.resource::<TarsiaRuntime>().project.spawned() else { return false };
    let GameActors { actors, components } = hook.describe(world, &spawned);
    let schema = &mut world.resource_mut::<TarsiaRuntime>().schema;
    let text = |actors: &[ActorSchema]| serde_json::to_string(actors).ok();
    let changed = schema.actors_known != ActorsKnown::All || text(&schema.actors) != text(&actors);
    schema.actors = actors;
    schema.rust_components = components;
    schema.actors_known = ActorsKnown::All;
    changed
}

/// Compiles the scripts of a `Content/` folder, checked against the actors of the game.
pub fn load_scripts(world: &mut World, content_dir: &Path) -> Result<usize, Vec<String>> {
    world.resource_mut::<TarsiaRuntime>().read_content_dir(content_dir)?;
    read_actors(world);
    world.resource_mut::<TarsiaRuntime>().rebuild_project()
}

/// Compiles the scripts again with a new text for one of them (see [`load_scripts`]).
pub fn load_script(world: &mut World, path: &str, source: &str) -> Result<usize, Vec<String>> {
    world.resource_mut::<TarsiaRuntime>().project.add_or_update(path, source);
    read_actors(world);
    world.resource_mut::<TarsiaRuntime>().rebuild_project()
}

/// Some actors changed: compiles the scripts again if they spawn them. `None` if there was nothing to do.
pub fn actors_changed(world: &mut World) -> Option<Result<usize, Vec<String>>> {
    read_actors(world).then(|| world.resource_mut::<TarsiaRuntime>().rebuild_project())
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
            .add_systems(
                FixedUpdate,
                step_tarsia_scripts::<NoPhysics>.in_set(TarsiaSchedule::StepScripts).run_if(not(resource_exists::<PhysicsAnswers>)),
            )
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
            .and_then(|f| type_to_cvar_kind(&type_of_value(&f.default)))?;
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
        let Some(unit) = rt.units.get_mut(&self.owner).map(Arc::make_mut) else {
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
fn migrate_fields(fields: &mut HashMap<String, Value>, unit: &CompiledUnit, old: Option<&CompiledUnit>) {
    fields.retain(|name, _| unit.fields.iter().any(|field| field.name == *name));
    for field in &unit.fields {
        match fields.get_mut(&field.name) {
            Some(value) if old.and_then(|old| old.fields.iter().find(|old| old.name == field.name)).is_some_and(|old| old.default == *value) => {
                *value = field.default.clone();
            }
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
                    zero_is_no_limit: false,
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

    // Copied only for who reads them.
    if !world.resource::<TarsiaRuntime>().reads_cvars {
        let mut kept = world.resource_mut::<TarsiaCvarSnapshot>();
        if !kept.values.is_empty() {
            kept.values.clear();
        }
        return;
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

/// The world of a tick, read where it is: what the scripts write is applied only once they
/// have all run, so nothing has to be copied for them.
trait Surroundings {
    /// `None` if there is no such entity, [`NO_PLACE`] if it is nowhere.
    fn place(&self, entity: Entity) -> Option<Place>;
    fn name(&self, entity: Entity) -> Option<&str>;
    /// The entities that are somewhere.
    fn placed(&self) -> Vec<Entity>;
}

type Everything<'w, 's> = Query<'w, 's, (Entity, Option<&'static mut Transform>, Option<&'static Name>, Option<&'static TarsiaCollider>)>;

impl Surroundings for Everything<'_, '_> {
    fn place(&self, entity: Entity) -> Option<Place> {
        let (_, transform, ..) = self.get(entity).ok()?;
        Some(transform.map_or(NO_PLACE, |t| (t.translation.to_array(), t.rotation.to_array(), t.scale.to_array())))
    }

    fn name(&self, entity: Entity) -> Option<&str> {
        self.get(entity).ok()?.2.map(Name::as_str)
    }

    fn placed(&self) -> Vec<Entity> {
        self.iter().filter(|(_, transform, ..)| transform.is_some()).map(|(entity, ..)| entity).collect()
    }
}

/// The entities by name, brought up to date with what changed: a level has thousands of them,
/// and scripts look for a few.
#[derive(Default)]
struct Names {
    /// With some that are gone, or have another name by now: who looks checks.
    of: HashMap<String, EntityHashSet>,
    /// How many there were after the last cleaning, and how many came since.
    kept: usize,
    added: usize,
}

impl Names {
    fn update<'a>(&mut self, changed: impl Iterator<Item = (Entity, &'a Name)>, around: &dyn Surroundings) {
        for (entity, name) in changed {
            match self.of.get_mut(name.as_str()) {
                Some(entities) => self.added += usize::from(entities.insert(entity)),
                None => {
                    self.of.insert(name.as_str().to_owned(), EntityHashSet::from_iter([entity]));
                    self.added += 1;
                }
            }
        }
        if self.added > self.kept + 1024 {
            self.of.retain(|name, entities| {
                entities.retain(|entity| around.name(*entity) == Some(name));
                !entities.is_empty()
            });
            self.kept = self.of.values().map(|entities| entities.len()).sum();
            self.added = 0;
        }
    }
}

/// What the others see of an entity with a script.
struct Shown {
    /// The component, by name also when the entity leaves it to be the first one.
    component: String,
    /// The fields that other scripts read, as they were at the start of the tick.
    fields: Vec<(String, Value)>,
}

#[derive(Clone)]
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
    entity: Entity,
    what: Spawn,
    fields: Vec<(String, Value)>,
    /// The entity whose script asked for it, and the name of the component or system.
    by: (Entity, String),
}

/// Where an entity is: position, rotation and scale.
type Place = ([f32; 3], [f32; 4], [f32; 3]);

const NO_PLACE: Place = ([0.0; 3], [0.0, 0.0, 0.0, 1.0], [1.0; 3]);

/// What every script reads in a tick.
struct Scene<'a> {
    dt: f32,
    /// Seconds of game time, for `time()`.
    time: f32,
    around: &'a dyn Surroundings,
    names: &'a Names,
    /// Those that a player moves.
    players: &'a HashSet<Entity>,
    scripted: &'a HashMap<Entity, Shown>,
    cvars: &'a HashMap<String, Value>,
    raycast_any: &'a dyn Fn([f32; 3], [f32; 3], &[u64]) -> bool,
    natives: &'a HashMap<String, NativeHook>,
    external_nav: &'a HashSet<Entity>,
    external_nav_status: &'a HashMap<Entity, (bool, [f32; 3])>,
}

impl Scene<'_> {
    fn place(&self, entity: u64) -> Option<Place> {
        self.around.place(Entity::try_from_bits(entity)?)
    }

    /// What `find_single`, `count` and `with` ask for: a component of a script, the name of
    /// an entity, or `Player`.
    fn is_a(&self, entity: Entity, wanted: &str) -> bool {
        self.scripted.get(&entity).is_some_and(|shown| shown.component == wanted)
            || (wanted == "Player" && self.players.contains(&entity))
            || self.around.name(entity) == Some(wanted)
    }

    /// All those that [are](Self::is_a) `wanted`, always in the same order.
    fn all(&self, wanted: &str) -> Vec<Entity> {
        let scripted = self.scripted.iter().filter(|(_, shown)| shown.component == wanted).map(|(entity, _)| *entity);
        let mut found: Vec<Entity> = scripted.chain(self.named(wanted)).collect();
        if wanted == "Player" {
            found.extend(self.players.iter().filter(|player| self.around.place(**player).is_some()));
        }
        found.sort_unstable_by_key(|entity| entity.to_bits());
        found.dedup();
        found
    }

    fn named(&self, name: &str) -> impl Iterator<Item = Entity> {
        self.names.of.get(name).into_iter().flatten().copied().filter(move |entity| self.around.name(*entity) == Some(name))
    }
}

/// What the scripts of a tick ask of the world, applied once they have all run.
#[derive(Default)]
struct Outcome {
    sends: Vec<PendingSend>,
    asks: Vec<PendingAsk>,
    spawns: Vec<PendingSpawn>,
    despawns: Vec<u64>,
    nav: Vec<TarsiaNavIntent>,
    places: HashMap<Entity, Place>,
}

struct BevyHostBridge<'a> {
    entity: Entity,
    /// The component or the system that runs.
    unit: &'a str,
    scene: &'a Scene<'a>,
    new_entity: &'a mut dyn FnMut() -> Entity,
    random: u64,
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
    /// The host of the script of `entity`, which stands at `place`.
    fn new(
        (entity, unit): (Entity, &'a str),
        place: Place,
        scene: &'a Scene<'a>,
        random_seed: u64,
        new_entity: &'a mut dyn FnMut() -> Entity,
        next_ask_id: &'a mut u64,
    ) -> Self {
        Self {
            entity,
            unit,
            scene,
            new_entity,
            random: random_seed ^ entity.to_bits().rotate_left(32) ^ u64::from(scene.time.to_bits()),
            nav_intent: None,
            self_pos: place.0,
            self_rot: place.1,
            self_scale: place.2,
            self_dirty_transform: false,
            seq: 0,
            next_ask_id,
            sends: Vec::new(),
            asks: Vec::new(),
            spawns: Vec::new(),
            despawns: Vec::new(),
        }
    }

    fn finish(self, outcome: &mut Outcome) {
        if self.self_dirty_transform {
            outcome.places.insert(self.entity, (self.self_pos, self.self_rot, self.self_scale));
        }
        outcome.sends.extend(self.sends);
        outcome.asks.extend(self.asks);
        outcome.spawns.extend(self.spawns);
        outcome.despawns.extend(self.despawns);
        outcome.nav.extend(self.nav_intent);
    }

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
        self.scene
            .cvars
            .get(&name.to_ascii_lowercase())
            .cloned()
            .unwrap_or(Value::None)
    }

    fn physics_raycast_any(&mut self, from: [f32; 3], to: [f32; 3], ignore: &[u64]) -> bool {
        (self.scene.raycast_any)(from, to, ignore)
    }

    fn random(&mut self) -> u64 {
        // SplitMix64.
        self.random = self.random.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.random;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn nav_move_to(&mut self, _entity: u64, point: [f32; 3], speed: f32) -> bool {
        if self.scene.external_nav.contains(&self.entity) {
            let arrived = self.scene.external_nav_status.get(&self.entity).is_some_and(|(done, goal)| {
                *done && ((goal[0] - point[0]).powi(2)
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
        if self.scene.dt > 0.0 && speed > 0.0 {
            let step = (speed * self.scene.dt).min(dist);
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
        let Some(goal) = self.scene.place(target).map(|place| place.0) else {
            return;
        };
        let _ = self.nav_move_to(self.entity.to_bits(), goal, speed);
    }

    fn call_native(&mut self, name: &str, args: &[Value]) -> Value {
        match name {
            "fixed_dt" => Value::Float(self.scene.dt),
            "log" => {
                if let Some(first) = args.first() {
                    let who = self.scene.around.name(self.entity).map_or_else(|| format!("{}", self.entity), str::to_owned);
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
            "time" => Value::Float(self.scene.time),
            "Entity" => {
                let Some(Value::String(wanted)) = args.first() else { return Value::None };
                self.scene.named(wanted).map(|entity| entity.to_bits()).min().map_or(Value::None, Value::Entity)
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
                // Of several, always the same one.
                self.scene.all(target).first().map_or(Value::None, |found| Value::Entity(found.to_bits()))
            }
            "find_nearest" => {
                let Some(Value::String(target)) = args.first() else { return Value::None };
                let here = Vec3::from_array(self.self_pos);
                let far = |entity: &Entity| self.scene.around.place(*entity).map_or(f32::MAX, |place| Vec3::from_array(place.0).distance_squared(here));
                let others = self.scene.all(target).into_iter().filter(|entity| *entity != self.entity);
                let nearest = others.min_by(|a, b| far(a).total_cmp(&far(b)).then(a.to_bits().cmp(&b.to_bits())));
                nearest.map_or(Value::None, |entity| Value::Entity(entity.to_bits()))
            }
            "count" => {
                let target = match args.first() {
                    Some(Value::String(s)) => s.as_str(),
                    _ => return Value::Int(0),
                };
                Value::Int(self.scene.all(target).len() as i64)
            }
            _ => name
                .split_once('.')
                .and_then(|(namespace, _)| self.scene.natives.get(namespace))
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
        if component == "Transform" {
            let Some((position, rotation, scale)) = self.scene.place(entity) else { return Value::None };
            return match field {
                "position" => Value::Vec3(position),
                "rotation" => Value::Quat(rotation),
                "scale" => Value::Vec3(scale),
                _ => Value::None,
            };
        }
        let shown = Entity::try_from_bits(entity).and_then(|entity| self.scene.scripted.get(&entity));
        let Some(shown) = shown.filter(|shown| shown.component == component) else { return Value::None };
        shown.fields.iter().find(|(name, _)| name == field).map_or(Value::None, |(_, value)| value.clone())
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
        let scene = self.scene;
        // From the smallest group that is asked for, when one is.
        let first = with.iter().find(|term| *term != "Transform");
        let candidates = first.map_or_else(|| scene.around.placed(), |term| scene.all(term));
        let is = |entity: Entity, term: &String| term == "Transform" || scene.is_a(entity, term);
        let near = |entity: Entity| {
            within.is_none_or(|(radius, from)| {
                let place = scene.around.place(entity).unwrap_or(NO_PLACE).0;
                Vec3::from_array(place).distance_squared(Vec3::from_array(from)) <= radius * radius
            })
        };
        let mut out: Vec<u64> = candidates
            .into_iter()
            .filter(|entity| with.iter().all(|term| is(*entity, term)) && !without.iter().any(|term| is(*entity, term)) && near(*entity))
            .map(Entity::to_bits)
            .collect();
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

    fn emit_spawn(&mut self, what: Spawn, fields: Vec<(String, Value)>) -> u64 {
        let entity = (self.new_entity)();
        self.spawns.push(PendingSpawn { entity, what, fields, by: (self.entity, self.unit.to_owned()) });
        entity.to_bits()
    }

    fn emit_despawn(&mut self, entity: u64) {
        self.despawns.push(entity);
    }
}

/// Runs the scripts of a fixed step: each one with what the world was at its
/// start, then what they asked for is applied in a fixed order.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn step_tarsia_scripts<P: ScriptPhysics>(
    mut commands: Commands,
    time: Res<Time<Fixed>>,
    mut runtime: ResMut<TarsiaRuntime>,
    mut registry: ResMut<TarsiaRegistry>,
    cvar_snapshot: Res<TarsiaCvarSnapshot>,
    mut hooks: ResMut<TarsiaNativeHooks>,
    physics: StaticSystemParam<P::Param>,
    mut all_entities: Everything,
    scripts: Query<(Entity, &TarsiaScript)>,
    renamed: Query<(Entity, &Name), Changed<Name>>,
    mut names: Local<Names>,
    mut known: Local<Option<u64>>,
    mut warned: Local<(u64, HashSet<(Entity, String, String)>)>,
) {
    let dt = if time.delta_secs() > 0.0 {
        time.delta_secs()
    } else {
        time.timestep().as_secs_f32()
    };
    runtime.last_errors.clear();
    if known.replace(runtime.generation) != Some(runtime.generation) {
        *registry = runtime.registry.clone();
    }
    hooks.pending_nav.clear();
    names.update(renamed.iter(), &all_entities);
    // Scripts on the entities, or systems, which need none.
    let systems = runtime.units.iter().any(|(name, unit)| unit.is_system && !runtime.disabled_systems.contains(name));
    if !systems && !scripts.iter().any(|(_, script)| script.enabled) {
        runtime.instances.retain(|e, _| all_entities.contains(*e));
        runtime.instance_units.retain(|e, _| all_entities.contains(*e));
        return;
    }
    let runtime = &mut *runtime;
    runtime.instances.retain(|e, _| all_entities.contains(*e));
    runtime.instance_units.retain(|e, _| all_entities.contains(*e));
    if warned.0 != runtime.generation {
        *warned = (runtime.generation, HashSet::new());
    }

    // The scripts to run and their instances, in the order of the entities.
    let mut running: Vec<(Entity, Arc<CompiledUnit>)> = Vec::new();
    for (entity, script) in scripts.iter().filter(|(_, script)| script.enabled) {
        let Some(unit) = runtime.resolve_unit(&script.script, &script.component).cloned() else {
            if !runtime.units.is_empty() && warned.1.insert((entity, script.script.clone(), script.component.clone())) {
                let who = Surroundings::name(&all_entities, entity).map_or_else(|| format!("{entity}"), str::to_owned);
                warn!(target: "tarsia", "{}", missing_component_message(&who, &script.script, &script.component, runtime.components_of(&script.script)));
            }
            continue;
        };
        // Another component also when the first one of the script is no longer the same.
        if !runtime.instances.contains_key(&entity) || runtime.instance_units.get(&entity).is_some_and(|name| *name != unit.name) {
            let mut instance = TaskInstance::from_unit(&unit);
            for over in &script.overrides {
                if let Some(field) = unit.fields.iter().find(|field| field.name == over.name)
                    && let Some(parsed) = parse_field_value(&over.value, field)
                {
                    instance.fields.insert(over.name.clone(), parsed);
                }
            }
            // What `spawn` gave that has no text: an entity, a list.
            for (name, value) in runtime.given.remove(&entity).unwrap_or_default() {
                if let Some(current) = instance.fields.get_mut(&name) {
                    *current = value;
                }
            }
            runtime.instances.insert(entity, instance);
            runtime.instance_units.insert(entity, unit.name.clone());
        }
        running.push((entity, unit));
    }
    running.sort_by_key(|(entity, _)| entity.to_bits());

    // Phase 0: what the scripts show each other, as it is at the start of the tick.
    let shown = |(entity, unit): &(Entity, Arc<CompiledUnit>)| {
        let fields = runtime.read_fields.get(&unit.name).zip(runtime.instances.get(entity)).map(|(fields, instance)| {
            fields.iter().filter_map(|field| Some((field.clone(), instance.fields.get(field)?.clone()))).collect()
        });
        (*entity, Shown { component: unit.name.clone(), fields: fields.unwrap_or_default() })
    };
    let scripted: HashMap<Entity, Shown> = running.iter().map(shown).collect();

    // Only a world without physics needs them.
    let boxes = OnceCell::new();
    let boxes = || {
        boxes.get_or_init(|| {
            let boxed = |(entity, transform, _, collider): (Entity, Option<&Transform>, Option<&Name>, Option<&TarsiaCollider>)| {
                let center = transform.map_or([0.0; 3], |transform| transform.translation.to_array());
                Some((entity.to_bits(), center, collider?.half_extents.to_array()))
            };
            all_entities.iter().filter_map(boxed).collect::<Vec<_>>()
        })
    };
    let raycast_any = |from: [f32; 3], to: [f32; 3], ignore: &[u64]| {
        let entities: Vec<Entity> = ignore.iter().filter_map(|bits| Entity::try_from_bits(*bits)).collect();
        P::raycast_any(&physics, Vec3::from_array(from), Vec3::from_array(to), &entities).unwrap_or_else(|| {
            boxes().iter().any(|(entity, center, half)| !ignore.contains(entity) && segment_hits_aabb(from, to, *center, *half))
        })
    };
    let scene = Scene {
        dt,
        time: time.elapsed_secs(),
        around: &all_entities,
        names: &names,
        players: &hooks.players,
        scripted: &scripted,
        cvars: &cvar_snapshot.values,
        raycast_any: &raycast_any,
        natives: &hooks.natives,
        external_nav: &hooks.external_nav_entities,
        external_nav_status: &hooks.external_nav_status,
    };
    let mut new_entity = || commands.spawn_empty().id();
    let mut outcome = Outcome::default();

    // Phase 1: states and tasks. A script writes only its own entity.
    for (entity, unit) in &running {
        let place = scene.around.place(*entity).unwrap_or(NO_PLACE);
        let mut host = BevyHostBridge::new((*entity, &unit.name), place, &scene, runtime.random_seed, &mut new_entity, &mut runtime.next_ask_id);
        let Some(instance) = runtime.instances.get_mut(entity) else { continue };
        let result = advance(&runtime.vm, unit, instance, &mut host);
        host.finish(&mut outcome);
        if let Err(err) = result {
            warn!(entity = ?entity, script = %unit.script, "Tarsia VM error: {err}");
            instance.waiting_forever = true;
            runtime.last_errors.push((*entity, err.to_string()));
        }
    }

    // Phase 1b: the `system`s, one of each.
    let mut system_names: Vec<String> = runtime
        .units
        .iter()
        .filter(|(n, u)| u.is_system && !runtime.disabled_systems.contains(*n))
        .map(|(n, _)| n.clone())
        .collect();
    system_names.sort();
    for name in &system_names {
        let Some(unit) = runtime.units.get(name) else { continue };
        let instance = runtime.system_instances.entry(name.clone()).or_insert_with(|| TaskInstance::from_unit(unit));
        let mut host =
            BevyHostBridge::new((Entity::PLACEHOLDER, name), NO_PLACE, &scene, runtime.random_seed, &mut new_entity, &mut runtime.next_ask_id);
        let result = advance(&runtime.vm, unit, instance, &mut host);
        host.finish(&mut outcome);
        if let Err(err) = result {
            warn!(system = %name, "Tarsia VM error (`system`): {err}");
            runtime.last_errors.push((Entity::PLACEHOLDER, format!("{name}: {err}")));
        }
    }

    // Phase 2: events and requests, ordered by (sender, sequence number). What a
    // handler sends arrives at the next tick, so two scripts that answer each
    // other never hold a tick.
    let mut sends = std::mem::take(&mut runtime.late_sends);
    let mut asks = std::mem::take(&mut outcome.asks);
    outcome.sends.sort_by_key(|s| (s.sender, s.seq));
    sends.append(&mut outcome.sends);
    asks.sort_by_key(|a| (a.sender, a.seq));
    for send in sends {
        match send.target {
            Some(target) => {
                if let Some((entity, unit)) = running.iter().find(|(entity, _)| entity.to_bits() == target) {
                    deliver(Some(*entity), unit, &send.event, &send.args, runtime, &scene, &mut new_entity, &mut outcome);
                }
            }
            None => {
                for (entity, unit) in &running {
                    deliver(Some(*entity), unit, &send.event, &send.args, runtime, &scene, &mut new_entity, &mut outcome);
                }
                for name in &system_names {
                    if let Some(unit) = runtime.units.get(name).cloned() {
                        deliver(None, &unit, &send.event, &send.args, runtime, &scene, &mut new_entity, &mut outcome);
                    }
                }
            }
        }
    }
    for ask in asks {
        let answer = running
            .iter()
            .find(|(entity, _)| entity.to_bits() == ask.target)
            .and_then(|(entity, unit)| deliver(Some(*entity), unit, &ask.request, &ask.args, runtime, &scene, &mut new_entity, &mut outcome))
            .unwrap_or(Value::None);
        let sender = Entity::try_from_bits(ask.sender);
        if let Some(instance) = sender.and_then(|sender| runtime.instances.get_mut(&sender)) {
            instance.ask_responses.insert(ask.ask_id, answer);
        }
    }
    outcome.sends.sort_by_key(|s| (s.sender, s.seq));
    runtime.late_sends = std::mem::take(&mut outcome.sends);

    hooks.pending_nav.extend(outcome.nav);
    for (entity, (pos, rot, scale)) in outcome.places {
        if let Ok((_, Some(mut transform), _, _)) = all_entities.get_mut(entity) {
            transform.translation = Vec3::from_array(pos);
            transform.rotation = Quat::from_array(rot);
            transform.scale = Vec3::from_array(scale);
        }
    }

    if !outcome.spawns.is_empty() {
        let spawns = outcome.spawns;
        commands.queue(move |world: &mut World| spawns.into_iter().for_each(|spawn| apply_spawn(world, spawn)));
    }

    for bits in outcome.despawns {
        if let Some(entity) = Entity::try_from_bits(bits) {
            commands.entity(entity).try_despawn();
        }
    }

    // Snapshot for Time-Travel (controlled by `tarsia.time_travel` and `tarsia.time_travel_ticks`)
    if runtime.time_travel_enabled && runtime.max_history_ticks > 0 {
        while runtime.history.len() >= runtime.max_history_ticks {
            runtime.history.pop_front();
        }
        while runtime.system_history.len() >= runtime.max_history_ticks {
            runtime.system_history.pop_front();
        }
        runtime.history.push_back(runtime.instances.clone());
        runtime.system_history.push_back(runtime.system_instances.clone());
    }
}

/// Fills the entity of a `spawn`. The instance of an actor is whole at the end of the step,
/// and its script runs in the next one.
fn apply_spawn(world: &mut World, spawn: PendingSpawn) {
    let (entity, by) = (spawn.entity, spawn.by);
    let actors = world.get_resource::<TarsiaActors>().cloned();
    let done = match spawn.what {
        Spawn::Actor(actor) => {
            let done = match &actors {
                _ if actor.is_empty() => Err("no actor is chosen".to_owned()),
                Some(TarsiaActors(hook)) => hook.spawn(world, entity, &actor, spawn.fields),
                None => Err("this game has no actors".to_owned()),
            };
            if done.is_err() {
                world.resource_mut::<TarsiaRuntime>().given.remove(&entity);
                world.despawn(entity);
            }
            let what = if actor.is_empty() { "spawn (…)".to_owned() } else { format!("spawn {actor}") };
            done.unwrap_or_else(|err| vec![err]).into_iter().map(|err| format!("`{what}`: {err}")).collect()
        }
        Spawn::Component(component) => spawn_script(world, entity, Some(component), spawn.fields, actors),
        Spawn::Components => spawn_script(world, entity, None, spawn.fields, actors),
    };
    for err in done {
        let err = format!("{}: {err}", by.1);
        let mut runtime = world.resource_mut::<TarsiaRuntime>();
        if runtime.logged.insert(err.clone()) {
            error!(target: "tarsia", "{err}");
        }
        runtime.last_errors.push((by.0, err));
    }
}

/// An entity made of components: the one written in Tarsia that `spawn` names, or the
/// ones listed between the braces. Returns what is wrong.
fn spawn_script(world: &mut World, entity: Entity, named: Option<String>, fields: Vec<(String, Value)>, actors: Option<TarsiaActors>) -> Vec<String> {
    let mut problems = Vec::new();
    let runtime = world.resource_mut::<TarsiaRuntime>().into_inner();
    let is_script = |name: &str| runtime.units.get(name).is_some_and(|unit| !unit.is_system);
    let is_named = named.is_some();
    let mut script_name = named;
    let mut transform = Transform::default();
    let mut overrides = Vec::new();
    let mut given = Vec::new();
    // The Rust components, in the order they are written.
    let mut rust: Vec<(String, Vec<(String, Value)>)> = Vec::new();
    for (path, value) in fields {
        // `Transform.position`, `Spark.life`, or a field of what is spawned.
        let (component, field) = match path.split_once('.') {
            Some((component, field)) => (Some(component), field),
            None => (None, path.as_str()),
        };
        match (component.unwrap_or("Transform"), field, &value) {
            ("Transform", "position", Value::Vec3(p)) => transform.translation = Vec3::from_array(*p),
            ("Transform", "rotation", Value::Quat(q)) => transform.rotation = Quat::from_array(*q),
            ("Transform", "scale", Value::Vec3(s)) => transform.scale = Vec3::from_array(*s),
            ("Transform", "Transform", _) => {}
            // The component by its name alone, before its fields.
            _ if component.is_none() && !is_named => {
                if is_script(field) {
                    script_name = Some(field.to_owned());
                } else {
                    rust.push((field.to_owned(), Vec::new()));
                }
            }
            (component, field, _) if component != "Transform" && !is_script(component) => {
                let place = rust.iter().position(|(name, _)| name == component).unwrap_or_else(|| {
                    rust.push((component.to_owned(), Vec::new()));
                    rust.len() - 1
                });
                rust[place].1.push((field.to_owned(), value));
            }
            _ => match field_value_text(&value) {
                Some(text) => overrides.push(TarsiaFieldOverride { name: field.to_owned(), value: text }),
                None => given.push((field.to_owned(), value)),
            },
        }
    }
    let script = script_name.as_ref().filter(|name| is_script(name)).map(|component| TarsiaScript {
        script: runtime.unit_scripts.get(component).cloned().unwrap_or_default(),
        component: component.clone(),
        enabled: true,
        overrides,
    });
    if !given.is_empty() {
        runtime.given.insert(entity, given);
    }
    let Ok(mut target) = world.get_entity_mut(entity) else { return problems };
    match (script, script_name) {
        (Some(script), Some(name)) => target.insert((transform, Name::new(name), script)),
        _ => target.insert(transform),
    };
    for (component, fields) in rust {
        let done = match &actors {
            Some(TarsiaActors(hook)) => hook.insert(world, entity, &component, fields),
            None => Err(format!("there is no component `{component}`")),
        };
        problems.extend(done.err().map(|err| format!("`spawn`: {err}")));
    }
    problems
}

/// One tick of a script: its state, then its `on tick`.
fn advance(vm: &Vm, unit: &CompiledUnit, instance: &mut TaskInstance, host: &mut BevyHostBridge) -> Result<(), crate::vm::VmError> {
    let dt = host.scene.dt;
    if !unit.states.is_empty() {
        vm.step_tick(unit, instance, dt, host)?;
    }
    if let Some(&tick) = unit.handlers.get("tick") {
        vm.invoke_handler(unit, instance, tick, &[Value::Float(dt)], host)?;
    }
    Ok(())
}

/// Runs the handler of an event or of a request on the script of `target`, or
/// with no target on a `system`; `None` if the script does not listen to it.
#[allow(clippy::too_many_arguments)]
fn deliver(
    target: Option<Entity>,
    unit: &CompiledUnit,
    event: &str,
    args: &[Value],
    runtime: &mut TarsiaRuntime,
    scene: &Scene,
    new_entity: &mut dyn FnMut() -> Entity,
    outcome: &mut Outcome,
) -> Option<Value> {
    let &entry = unit.handlers.get(event)?;
    let entity = target.unwrap_or(Entity::PLACEHOLDER);
    // Where its own state has just put it, if it did.
    let place = outcome.places.get(&entity).copied().unwrap_or_else(|| scene.around.place(entity).unwrap_or(NO_PLACE));
    let instance = match target {
        Some(entity) => runtime.instances.get_mut(&entity)?,
        None => runtime.system_instances.get_mut(&unit.name)?,
    };
    let mut host = BevyHostBridge::new((entity, &unit.name), place, scene, runtime.random_seed, new_entity, &mut runtime.next_ask_id);
    let result = runtime.vm.invoke_handler(unit, instance, entry, args, &mut host);
    host.finish(outcome);
    match result {
        Ok(value) => Some(value),
        Err(err) => {
            warn!(entity = ?entity, script = %unit.script, "Tarsia VM error in `on {event}`: {err}");
            runtime.last_errors.push((entity, format!("on {event}: {err}")));
            None
        }
    }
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

/// The value of a field written in `text`; an empty one is no actor.
pub fn parse_field_value(text: &str, field: &CompiledField) -> Option<Value> {
    if !field.is_actor() {
        return parse_override_value(text, &field.default);
    }
    let actor = parse_override_value(text, &Value::String(String::new()))?;
    Some(if actor == Value::String(String::new()) { field.default.clone() } else { actor })
}

/// The text that [`parse_field_value`] reads back; `None` for the values without one.
pub fn field_value_text(value: &Value) -> Option<String> {
    Some(format_value_override(value)).filter(|text| !text.is_empty() || matches!(value, Value::String(_)))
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
        IntoSystem::into_system(step_tarsia_scripts::<NoPhysics>).initialize(&mut world);
    }
}
