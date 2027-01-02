//! Integration of Tarsia (`.ox`) in `oxide_runtime`: registers `TarsiaPlugin`,
//! automatically loads the scripts from `Content/` at startup and exposes the BRP methods
//! `oxide.tarsia.reload`, `oxide.tarsia.rewind` and `oxide.tarsia.inspect`.

use std::collections::HashSet;

use bevy::prelude::*;
use bevy::remote::BrpResult;
use oxide_remote::{OxideRemotePlugin, internal_error};
use oxide_tarsia::bevy_runtime::{
    TarsiaActors, TarsiaFieldOverride, TarsiaNativeHooks, TarsiaPlugin, TarsiaRegistry,
    TarsiaRuntime, TarsiaSchedule, TarsiaScript, actors_changed, load_script, load_scripts,
    parse_field_value,
};
use serde_json::{Value, json};

use crate::assets::ProjectAssets;

pub(crate) fn register(plugin: OxideRemotePlugin) -> OxideRemotePlugin {
    plugin
        .with_method("oxide.tarsia.reload", reload_method)
        .with_method("oxide.tarsia.rewind", rewind_method)
        .with_method("oxide.tarsia.inspect", inspect_method)
        .with_method("oxide.tarsia.set_field", set_field_method)
        .with_method(oxide_protocol::editing::methods::TARSIA_FIELDS, fields_method)
}

pub(crate) struct TarsiaGluePlugin;

impl Plugin for TarsiaGluePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<natives::NativeRequests>()
            .init_resource::<ToldCalls>()
            .add_systems(PreUpdate, natives::publish_runtime_natives)
            .add_systems(Update, natives::apply_native_requests);
        #[cfg(feature = "gameplay")]
        app.add_systems(PreUpdate, natives::publish_ai_natives);
        #[cfg(feature = "physics")]
        oxide_tarsia::bevy_runtime::answer_physics_with::<EnginePhysics>(app);
        app.insert_resource(TarsiaActors(std::sync::Arc::new(crate::tarsia_actors::EngineActors)));
        app.add_plugins(TarsiaPlugin)
            .add_systems(Startup, autoload_scripts)
            .add_systems(
                FixedUpdate,
                prepare_runtime_hooks
                    .after(TarsiaSchedule::PrepareCvars)
                    .before(TarsiaSchedule::StepScripts),
            )
            .add_systems(
                FixedUpdate,
                apply_changed_overrides.before(TarsiaSchedule::StepScripts),
            )
            .add_systems(
                FixedUpdate,
                apply_nav_intents
                    .after(TarsiaSchedule::StepScripts)
                    .before(TarsiaSchedule::SyncColumns),
            );
    }
}

/// What scripts called that happens on the machine of every player (`camera.*`,
/// `controls.*`, `music.*`), until the match tells the others.
#[derive(Resource, Clone, Default)]
pub(crate) struct ToldCalls(std::sync::Arc<std::sync::Mutex<Vec<(String, Vec<oxide_tarsia::vm::Value>)>>>);

impl ToldCalls {
    #[cfg(feature = "net")]
    pub(crate) fn take(&self) -> Vec<(String, Vec<oxide_tarsia::vm::Value>)> {
        self.0.lock().map(|mut calls| std::mem::take(&mut *calls)).unwrap_or_default()
    }

    /// `hook`, whose calls are for everybody.
    #[allow(dead_code)]
    fn telling(&self, hook: oxide_tarsia::bevy_runtime::NativeHook) -> oxide_tarsia::bevy_runtime::NativeHook {
        if !cfg!(feature = "net") {
            return hook;
        }
        let told = self.clone();
        std::sync::Arc::new(move |name: &str, args: &[oxide_tarsia::vm::Value]| {
            let answer = hook(name, args)?;
            if let Ok(mut calls) = told.0.lock() {
                calls.push((name.to_owned(), args.to_vec()));
            }
            Some(answer)
        })
    }
}

/// `Physics.*` of the scripts, answered by the physics engine: every shape as it
/// is, turned boxes, imported models and terrain included.
#[cfg(feature = "physics")]
pub struct EnginePhysics;

#[cfg(feature = "physics")]
impl oxide_tarsia::bevy_runtime::ScriptPhysics for EnginePhysics {
    type Param = oxide_physics::query::PhysicsQuery<'static, 'static>;

    fn raycast_any(
        physics: &bevy::ecs::system::SystemParamItem<Self::Param>,
        from: Vec3,
        to: Vec3,
        ignore: &[Entity],
    ) -> Option<bool> {
        let filter = oxide_physics::query::QueryFilter::excluding(ignore.iter().copied()).without_sensors();
        let hit = Dir3::new(to - from).ok().and_then(|direction| physics.raycast(from, direction, from.distance(to), &filter));
        Some(hit.is_some())
    }
}

fn prepare_runtime_hooks(
    mut hooks: ResMut<TarsiaNativeHooks>,
    #[cfg(feature = "gameplay")] nav_entities: Query<(Entity, Option<&oxide_gameplay::nav::NavPath>), With<oxide_gameplay::nav::NavAgent>>,
    #[cfg(feature = "gameplay")] pawns: Query<Entity, With<oxide_gameplay::player::ControlledBy>>,
) {
    let mut ext_nav = HashSet::new();
    let mut ext_status = std::collections::HashMap::new();
    #[cfg(feature = "gameplay")]
    for (e, path) in &nav_entities {
        ext_nav.insert(e);
        if let Some(p) = path {
            let done = matches!(
                p.status,
                oxide_gameplay::nav::NavPathStatus::Arrived
                    | oxide_gameplay::nav::NavPathStatus::Unreachable
            );
            ext_status.insert(e, (done, p.goal.to_array()));
        }
    }
    hooks.external_nav_entities = ext_nav;
    hooks.external_nav_status = ext_status;
    #[cfg(feature = "gameplay")]
    {
        hooks.players = pawns.iter().collect();
    }
}

/// Overrides edited after the instance started (Details, undo, a drag in
/// progress) reach the running script: changed ones are parsed into the
/// field, removed ones put the script's default back.
fn apply_changed_overrides(
    scripts: Query<(Entity, Ref<TarsiaScript>)>,
    mut runtime: ResMut<TarsiaRuntime>,
    mut applied: Local<std::collections::HashMap<Entity, Vec<TarsiaFieldOverride>>>,
) {
    for (entity, script) in &scripts {
        let previous = applied.get(&entity);
        if !script.is_changed() && previous.is_some() {
            continue;
        }
        let previous = previous.cloned().unwrap_or_default();
        if previous == script.overrides {
            applied.insert(entity, script.overrides.clone());
            continue;
        }
        let fields = runtime.resolve_unit(&script.script, &script.component).map(|unit| unit.fields.clone()).unwrap_or_default();
        if let Some(instance) = runtime.instances.get_mut(&entity) {
            for old in previous.iter().filter(|old| !script.overrides.iter().any(|new| new.name == old.name)) {
                if let (Some(current), Some(field)) = (instance.fields.get_mut(&old.name), fields.iter().find(|field| field.name == old.name)) {
                    *current = field.default.clone();
                }
            }
            for new in script.overrides.iter().filter(|new| !previous.contains(new)) {
                if let (Some(current), Some(field)) = (instance.fields.get_mut(&new.name), fields.iter().find(|field| field.name == new.name))
                    && let Some(parsed) = parse_field_value(&new.value, field)
                {
                    *current = parsed;
                }
            }
        }
        applied.insert(entity, script.overrides.clone());
    }
    let alive: std::collections::HashSet<Entity> = scripts.iter().map(|(entity, _)| entity).collect();
    applied.retain(|entity, _| alive.contains(entity));
}

/// The editable fields of an entity's script, for the Details panel: public
/// fields in declaration order, with type, doc comment, `@unit`, `@range`,
/// the script's default and the value now.
fn fields_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let entity_bits = params
        .as_ref()
        .and_then(|params| params.get("entity"))
        .and_then(Value::as_u64)
        .ok_or_else(|| internal_error("missing `entity`"))?;
    let entity = Entity::try_from_bits(entity_bits)
        .filter(|entity| world.get_entity(*entity).is_ok())
        .ok_or_else(|| internal_error(format!("no entity {entity_bits}")))?;
    let script = world.get::<TarsiaScript>(entity).cloned().ok_or_else(|| internal_error("the entity has no TarsiaScript"))?;
    let runtime = world.resource::<TarsiaRuntime>();
    let Some(unit) = runtime.resolve_unit(&script.script, &script.component) else {
        return Ok(json!({ "script": script.script, "component": Value::Null, "fields": [] }));
    };
    let current = runtime.instances.get(&entity);
    let fields: Vec<Value> = unit
        .fields
        .iter()
        .filter(|field| !field.is_private)
        .map(|field| {
            let value = current.and_then(|instance| instance.fields.get(&field.name)).unwrap_or(&field.default);
            json!({
                "name": field.name,
                "kind": if field.is_actor() { "actor" } else { value_kind(&field.default) },
                "doc": field.doc,
                "unit": field.unit,
                "range": field.range.map(|(min, max)| [min, max]),
                "default": value_text(&field.default),
                "value": value_text(value),
                "overridden": script.overrides.iter().any(|over| over.name == field.name),
            })
        })
        .collect();
    Ok(json!({ "script": script.script, "component": unit.name, "fields": fields }))
}

/// The kind of a field for the editor: the controls it gets.
fn value_kind(value: &oxide_tarsia::vm::Value) -> &'static str {
    use oxide_tarsia::vm::Value as V;
    match value {
        V::Bool(_) => "bool",
        V::Int(_) => "int",
        V::Float(_) => "float",
        V::Duration(_) => "duration",
        V::Angle(_) => "angle",
        V::String(_) => "string",
        V::Vec3(_) => "vec3",
        V::Color(_) => "color",
        _ => "other",
    }
}

/// A value as the text an override holds (`parse_override_value` reads it back).
fn value_text(value: &oxide_tarsia::vm::Value) -> String {
    use oxide_tarsia::vm::Value as V;
    let number = |value: f32| {
        let text = format!("{value:.4}");
        let text = text.trim_end_matches('0').trim_end_matches('.');
        if text.is_empty() || text == "-" { "0".to_owned() } else { text.to_owned() }
    };
    match value {
        V::Bool(on) => on.to_string(),
        V::Int(value) => value.to_string(),
        V::Float(value) | V::Duration(value) | V::Angle(value) => number(*value),
        V::String(text) => text.clone(),
        V::Vec3([x, y, z]) => format!("{}, {}, {}", number(*x), number(*y), number(*z)),
        V::Color([r, g, b, a]) => format!("{}, {}, {}, {}", number(*r), number(*g), number(*b), number(*a)),
        V::None | V::Void => "none".to_owned(),
        V::List(items) => format!("[{} items]", items.len()),
        other => format!("{other:?}"),
    }
}

fn apply_nav_intents(
    mut hooks: ResMut<TarsiaNativeHooks>,
    #[cfg(feature = "gameplay")] mut agents: Query<&mut oxide_gameplay::nav::NavAgent>,
) {
    #[cfg(feature = "gameplay")]
    for intent in hooks.pending_nav.drain(..) {
        if let Ok(mut agent) = agents.get_mut(intent.entity) {
            agent.speed = intent.speed;
            agent.destination = if intent.arrived {
                None
            } else {
                Some(intent.destination)
            };
        }
    }
    #[cfg(not(feature = "gameplay"))]
    hooks.pending_nav.clear();
}

fn autoload_scripts(world: &mut World) {
    let Some(assets) = world.get_resource::<ProjectAssets>().cloned() else { return };
    if let Some(content_dir) = assets.content_dir() {
        match load_scripts(world, content_dir) {
            Ok(n) if n > 0 => info!("Tarsia: loaded {n} components and systems from {}", content_dir.display()),
            Ok(_) => {}
            Err(errs) => warn!("Tarsia: the scripts did not load: {}", errs.join("; ")),
        }
    } else if assets.contains("tarsia.oxbc") {
        match assets.read("tarsia.oxbc") {
            Ok(bytes) => match world.resource_mut::<TarsiaRuntime>().load_oxbc_bytes(&bytes) {
                Ok(n) if n > 0 => info!("Tarsia: loaded {n} components and systems from tarsia.oxbc"),
                Ok(_) => {}
                Err(err) => warn!("Tarsia: tarsia.oxbc did not load: {err}"),
            },
            Err(err) => warn!("Tarsia: cannot read tarsia.oxbc: {err}"),
        }
    }
}

/// Reloads the scripts when the editor's import says they changed: it rebuilds
/// `tarsia.oxbc` whenever a `.ox` file in `Content/` changes, whoever saved it.
/// Fields the entities changed while playing keep their values.
pub(crate) fn reload_changed_scripts(world: &mut World, paths: &[String]) -> bool {
    if !paths.iter().any(|path| path == "tarsia.oxbc" || path.ends_with(".ox")) {
        return false;
    }
    let Some(assets) = world.get_resource::<ProjectAssets>().cloned() else { return false };
    if !world.contains_resource::<TarsiaRuntime>() {
        return false;
    }
    let result = match assets.content_dir() {
        Some(content_dir) => load_scripts(world, content_dir).map_err(|errs| errs.join("; ")),
        None => assets
            .read("tarsia.oxbc")
            .map_err(|err| err.to_string())
            .and_then(|bytes| world.resource_mut::<TarsiaRuntime>().load_oxbc_bytes(&bytes)),
    };
    match result {
        Ok(n) => info!("Tarsia: reloaded {n} components and systems"),
        Err(err) => warn!("Tarsia: the scripts did not reload: {err}"),
    }
    true
}

/// Some actors changed: the scripts that spawn them are checked and compiled again.
pub(crate) fn follow_actors(world: &mut World) {
    if !world.contains_resource::<TarsiaRuntime>() {
        return;
    }
    if let Some(Err(errs)) = actors_changed(world) {
        warn!("Tarsia: after a change of an actor the scripts did not reload: {}", errs.join("; "));
    }
}

fn reload_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let params = params.ok_or_else(|| internal_error("missing parameters {script, source}"))?;
    let script = params
        .get("script")
        .and_then(Value::as_str)
        .ok_or_else(|| internal_error("missing `script`"))?
        .to_string();
    let source = params
        .get("source")
        .and_then(Value::as_str)
        .ok_or_else(|| internal_error("missing `source`"))?
        .to_string();

    match load_script(world, &script, &source) {
        Ok(units) => Ok(json!({ "ok": true, "units": units, "script": script })),
        Err(errors) => Err(internal_error(format!(
            "{script} does not compile: {}",
            errors.join("; ")
        ))),
    }
}

fn rewind_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let ticks = params
        .as_ref()
        .and_then(|p| p.get("ticks"))
        .and_then(Value::as_u64)
        .unwrap_or(1) as usize;
    let mut runtime = world.resource_mut::<TarsiaRuntime>();
    let ok = runtime.rewind(ticks);
    Ok(json!({ "ok": ok, "ticks": ticks }))
}

fn inspect_method(_: In<Option<Value>>, world: &mut World) -> BrpResult {
    let runtime = world.resource::<TarsiaRuntime>();
    let registry = world.resource::<TarsiaRegistry>();

    let instances: Vec<Value> = runtime
        .instances
        .iter()
        .map(|(entity, inst)| {
            json!({
                "entity": entity.to_bits(),
                "state_id": inst.state_id,
                "pc": inst.pc,
                "wait_remaining": inst.wait_remaining,
                "waiting_forever": inst.waiting_forever,
                "fields": inst.fields,
            })
        })
        .collect();

    let errors: Vec<Value> = runtime
        .last_errors
        .iter()
        .map(|(e, msg)| json!({ "entity": e.to_bits(), "error": msg }))
        .collect();

    Ok(json!({
        "units": runtime.units.keys().cloned().collect::<Vec<_>>(),
        "dynamic_components": runtime.dynamic_components.keys().cloned().collect::<Vec<_>>(),
        "history_ticks": runtime.history.len(),
        "instances": instances,
        "errors": errors,
        "registry": registry,
    }))
}

fn set_field_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let params = params.ok_or_else(|| internal_error("missing parameters {entity, field, value}"))?;
    let entity_bits = params
        .get("entity")
        .and_then(Value::as_u64)
        .ok_or_else(|| internal_error("missing `entity`"))?;
    let field_name = params
        .get("field")
        .and_then(Value::as_str)
        .ok_or_else(|| internal_error("missing `field`"))?
        .to_string();
    let value_str = params
        .get("value")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| params.get("value").map(|v| v.to_string()))
        .ok_or_else(|| internal_error("missing `value`"))?;

    let entity = Entity::try_from_bits(entity_bits)
        .filter(|e| world.get_entity(*e).is_ok())
        .ok_or_else(|| internal_error(format!("no entity {entity_bits}")))?;

    if let Some(mut script) = world.get_mut::<TarsiaScript>(entity) {
        if let Some(ov) = script.overrides.iter_mut().find(|o| o.name == field_name) {
            ov.value = value_str.clone();
        } else {
            script.overrides.push(TarsiaFieldOverride {
                name: field_name.clone(),
                value: value_str.clone(),
            });
        }
    }

    let mut applied_runtime = false;
    let mut rt = world.resource_mut::<TarsiaRuntime>();
    let unit = rt.instance_units.get(&entity).and_then(|name| rt.units.get(name));
    let field = unit.and_then(|unit| unit.fields.iter().find(|field| field.name == field_name)).cloned();
    if let Some(parsed) = field.and_then(|field| parse_field_value(&value_str, &field))
        && let Some(cur) = rt.instances.get_mut(&entity).and_then(|inst| inst.fields.get_mut(&field_name))
    {
        *cur = parsed;
        applied_runtime = true;
    }

    Ok(json!({
        "ok": true,
        "entity": entity_bits,
        "field": field_name,
        "value": value_str,
        "applied_runtime": applied_runtime,
    }))
}

/// Natives of the Live namespaces for states and handlers (`docs/live.md`):
/// `audio.*` and `clock.*` read this frame's values, `music.*` and
/// `level.*` ask for changes (applied in `Update`). `midi.*` and `osc.*`
/// come from `oxide_live`.
mod natives {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    use bevy::prelude::*;
    use oxide_protocol::live::Quantize;
    use oxide_tarsia::bevy_runtime::{NativeHook, TarsiaNativeHooks};
    use oxide_tarsia::vm::Value;

    use crate::level::LevelRequests;

    pub(super) enum NativeRequest {
        #[cfg(feature = "audio")]
        Music(oxide_protocol::live::MusicPlay),
        #[cfg(feature = "audio")]
        MusicStop(f32),
        Level(String, Quantize),
        #[cfg(feature = "gameplay")]
        Camera(oxide_gameplay::cameraman::CameramanCommand),
        #[cfg(feature = "gameplay")]
        View(oxide_gameplay::view::ViewCommand),
        #[cfg(feature = "gameplay")]
        Rail(oxide_gameplay::camera_rail::CameraRailCommand),
        #[cfg(feature = "gameplay")]
        PlayerControls(bool),
        #[cfg(feature = "gameplay")]
        ShowMouse(bool),
        #[cfg(feature = "gameplay")]
        Noise(oxide_gameplay::ai::AiNoise),
        #[cfg(feature = "gameplay")]
        Ask(Entity, oxide_gameplay::ai::QueryAsk),
        #[cfg(feature = "physics")]
        Place(Entity, Vec3, Option<Quat>),
    }

    #[derive(Resource, Clone, Default)]
    pub(super) struct NativeRequests(Arc<Mutex<Vec<NativeRequest>>>);

    impl NativeRequests {
        fn push(&self, request: NativeRequest) {
            if let Ok(mut queue) = self.0.lock() {
                queue.push(request);
            }
        }
    }

    fn text(args: &[Value], i: usize) -> Option<String> {
        match args.get(i) {
            Some(Value::String(text)) => Some(text.clone()),
            _ => None,
        }
    }

    fn number(args: &[Value], i: usize) -> Option<f32> {
        args.get(i).filter(|v| v.is_some()).map(Value::as_f32)
    }

    fn quantize(args: &[Value], i: usize) -> Quantize {
        match text(args, i).as_deref() {
            Some("next_beat") => Quantize::NextBeat,
            Some("next_bar") => Quantize::NextBar,
            Some("end") => Quantize::End,
            _ => Quantize::Now,
        }
    }

    pub(super) fn publish_runtime_natives(
        requests: Res<NativeRequests>,
        told: Res<super::ToldCalls>,
        hooks: Option<ResMut<TarsiaNativeHooks>>,
        #[cfg(feature = "render")] compilation: Option<Res<oxide_render::shader_preparation::ShaderCompilation>>,
        #[cfg(feature = "audio")] analysis: Option<Res<oxide_audio::AudioAnalysis>>,
        #[cfg(feature = "audio")] clock: Option<Res<oxide_audio::MusicClock>>,
        #[cfg(feature = "audio")] structure: Option<Res<oxide_audio::MusicStructure>>,
    ) {
        let Some(mut hooks) = hooks else { return };
        let level: NativeHook = {
            let requests = requests.clone();
            Arc::new(move |name: &str, args: &[Value]| match name {
                "level.open" => {
                    if let Some(path) = text(args, 0) {
                        requests.push(NativeRequest::Level(path, quantize(args, 1)));
                    }
                    Some(Value::Void)
                }
                _ => None,
            })
        };
        hooks.natives.insert("level".into(), level);
        #[cfg(feature = "physics")]
        hooks.natives.insert("Physics".into(), physics_hook(&requests));
        #[cfg(feature = "render")]
        if let Some(compilation) = compilation.filter(|compilation| compilation.is_changed() || !hooks.natives.contains_key("shaders")) {
            hooks.natives.insert("shaders".into(), shaders_hook(&compilation));
        }
        #[cfg(feature = "gameplay")]
        hooks.natives.insert("camera".into(), told.telling(camera_hook(&requests)));
        #[cfg(feature = "gameplay")]
        hooks.natives.insert("controls".into(), told.telling(controls_hook(&requests)));
        #[cfg(feature = "audio")]
        {
            let music: NativeHook = {
                let requests = requests.clone();
                Arc::new(move |name: &str, args: &[Value]| {
                    let play = |fade: f32, at: Quantize, bpm: Option<f32>| {
                        if let Some(path) = text(args, 0) {
                            requests.push(NativeRequest::Music(oxide_protocol::live::MusicPlay {
                                path,
                                fade,
                                at,
                                bpm: bpm.filter(|b| *b > 0.0).map(f64::from),
                                looping: true,
                                volume_db: 0.0,
                            }));
                        }
                    };
                    match name {
                        "music.play" => play(number(args, 1).unwrap_or(0.0), Quantize::Now, number(args, 2)),
                        "music.crossfade" => play(number(args, 1).unwrap_or(2.0), Quantize::Now, number(args, 2)),
                        "music.queue" => play(0.0, quantize(args, 1), number(args, 2)),
                        "music.stop" => requests.push(NativeRequest::MusicStop(number(args, 0).unwrap_or(0.0))),
                        _ => return None,
                    }
                    Some(Value::Void)
                })
            };
            hooks.natives.insert("music".into(), told.telling(music));
            if let Some(analysis) = analysis {
                let buses = Arc::new(analysis.buses.clone());
                let bpm = analysis.bpm;
                let audio: NativeHook = Arc::new(move |name: &str, args: &[Value]| {
                    let bus_name = text(args, 0).unwrap_or_else(|| "Master".to_owned());
                    let bus = buses.iter().find(|b| b.bus.eq_ignore_ascii_case(&bus_name));
                    let band = text(args, 1).and_then(|b| oxide_audio::Band::parse(&b));
                    let flag = |on: bool| if on { 1.0 } else { 0.0 };
                    Some(Value::Float(match name {
                        "audio.bus" | "audio.level" | "audio.rms" => bus.map_or(0.0, |b| b.rms),
                        "audio.peak" => bus.map_or(0.0, |b| b.peak),
                        "audio.band" => bus.map_or(0.0, |b| match band {
                            Some(oxide_audio::Band::Low) | None => b.low,
                            Some(oxide_audio::Band::Mid) => b.mid,
                            Some(oxide_audio::Band::High) => b.high,
                        }),
                        "audio.spectrum" => bus.and_then(|b| b.spectrum.get(number(args, 1).unwrap_or(0.0).max(0.0) as usize).copied()).unwrap_or(0.0),
                        "audio.onset" => bus.map_or(0.0, |b| {
                            flag(match band {
                                None => b.onset,
                                Some(oxide_audio::Band::Low) => b.onset_low,
                                Some(oxide_audio::Band::Mid) => b.onset_mid,
                                Some(oxide_audio::Band::High) => b.onset_high,
                            })
                        }),
                        "audio.kick" => bus.map_or(0.0, |b| flag(b.onset_low)),
                        "audio.bpm" => bpm,
                        _ => return None,
                    }))
                });
                hooks.natives.insert("audio".into(), audio);
            }
            if let Some(clock) = clock {
                let (beats, previous, bar, beat, bpm) = (clock.beats(), clock.previous_beats(), clock.bar(), clock.beat_in_bar(), clock.bpm);
                let clock: NativeHook = Arc::new(move |name: &str, args: &[Value]| {
                    let division = f64::from(number(args, 0).unwrap_or(1.0)).max(1e-3);
                    Some(Value::Float(match name {
                        "clock.beats" => beats as f32,
                        "clock.bar" => bar as f32,
                        "clock.beat" => beat as f32,
                        "clock.bpm" => bpm as f32,
                        "clock.phase" => ((beats / division).fract()) as f32,
                        "clock.on_beat" => {
                            if beats > previous && (beats / division).floor() != (previous / division).floor() {
                                1.0
                            } else {
                                0.0
                            }
                        }
                        _ => return None,
                    }))
                });
                hooks.natives.insert("clock".into(), clock);
            }
            if let Some(structure) = structure {
                let structure = structure.clone();
                let track: NativeHook = Arc::new(move |name: &str, args: &[Value]| {
                    let s = &structure;
                    let flag = |on: bool| if on { 1.0 } else { 0.0 };
                    Some(Value::Float(match name {
                        "track.section" => s.section_kind(),
                        "track.section_index" => s.section_index(),
                        "track.progress" => s.progress(),
                        "track.beats_to_next" => s.beats_to_next(),
                        "track.seconds_to_next" => s.seconds_to_next(),
                        "track.beats_to_drop" => s.beats_to_drop(),
                        "track.seconds_to_drop" => s.seconds_to_drop(),
                        "track.on_drop" => flag(s.drop_started),
                        "track.on_section" => flag(s.section_started),
                        "track.energy" => s.energy(),
                        "track.is" => text(args, 0)
                            .and_then(|kind| oxide_tarsia::live::section_kind_index(&kind))
                            .and_then(|kind| oxide_protocol::track::SectionKind::from_index(u32::from(kind)))
                            .map_or(0.0, |kind| s.is(kind)),
                        "track.drop_ramp" => s.drop_ramp(number(args, 0).unwrap_or(16.0)),
                        "track.beats" => s.beats(),
                        "track.bar" => s.bar(),
                        "track.playing" => flag(s.position.is_some()),
                        _ => return None,
                    }))
                });
                hooks.natives.insert("track".into(), track);
            }
        }
    }

    /// `Physics.*`, but for the rays, which are answered at once (`EnginePhysics`).
    #[cfg(feature = "physics")]
    fn physics_hook(requests: &NativeRequests) -> NativeHook {
        let requests = requests.clone();
        Arc::new(move |name: &str, args: &[Value]| {
            if name != "Physics.place" {
                return None;
            }
            if let (Some(Value::Entity(body)), Some(Value::Vec3(position))) = (args.first(), args.get(1))
                && let Some(body) = Entity::try_from_bits(*body)
            {
                let rotation = match args.get(2) {
                    Some(Value::Quat(rotation)) => Some(Quat::from_array(*rotation)),
                    _ => None,
                };
                requests.push(NativeRequest::Place(body, Vec3::from_array(*position), rotation));
            }
            Some(Value::Void)
        })
    }

    /// `shaders.*`: for a loading screen (`docs/shader-preparation.md`).
    #[cfg(feature = "render")]
    fn shaders_hook(compilation: &oxide_render::shader_preparation::ShaderCompilation) -> NativeHook {
        let compilation = compilation.clone();
        Arc::new(move |name: &str, _: &[Value]| {
            Some(match name {
                "shaders.ready" => Value::Bool(compilation.ready),
                "shaders.progress" => Value::Float(compilation.fraction),
                "shaders.done" => Value::Int(compilation.done as _),
                "shaders.total" => Value::Int(compilation.total as _),
                _ => return None,
            })
        })
    }

    /// `camera.*`: requests to the Cameraman (`docs/cameraman.md`), the camera to
    /// look through and the Camera Rails (`docs/camera-rail.md`).
    #[cfg(feature = "gameplay")]
    fn controls_hook(requests: &NativeRequests) -> NativeHook {
        let requests = requests.clone();
        Arc::new(move |name: &str, args: &[Value]| {
            let on = !matches!(args.first(), Some(Value::Bool(false)));
            requests.push(match name {
                "controls.player" => NativeRequest::PlayerControls(on),
                "controls.show_mouse" => NativeRequest::ShowMouse(on),
                _ => return None,
            });
            Some(Value::Void)
        })
    }

    /// `ai.*`: what the agents know, as of this frame, and their questions.
    #[cfg(feature = "gameplay")]
    pub(super) fn publish_ai_natives(
        requests: Res<NativeRequests>,
        hooks: Option<ResMut<TarsiaNativeHooks>>,
        agents: Query<
            (Entity, Option<&oxide_gameplay::ai::Awareness>, Option<&oxide_gameplay::ai::AiQueries>),
            Or<(With<oxide_gameplay::ai::Awareness>, With<oxide_gameplay::ai::AiQueries>)>,
        >,
    ) {
        let Some(mut hooks) = hooks else { return };
        let mut seen: HashMap<u64, (Option<oxide_gameplay::ai::Awareness>, Vec<String>, Vec<(String, Option<Vec3>)>)> = HashMap::new();
        for (entity, aware, queries) in &agents {
            let waiting = queries.map(|queries| queries.waiting().map(str::to_owned).collect()).unwrap_or_default();
            let answers = queries.map(|queries| queries.answers().iter().map(|answer| (answer.key.clone(), answer.best.map(|best| best.place))).collect()).unwrap_or_default();
            seen.insert(entity.to_bits(), (aware.cloned(), waiting, answers));
        }
        let requests = requests.clone();
        // Asked in this frame: the agent does not know yet that it waits.
        let asked: Mutex<Vec<(u64, String)>> = Mutex::default();
        let hook: NativeHook = Arc::new(move |name: &str, args: &[Value]| {
            let object = |index: usize| match args.get(index) {
                Some(Value::Entity(bits)) => Entity::try_from_bits(*bits),
                _ => None,
            };
            let place = |index: usize| match args.get(index) {
                Some(Value::Vec3(place)) => Some(Vec3::from_array(*place)),
                _ => None,
            };
            let agent = object(0).and_then(|agent| seen.get(&agent.to_bits()));
            let aware = agent.and_then(|agent| agent.0.as_ref());
            let shown = |place: Option<Vec3>| place.map_or(Value::None, |place| Value::Vec3(place.to_array()));
            let is_asked = |key: &str| object(0).is_some_and(|agent| asked.lock().is_ok_and(|asked| asked.iter().any(|(other, asked)| *other == agent.to_bits() && asked == key)));
            Some(match name {
                "ai.sees" => Value::Bool(aware.zip(object(1)).is_some_and(|(aware, other)| aware.sees(other))),
                "ai.knows" => Value::Bool(aware.zip(object(1)).is_some_and(|(aware, other)| aware.knows(other).is_some())),
                "ai.enemy" => aware.and_then(|aware| aware.target()).map_or(Value::None, |enemy| Value::Entity(enemy.entity.to_bits())),
                "ai.enemy_place" => shown(aware.and_then(|aware| aware.target()).map(|enemy| enemy.place)),
                "ai.heard" => shown(aware.and_then(|aware| aware.heard).map(|(place, _)| place)),
                "ai.noise" => {
                    if let Some(at) = place(0) {
                        requests.push(NativeRequest::Noise(oxide_gameplay::ai::AiNoise { by: object(2), at, radius: number(args, 1).unwrap_or(10.0) }));
                    }
                    Value::Void
                }
                "ai.ask" => {
                    if let (Some(agent), Some(query), Some(key)) = (object(0), text(args, 1), text(args, 2)) {
                        if let Ok(mut asked) = asked.lock() {
                            asked.push((agent.to_bits(), key.clone()));
                        }
                        let mut ask = oxide_gameplay::ai::QueryAsk::new(query, key);
                        ask.target = object(3);
                        requests.push(NativeRequest::Ask(agent, ask));
                    }
                    Value::Void
                }
                "ai.waiting" => {
                    let key = text(args, 1).unwrap_or_default();
                    Value::Bool(is_asked(&key) || agent.is_some_and(|agent| agent.1.contains(&key)))
                }
                "ai.answer" => {
                    let key = text(args, 1).unwrap_or_default();
                    let waits = is_asked(&key) || agent.is_none_or(|agent| agent.1.contains(&key));
                    shown(agent.filter(|_| !waits).and_then(|agent| agent.2.iter().find(|(other, _)| *other == key)).and_then(|(_, place)| *place))
                }
                _ => return None,
            })
        });
        hooks.natives.insert("ai".into(), hook);
    }

    #[cfg(feature = "gameplay")]
    fn camera_hook(requests: &NativeRequests) -> NativeHook {
        use oxide_gameplay::cameraman::{CameraMode, CameramanCommand};
        use oxide_gameplay::prelude::{CameraRailCommand, EaseCurve, RailAction, ViewCommand, ViewTransition};
        let requests = requests.clone();
        let travel = |mut command: ViewCommand, args: &[Value], first: usize| {
            command.seconds = number(args, first).map(|seconds| seconds.max(0.0));
            if let Some(wanted) = text(args, first + 1) {
                command.curve = EaseCurve::parse(&wanted);
                if command.curve.is_none() {
                    warn!("tarsia: \"{wanted}\" is not a curve: a preset (\"Ease Out\") or \"x1, y1, x2, y2\"");
                }
            }
            command
        };
        Arc::new(move |name: &str, args: &[Value]| {
            let rail = |action: RailAction| {
                let name = text(args, 0).filter(|name| !name.is_empty());
                requests.push(NativeRequest::Rail(CameraRailCommand { rail: None, name, action }));
                Some(Value::Void)
            };
            let command = match name {
                "camera.view" => {
                    let command = match text(args, 0).filter(|name| !name.is_empty()) {
                        Some(name) => ViewCommand::named(name),
                        None => ViewCommand::back(),
                    };
                    requests.push(NativeRequest::View(travel(command, args, 1)));
                    return Some(Value::Void);
                }
                "camera.fade_to" => {
                    let command = match text(args, 0).filter(|name| !name.is_empty()) {
                        Some(name) => ViewCommand::named(name),
                        None => ViewCommand::back(),
                    };
                    requests.push(NativeRequest::View(travel(command.by(ViewTransition::FadeToBlack), args, 1)));
                    return Some(Value::Void);
                }
                "camera.view_player" => {
                    requests.push(NativeRequest::View(travel(ViewCommand::back(), args, 0)));
                    return Some(Value::Void);
                }
                "camera.play_rail" => return rail(RailAction::Play),
                "camera.pause_rail" => return rail(RailAction::Pause),
                "camera.stop_rail" => return rail(RailAction::Stop),
                "camera.seek_rail" => return rail(RailAction::Seek(number(args, 1).unwrap_or(0.0))),
                "camera.mode" => {
                    let Some(mode) = text(args, 0).and_then(|mode| CameraMode::parse(&mode)) else {
                        warn!("tarsia: camera.mode wants ThirdPerson, TopDown or PointAndClick");
                        return Some(Value::Void);
                    };
                    let command = CameramanCommand::mode(mode);
                    match number(args, 1) {
                        Some(seconds) => command.over(seconds.max(0.0)),
                        None => command,
                    }
                }
                "camera.follow" => match args.first() {
                    Some(Value::Entity(bits)) => CameramanCommand::follow(Entity::try_from_bits(*bits)),
                    _ => CameramanCommand::follow(None),
                },
                "camera.follow_named" => CameramanCommand::follow_named(text(args, 0).unwrap_or_default()),
                "camera.follow_player" => CameramanCommand::follow(None),
                "camera.move_to" => match args.first() {
                    Some(Value::Vec3(point)) => CameramanCommand::move_to(Vec3::from_array(*point)),
                    _ => return Some(Value::Void),
                },
                _ => return None,
            };
            requests.push(NativeRequest::Camera(command));
            Some(Value::Void)
        })
    }

    pub(super) fn apply_native_requests(
        requests: Res<NativeRequests>,
        #[cfg(feature = "gameplay")] mut cameras: Option<ResMut<Messages<oxide_gameplay::cameraman::CameramanCommand>>>,
        #[cfg(feature = "gameplay")] mut views: Option<ResMut<Messages<oxide_gameplay::view::ViewCommand>>>,
        #[cfg(feature = "gameplay")] mut rails: Option<ResMut<Messages<oxide_gameplay::camera_rail::CameraRailCommand>>>,
        #[cfg(feature = "gameplay")] mut controls: Option<ResMut<oxide_gameplay::character::PlayerControls>>,
        #[cfg(feature = "gameplay")] mut noises: Option<ResMut<Messages<oxide_gameplay::ai::AiNoise>>>,
        #[cfg(feature = "gameplay")] mut agents: Query<&mut oxide_gameplay::ai::AiQueries>,
        #[cfg(feature = "physics")] places: Query<&GlobalTransform>,
        #[cfg(any(feature = "gameplay", feature = "physics"))] mut commands: Commands,
        mut levels: Option<ResMut<LevelRequests>>,
        #[cfg(feature = "audio")] mut music: Option<ResMut<oxide_audio::MusicPlayer>>,
    ) {
        let pending = requests.0.lock().map(|mut queue| std::mem::take(&mut *queue)).unwrap_or_default();
        // Of agents that never asked anything before.
        #[cfg(feature = "gameplay")]
        let mut first_asks: HashMap<Entity, oxide_gameplay::ai::AiQueries> = HashMap::new();
        for request in pending {
            match request {
                #[cfg(feature = "gameplay")]
                NativeRequest::Noise(noise) => {
                    if let Some(noises) = noises.as_mut() {
                        noises.write(noise);
                    }
                }
                #[cfg(feature = "gameplay")]
                NativeRequest::Ask(agent, ask) => match agents.get_mut(agent) {
                    Ok(mut queries) => queries.ask(ask),
                    Err(_) => first_asks.entry(agent).or_default().ask(ask),
                },
                #[cfg(feature = "physics")]
                NativeRequest::Place(body, position, rotation) => {
                    use oxide_physics::PlaceBody;
                    let rotation = rotation.or_else(|| places.get(body).ok().map(GlobalTransform::rotation));
                    if let (Some(rotation), Ok(mut body)) = (rotation, commands.get_entity(body)) {
                        body.place_body(position, rotation);
                    }
                }
                #[cfg(feature = "audio")]
                NativeRequest::Music(play) => {
                    if let Some(music) = music.as_mut() {
                        music.play(play);
                    }
                }
                #[cfg(feature = "audio")]
                NativeRequest::MusicStop(fade) => {
                    if let Some(music) = music.as_mut() {
                        music.stop(fade);
                    }
                }
                NativeRequest::Level(path, at) => {
                    if let Some(levels) = levels.as_mut() {
                        levels.open(path, at);
                    }
                }
                #[cfg(feature = "gameplay")]
                NativeRequest::Camera(command) => {
                    if let Some(cameras) = cameras.as_mut() {
                        cameras.write(command);
                    }
                }
                #[cfg(feature = "gameplay")]
                NativeRequest::View(command) => {
                    if let Some(views) = views.as_mut() {
                        views.write(command);
                    }
                }
                #[cfg(feature = "gameplay")]
                NativeRequest::Rail(command) => {
                    if let Some(rails) = rails.as_mut() {
                        rails.write(command);
                    }
                }
                #[cfg(feature = "gameplay")]
                NativeRequest::PlayerControls(on) => {
                    if let Some(controls) = controls.as_mut() {
                        controls.enabled = on;
                    }
                }
                #[cfg(feature = "gameplay")]
                NativeRequest::ShowMouse(on) => {
                    if let Some(controls) = controls.as_mut() {
                        controls.show_mouse = on;
                    }
                }
            }
        }
        #[cfg(feature = "gameplay")]
        for (agent, queries) in first_asks {
            commands.entity(agent).try_insert(queries);
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn native_systems_have_valid_access() {
            let mut world = World::new();
            IntoSystem::into_system(publish_runtime_natives).initialize(&mut world);
            IntoSystem::into_system(apply_native_requests).initialize(&mut world);
            #[cfg(feature = "gameplay")]
            IntoSystem::into_system(publish_ai_natives).initialize(&mut world);
        }

        #[cfg(feature = "physics")]
        #[test]
        fn a_script_places_a_body() {
            let mut app = App::new();
            app.init_resource::<NativeRequests>().add_systems(Update, apply_native_requests);
            let turned = Quat::from_rotation_z(0.5);
            let place = Transform::from_xyz(1.0, 2.0, 3.0).with_rotation(turned);
            let moving = oxide_physics::Velocity { linear: Vec3::X, angular: Vec3::Z };
            let car = app.world_mut().spawn((place, GlobalTransform::from(place), moving)).id();
            let hook = physics_hook(app.world().resource::<NativeRequests>());
            let who = Value::Entity(car.to_bits());
            assert_eq!(hook("Physics.place", &[who.clone(), Value::Vec3([9.0, 8.0, 7.0])]), Some(Value::Void));
            assert_eq!(hook("Physics.push", &[]), None);
            app.update();
            let at = *app.world().get::<Transform>(car).unwrap();
            assert!(at.translation == Vec3::new(9.0, 8.0, 7.0) && at.rotation.angle_between(turned) < 1e-3, "{at:?}");
            assert_eq!(*app.world().get::<oxide_physics::Velocity>(car).unwrap(), default());
            hook("Physics.place", &[who, Value::Vec3([0.0; 3]), Value::Quat(Quat::IDENTITY.to_array())]);
            app.update();
            assert_eq!(app.world().get::<Transform>(car).unwrap().rotation, Quat::IDENTITY);
        }

        /// What a script asks an agent for the first time reaches it, and until the answer
        /// comes the script is told to wait.
        #[cfg(feature = "gameplay")]
        #[test]
        fn a_script_asks_a_query_and_waits_for_it() {
            use oxide_gameplay::ai::{AiNoise, AiQueries};
            let mut app = App::new();
            app.init_resource::<NativeRequests>().init_resource::<TarsiaNativeHooks>().add_message::<AiNoise>();
            app.add_systems(Update, (publish_ai_natives, apply_native_requests).chain());
            let agent = app.world_mut().spawn_empty().id();
            app.update();
            let hook = app.world().resource::<TarsiaNativeHooks>().natives["ai"].clone();
            let who = Value::Entity(agent.to_bits());
            let key = Value::String("cover".into());
            assert_eq!(hook("ai.waiting", &[who.clone(), key.clone()]), Some(Value::Bool(false)));
            hook("ai.ask", &[who.clone(), Value::String("ai/cover.oxquery".into()), key.clone()]);
            assert_eq!(hook("ai.waiting", &[who.clone(), key.clone()]), Some(Value::Bool(true)), "in the same frame");
            assert_eq!(hook("ai.answer", &[who.clone(), key.clone()]), Some(Value::None));
            assert_eq!(hook("ai.enemy", &[who.clone()]), Some(Value::None));
            hook("ai.noise", &[Value::Vec3([1.0, 2.0, 0.0]), Value::Float(5.0)]);
            app.update();
            assert_eq!(app.world().get::<AiQueries>(agent).unwrap().waiting().collect::<Vec<_>>(), ["cover"]);
            assert_eq!(app.world().resource::<Messages<AiNoise>>().len(), 1);
            app.update();
            let hook = app.world().resource::<TarsiaNativeHooks>().natives["ai"].clone();
            assert_eq!(hook("ai.waiting", &[who, key]), Some(Value::Bool(true)), "in the next ones");
        }

        #[cfg(feature = "gameplay")]
        #[test]
        fn camera_natives_become_cameraman_commands() {
            use oxide_gameplay::cameraman::{CameraMode, CameramanAction, CameramanCommand};
            let requests = NativeRequests::default();
            let hook = camera_hook(&requests);
            let call = |name: &str, args: &[Value]| hook(name, args);
            assert_eq!(call("camera.mode", &[Value::String("TopDown".into()), Value::Float(1.5)]), Some(Value::Void));
            assert_eq!(call("camera.follow", &[Value::Entity(Entity::from_raw_u32(7).unwrap().to_bits())]), Some(Value::Void));
            assert_eq!(call("camera.move_to", &[Value::Vec3([1.0, 2.0, 0.0])]), Some(Value::Void));
            assert_eq!(call("camera.zoom", &[]), None);
            let pending: Vec<CameramanCommand> = std::mem::take(&mut *requests.0.lock().unwrap())
                .into_iter()
                .filter_map(|request| match request {
                    NativeRequest::Camera(command) => Some(command),
                    _ => None,
                })
                .collect();
            assert_eq!(pending[0], CameramanCommand::mode(CameraMode::TopDown).over(1.5));
            assert_eq!(pending[1].action, CameramanAction::Follow(Entity::from_raw_u32(7)));
            assert_eq!(pending[2], CameramanCommand::move_to(Vec3::new(1.0, 2.0, 0.0)));
        }

        #[cfg(feature = "gameplay")]
        #[test]
        fn view_and_rail_natives_become_commands() {
            use oxide_gameplay::prelude::{CameraRailCommand, EaseCurve, RailAction, ViewCommand, ViewTransition};
            let requests = NativeRequests::default();
            let hook = camera_hook(&requests);
            let text = |text: &str| Value::String(text.into());
            hook("camera.view", &[text("Shot"), Value::Float(2.0), text("Ease Out")]);
            hook("camera.view_player", &[Value::Float(0.5)]);
            hook("camera.play_rail", &[text("Intro")]);
            hook("camera.seek_rail", &[text(""), Value::Float(3.0)]);
            hook("camera.fade_to", &[text(""), Value::Float(1.5)]);
            controls_hook(&requests)("controls.player", &[Value::Bool(false)]);
            controls_hook(&requests)("controls.show_mouse", &[Value::Bool(true)]);
            let pending = std::mem::take(&mut *requests.0.lock().unwrap());
            let [NativeRequest::View(view), NativeRequest::View(back), NativeRequest::Rail(play), NativeRequest::Rail(seek), NativeRequest::View(fade), NativeRequest::PlayerControls(false), NativeRequest::ShowMouse(true)] =
                &pending[..]
            else {
                panic!("{} requests", pending.len());
            };
            assert_eq!(*view, ViewCommand::named("Shot").over(2.0).along(EaseCurve::named("Ease Out").unwrap()));
            assert_eq!(*back, ViewCommand::back().over(0.5));
            assert_eq!(*fade, ViewCommand::back().by(ViewTransition::FadeToBlack).over(1.5));
            assert_eq!(*play, CameraRailCommand::named("Intro", RailAction::Play));
            assert_eq!(*seek, CameraRailCommand { rail: None, name: None, action: RailAction::Seek(3.0) });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxide_tarsia::vm::Value as V;

    #[test]
    fn autoload_has_valid_access() {
        IntoSystem::into_system(autoload_scripts).initialize(&mut World::new());
    }

    /// Details shows the list of the actors for these fields, also when no actor is chosen.
    #[test]
    fn a_field_for_an_actor_says_so() {
        let mut world = World::new();
        let mut runtime = TarsiaRuntime::default();
        runtime.reload_source("den.ox", "component Den { guard: actor other: actor? = none name: string = \"\" }").unwrap();
        world.insert_resource(runtime);
        let den = world.spawn(TarsiaScript { script: "den.ox".into(), ..default() }).id();
        let reply = fields_method(In(Some(json!({ "entity": den.to_bits() }))), &mut world).unwrap();
        let kinds: Vec<&Value> = reply["fields"].as_array().unwrap().iter().map(|field| &field["kind"]).collect();
        assert_eq!(kinds, ["actor", "actor", "string"]);
    }

    #[test]
    fn override_sync_has_valid_access() {
        let mut world = World::new();
        let mut system = IntoSystem::into_system(apply_changed_overrides);
        system.initialize(&mut world);
    }

    /// The rays of a script see what a player bumps into: a box as it is turned, the
    /// collision a model brought along, and not the zones that only notice things.
    #[cfg(feature = "physics")]
    #[test]
    fn script_rays_meet_the_solids_of_the_level() {
        use bevy::ecs::system::RunSystemOnce;
        use oxide_physics::{Collider, Heightfield, HeightfieldCollider, ModelCollider, ModelCollision, ModelShape, OxidePhysicsPlugin, PhysicsQuery, RigidBody, Sensor};
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, TransformPlugin, OxidePhysicsPlugin)).insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
            std::time::Duration::from_millis(20),
        ));
        app.init_resource::<Assets<Mesh>>();
        app.update();
        // A thin wall across the way, turned by an eighth of a turn.
        let wall = Collider::Cuboid { size: Vec3::new(4.0, 0.2, 2.0) };
        let turned = Transform::from_xyz(5.0, 0.0, 1.0).with_rotation(Quat::from_rotation_z(std::f32::consts::FRAC_PI_4));
        let wall = app.world_mut().spawn((RigidBody::Static, wall, turned)).id();
        let shape = (Vec3::Z, Quat::IDENTITY, ModelShape::Box { half: Vec3::splat(0.5) });
        let model = ModelCollider(std::sync::Arc::new(ModelCollision::new(vec![shape])));
        app.world_mut().spawn((model, Transform::from_xyz(5.0, 10.0, 0.0)));
        app.world_mut().spawn((Sensor, Collider::Cuboid { size: Vec3::splat(2.0) }, Transform::from_xyz(5.0, 20.0, 1.0)));
        // A hill two metres high in the middle of a terrain, and a thin sheet of triangles.
        let hill = Heightfield { samples: UVec2::splat(3), heights: vec![0.0, 0.0, 0.0, 0.0, 2.0, 0.0, 0.0, 0.0, 0.0], extent: Vec2::splat(8.0) };
        app.world_mut().spawn((RigidBody::Static, HeightfieldCollider::new(hill), Transform::from_xyz(5.0, 30.0, 0.0)));
        let sheet = Mesh::from(Plane3d::new(Vec3::X, Vec2::splat(1.0)));
        let sheet = app.world_mut().resource_mut::<Assets<Mesh>>().add(sheet);
        app.world_mut().spawn((RigidBody::Static, Collider::TrimeshFromMesh, Mesh3d(sheet), Transform::from_xyz(5.0, 40.0, 1.0)));
        for _ in 0..4 {
            app.update();
        }
        let mut blocked = |from: Vec2, to: Vec2, ignore: Vec<Entity>| {
            app.world_mut()
                .run_system_once(move |physics: PhysicsQuery| {
                    <EnginePhysics as oxide_tarsia::bevy_runtime::ScriptPhysics>::raycast_any(&physics, from.extend(1.0), to.extend(1.0), &ignore)
                })
                .unwrap()
                .unwrap()
        };
        assert!(blocked(Vec2::ZERO, Vec2::X * 10.0, vec![]));
        assert!(!blocked(Vec2::ZERO, Vec2::X * 4.0, vec![]), "it stops where it is told");
        assert!(!blocked(Vec2::ZERO, Vec2::X * 10.0, vec![wall]));
        // Inside the box around the wall, but not where the wall is.
        assert!(!blocked(Vec2::new(0.0, 1.3), Vec2::new(5.8, 1.3), vec![]));
        assert!(blocked(Vec2::new(0.0, 1.3), Vec2::new(7.0, 1.3), vec![]));
        assert!(blocked(Vec2::new(0.0, 10.0), Vec2::new(10.0, 10.0), vec![]), "the model");
        assert!(!blocked(Vec2::new(0.0, 20.0), Vec2::new(10.0, 20.0), vec![]), "the zone");
        assert!(blocked(Vec2::new(0.0, 30.0), Vec2::new(10.0, 30.0), vec![]), "the hill");
        assert!(!blocked(Vec2::new(0.0, 33.0), Vec2::new(10.0, 33.0), vec![]), "beside the hill, over the ground");
        assert!(blocked(Vec2::new(0.0, 40.2), Vec2::new(10.0, 40.2), vec![]), "the triangles");
        assert!(!blocked(Vec2::new(0.0, 42.0), Vec2::new(10.0, 42.0), vec![]), "past the triangles");
    }

    #[test]
    fn values_read_back_as_overrides() {
        assert_eq!(value_text(&V::Float(3.3)), "3.3");
        assert_eq!(value_text(&V::Float(7.0)), "7");
        assert_eq!(value_text(&V::Int(-2)), "-2");
        assert_eq!(value_text(&V::Vec3([1.0, 0.5, -2.0])), "1, 0.5, -2");
        assert_eq!(value_text(&V::Color([1.0, 0.5, 0.0, 1.0])), "1, 0.5, 0, 1");
        for value in [V::Float(3.3), V::Bool(true), V::Int(4), V::Vec3([1.0, 2.0, 3.0]), V::String("a b".into()), V::Color([0.25, 0.5, 1.0, 0.75])] {
            assert_eq!(oxide_tarsia::bevy_runtime::parse_override_value(&value_text(&value), &value), Some(value.clone()), "{value:?}");
        }
        assert_eq!(value_kind(&V::Duration(1.0)), "duration");
        assert_eq!(value_kind(&V::List(Vec::new())), "other");
        assert_eq!(value_kind(&V::Color([1.0; 4])), "color");
    }
}
