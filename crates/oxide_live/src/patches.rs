//! The runtime of the Tarsia patches: signals and binds every frame
//! (`docs/live.md`, "Decisioni sui segnali").
//!
//! Tarsia compiles each `patch` twice: its states and handlers become a
//! `system` that runs at the fixed tick (with the signals as fields), its
//! signals and binds become a [`PatchProgram`]. [`run_patches`] runs in
//! `Update`, every frame:
//!
//! 1. follows hot reloads (filter state kept when the graph keeps its shape)
//!    and level changes (level patches restart, `@persistent` ones go on);
//! 2. evaluates every enabled patch with this frame's inputs (analysis,
//!    clock, controllers, cvars) and writes the signals into the fields of
//!    the patch's Tarsia instance;
//! 3. resolves the destinations of the binds and writes them, but only while
//!    the game is playing (in the editor: during Play), remembering the
//!    values they replace;
//! 4. puts back the values of the destinations nobody writes any more.
//!
//! A level can choose its patches ([`LevelPatches`], on the "Live Settings"
//! entity saved with the level): the level patches not in its list do not
//! run there. An empty list (or none) runs them all; `@persistent` patches
//! always run.

use std::collections::{HashMap, HashSet};

use bevy::prelude::*;
use oxide_audio::{AudioAnalysis, MusicClock, MusicStructure};
use oxide_protocol::track::SectionKind;
use oxide_protocol::live::{BindRow, EntityBinding, PatchRow, SignalRow};
use oxide_remote::CurrentLevel;
use oxide_remote::editor::EditorState;
use oxide_tarsia::bevy_runtime::TarsiaRuntime;
use oxide_tarsia::live::{AudioMeasure, Band, Input, PatchHost, PatchProgram, PatchState, Sig, TrackInput};
use oxide_tarsia::vm::Value;

use crate::controllers::Controllers;
use crate::destinations::{self, DestinationTable, NameIndex, Original, Target};

/// The level patches (not `@persistent`) that run in this level, saved with
/// the level on its "Live Settings" entity. Empty: all of them.
#[derive(Component, Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Component, Default)]
pub struct LevelPatches {
    pub patches: Vec<String>,
}

impl LevelPatches {
    pub const TYPE_PATH: &'static str = oxide_protocol::live::LEVEL_PATCHES_COMPONENT;
    pub const ENTITY_NAME: &'static str = "Live Settings";

    /// Whether a level patch runs with this choice.
    pub fn includes(&self, name: &str) -> bool {
        self.patches.is_empty() || self.patches.iter().any(|p| p == name)
    }
}

/// The entity with the level's choice and the choice, if the level has one.
pub fn level_scope(world: &mut World) -> Option<(Entity, LevelPatches)> {
    let mut query = world.query::<(Entity, &LevelPatches)>();
    let mut found: Vec<(Entity, LevelPatches)> = query.iter(world).map(|(e, p)| (e, p.clone())).collect();
    found.sort_by_key(|(e, _)| *e);
    found.into_iter().next()
}

/// A bind this frame.
#[derive(Clone, Debug, Default)]
pub struct BindStatus {
    pub targets: Vec<Target>,
    pub error: Option<String>,
    pub active: bool,
}

pub struct RunningPatch {
    pub program: PatchProgram,
    pub state: PatchState,
    pub binds: Vec<BindStatus>,
}

/// The patches of the game and what their binds write.
#[derive(Resource, Default)]
pub struct LivePatches {
    pub running: HashMap<String, RunningPatch>,
    /// Patches switched off from the control API or the editor.
    pub disabled: HashSet<String>,
    /// Bindings write to the scene (game outside the editor, or Play).
    pub applying: bool,
    tarsia_generation: Option<u64>,
    level_generation: Option<u64>,
    /// The level's choice of patches, as last seen.
    pub scope: Option<LevelPatches>,
    originals: HashMap<String, Original>,
    save_timer: f32,
}

impl LivePatches {
    pub fn is_enabled(&self, name: &str) -> bool {
        !self.disabled.contains(name)
    }

    /// Whether the patch belongs to this level (persistent ones always do).
    pub fn in_level(&self, name: &str) -> bool {
        let persistent = self.running.get(name).is_some_and(|p| p.program.persistent);
        persistent || self.scope.as_ref().is_none_or(|scope| scope.includes(name))
    }

    /// Enabled and in this level: it runs.
    pub fn runs(&self, name: &str) -> bool {
        self.is_enabled(name) && self.in_level(name)
    }

    pub fn rows(&self) -> Vec<PatchRow> {
        let mut rows: Vec<PatchRow> = self
            .running
            .values()
            .map(|patch| PatchRow {
                name: patch.program.name.clone(),
                script: patch.program.script.clone(),
                persistent: patch.program.persistent,
                enabled: self.is_enabled(&patch.program.name),
                in_level: self.in_level(&patch.program.name),
                signals: patch
                    .program
                    .signals
                    .iter()
                    .zip(&patch.state.signals)
                    .map(|(def, value)| SignalRow { name: def.name.clone(), value: value.components().to_vec() })
                    .collect(),
                binds: patch
                    .program
                    .binds
                    .iter()
                    .enumerate()
                    .map(|(i, def)| {
                        let status = patch.binds.get(i).cloned().unwrap_or_default();
                        BindRow {
                            target: def.target.text(),
                            value: patch.state.binds.get(i).map(|v| v.components().to_vec()).unwrap_or_default(),
                            entities: status.targets.iter().filter_map(Target::entity).map(Entity::to_bits).collect(),
                            active: status.active,
                            error: status.error,
                        }
                    })
                    .collect(),
                error: None,
            })
            .collect();
        rows.sort_by(|a, b| a.name.cmp(&b.name));
        rows
    }

    /// The binds that write to `entity`.
    pub fn bindings_of(&self, entity: Entity) -> Vec<EntityBinding> {
        let mut out = Vec::new();
        let mut names: Vec<&String> = self.running.keys().collect();
        names.sort();
        for name in names {
            let patch = &self.running[name];
            for (i, def) in patch.program.binds.iter().enumerate() {
                let Some(status) = patch.binds.get(i) else { continue };
                for target in status.targets.iter().filter(|t| t.entity() == Some(entity)) {
                    out.push(EntityBinding {
                        patch: name.clone(),
                        target: def.target.text(),
                        field: target.label(),
                        value: patch.state.binds.get(i).map(|v| v.components().to_vec()).unwrap_or_default(),
                        active: status.active,
                    });
                }
            }
        }
        out
    }
}

fn value_to_sig(value: &Value) -> Sig {
    match value {
        Value::Float(v) | Value::Duration(v) | Value::Angle(v) => Sig::scalar(*v),
        Value::Int(v) => Sig::scalar(*v as f32),
        Value::Bool(v) => Sig::bool(*v),
        Value::Vec3([x, y, z]) => Sig::vec3(*x, *y, *z),
        Value::Vec2([x, y]) => Sig::vec3(*x, *y, 0.0),
        Value::Color(c) | Value::Quat(c) => Sig::color(c[0], c[1], c[2], c[3]),
        _ => Sig::default(),
    }
}

fn sig_to_value(value: Sig) -> Value {
    match value.n {
        3 => Value::Vec3([value.v[0], value.v[1], value.v[2]]),
        4 => Value::Color(value.v),
        _ => Value::Float(value.x()),
    }
}

/// `track.*` from the structure of the music.
fn track_input(s: &MusicStructure, measure: TrackInput) -> f32 {
    match measure {
        TrackInput::Section => s.section_kind(),
        TrackInput::SectionIndex => s.section_index(),
        TrackInput::Progress => s.progress(),
        TrackInput::BeatsToNext => s.beats_to_next(),
        TrackInput::SecondsToNext => s.seconds_to_next(),
        TrackInput::BeatsToDrop => s.beats_to_drop(),
        TrackInput::SecondsToDrop => s.seconds_to_drop(),
        TrackInput::OnDrop => f32::from(u8::from(s.drop_started)),
        TrackInput::OnSection => f32::from(u8::from(s.section_started)),
        TrackInput::Energy => s.energy(),
        TrackInput::Is(kind) => SectionKind::from_index(u32::from(kind)).map_or(0.0, |kind| s.is(kind)),
        TrackInput::DropRamp(beats) => s.drop_ramp(beats),
        TrackInput::Beats => s.beats(),
        TrackInput::Bar => s.bar(),
        TrackInput::Playing => f32::from(u8::from(s.position.is_some())),
    }
}

/// `track.*` without the audio plugin.
fn track_default(measure: TrackInput) -> f32 {
    match measure {
        TrackInput::Section | TrackInput::SectionIndex => -1.0,
        TrackInput::BeatsToDrop | TrackInput::SecondsToDrop => oxide_audio::structure::NO_DROP,
        _ => 0.0,
    }
}

/// The inputs of this frame, read by every patch.
struct Host<'w> {
    world: &'w World,
    patch: &'w str,
    analysis: Option<&'w AudioAnalysis>,
    clock: Option<&'w MusicClock>,
    structure: Option<&'w MusicStructure>,
    controllers: Option<&'w Controllers>,
    tarsia: Option<&'w TarsiaRuntime>,
    time: f32,
}

impl PatchHost for Host<'_> {
    fn input(&mut self, input: &Input) -> Sig {
        let band = |band: &Band| match band {
            Band::Low => oxide_audio::Band::Low,
            Band::Mid => oxide_audio::Band::Mid,
            Band::High => oxide_audio::Band::High,
        };
        Sig::scalar(match input {
            Input::Time => self.time,
            Input::Audio { bus, measure } => {
                let Some(analysis) = self.analysis else { return Sig::default() };
                match measure {
                    AudioMeasure::Rms => analysis.bus(bus).map_or(0.0, |b| b.rms),
                    AudioMeasure::Peak => analysis.bus(bus).map_or(0.0, |b| b.peak),
                    AudioMeasure::Band(b) => analysis.band(bus, band(b)),
                    AudioMeasure::Spectrum(i) => analysis.spectrum(bus, *i as usize),
                    AudioMeasure::Onset(b) => f32::from(u8::from(analysis.onset(bus, b.as_ref().map(band)))),
                }
            }
            Input::AudioBpm => self.analysis.map_or(0.0, |a| a.bpm),
            Input::ClockBeats => self.clock.map_or(0.0, |c| c.beats() as f32),
            Input::ClockBar => self.clock.map_or(0.0, |c| c.bar() as f32),
            Input::ClockBeat => self.clock.map_or(0.0, |c| c.beat_in_bar() as f32),
            Input::ClockBpm => self.clock.map_or(0.0, |c| c.bpm as f32),
            Input::ClockPhase(division) => self.clock.map_or(0.0, |c| c.phase_of(f64::from(*division)) as f32),
            Input::ClockOnBeat(division) => self.clock.map_or(0.0, |c| f32::from(u8::from(c.crossed(f64::from(*division))))),
            Input::Track(measure) => self.structure.map_or_else(|| track_default(*measure), |s| track_input(s, *measure)),
            Input::MidiCc { channel, number } => self.controllers.map_or(0.0, |c| c.cc(*channel, *number)),
            Input::MidiNote { channel, note } => self.controllers.map_or(0.0, |c| c.note(*channel, *note)),
            Input::MidiBend { channel } => self.controllers.map_or(0.0, |c| c.bend(*channel)),
            Input::Control(name) => self.controllers.map_or(0.0, |c| c.control(name)),
            Input::Osc { address, index } => self.controllers.map_or(0.0, |c| c.osc(address, *index)),
            Input::Cvar(name) => oxide_cvar::cvar_info(self.world, name)
                .ok()
                .and_then(|info| info.value)
                .map(|text| match text.trim() {
                    "true" => 1.0,
                    "false" => 0.0,
                    other => other.parse().unwrap_or(0.0),
                })
                .unwrap_or(0.0),
        })
    }

    fn field(&mut self, name: &str) -> Sig {
        self.tarsia
            .and_then(|runtime| runtime.system_instances.get(self.patch))
            .and_then(|instance| instance.fields.get(name))
            .map(value_to_sig)
            .unwrap_or_default()
    }
}

/// Follows the compiled patches of Tarsia (load, hot reload).
fn sync_programs(patches: &mut LivePatches, runtime: Option<&TarsiaRuntime>) {
    let Some(runtime) = runtime else {
        patches.running.clear();
        return;
    };
    if patches.tarsia_generation == Some(runtime.generation) {
        return;
    }
    patches.tarsia_generation = Some(runtime.generation);
    let mut running = std::mem::take(&mut patches.running);
    for (name, program) in &runtime.patches {
        let state = match running.remove(name) {
            Some(old) => program.migrate_state(old.state, &old.program),
            None => program.new_state(),
        };
        patches.running.insert(name.clone(), RunningPatch { program: program.clone(), state, binds: vec![BindStatus::default(); program.binds.len()] });
    }
}

/// `Update`: signals and binds of every patch.
pub fn run_patches(world: &mut World) {
    if !world.contains_resource::<LivePatches>() {
        return;
    }
    world.resource_scope(|world, mut patches: Mut<LivePatches>| {
        let dt = world.get_resource::<Time<Real>>().map_or(0.0, |t| t.delta_secs());
        let time = world.get_resource::<Time<Real>>().map_or(0.0, |t| t.elapsed_secs());
        sync_programs(&mut patches, world.get_resource::<TarsiaRuntime>());

        // Level change: level patches restart (filters and Tarsia state).
        let level = world.get_resource::<CurrentLevel>().map_or(0, |l| l.generation);
        if patches.level_generation.is_some_and(|seen| seen != level) {
            let restart: Vec<String> = patches.running.iter().filter(|(_, p)| !p.program.persistent).map(|(n, _)| n.clone()).collect();
            for name in &restart {
                if let Some(patch) = patches.running.get_mut(name) {
                    patch.state = patch.program.new_state();
                }
            }
            if let Some(mut runtime) = world.get_resource_mut::<TarsiaRuntime>() {
                for name in &restart {
                    runtime.system_instances.remove(name);
                }
            }
        }
        patches.level_generation = Some(level);

        // The level's choice: a patch that comes into the level starts over.
        let scope = level_scope(world).map(|(_, scope)| scope);
        if scope != patches.scope {
            let before: Vec<String> = patches.running.keys().filter(|n| patches.in_level(n)).cloned().collect();
            patches.scope = scope;
            let entering: Vec<String> = patches.running.keys().filter(|n| patches.in_level(n) && !before.contains(n)).cloned().collect();
            for name in &entering {
                if let Some(patch) = patches.running.get_mut(name) {
                    patch.state = patch.program.new_state();
                }
            }
            if let Some(mut runtime) = world.get_resource_mut::<TarsiaRuntime>() {
                for name in &entering {
                    runtime.system_instances.remove(name);
                }
            }
        }

        // Disabled patches (and those of other levels): their states do not run either.
        if let Some(mut runtime) = world.get_resource_mut::<TarsiaRuntime>() {
            let names: Vec<String> = patches.running.keys().cloned().collect();
            for name in names {
                if patches.runs(&name) {
                    runtime.disabled_systems.remove(&name);
                } else {
                    runtime.disabled_systems.insert(name);
                }
            }
        }

        // 2. Evaluation.
        {
            let world_ref: &World = world;
            let analysis = world_ref.get_resource::<AudioAnalysis>();
            let clock = world_ref.get_resource::<MusicClock>();
            let structure = world_ref.get_resource::<MusicStructure>();
            let controllers = world_ref.get_resource::<Controllers>();
            let tarsia = world_ref.get_resource::<TarsiaRuntime>();
            let enabled: Vec<String> = patches.running.keys().filter(|n| patches.runs(n)).cloned().collect();
            for name in enabled {
                let patch = patches.running.get_mut(&name).expect("listed above");
                let mut host = Host { world: world_ref, patch: &name, analysis, clock, structure, controllers, tarsia, time };
                patch.program.evaluate(&mut patch.state, dt, &mut host);
            }
        }
        // Signals are fields of the patch for its states and handlers.
        if let Some(mut runtime) = world.get_resource_mut::<TarsiaRuntime>() {
            for (name, patch) in &patches.running {
                if let Some(instance) = runtime.system_instances.get_mut(name) {
                    for (def, value) in patch.program.signals.iter().zip(&patch.state.signals) {
                        instance.fields.insert(def.name.clone(), sig_to_value(*value));
                    }
                }
            }
        }

        // 3. Destinations.
        let editor = world.get_resource::<EditorState>().map(|e| e.playing);
        let applying = editor.is_none_or(|playing| playing);
        patches.applying = applying;
        // GUIDs are saved with the level, so only once the editor has opened
        // one: before that the world holds what the game code spawned at
        // Startup, which the level replaces (same names, its own GUIDs).
        let level_open = world.get_resource::<CurrentLevel>().is_some_and(|level| level.generation > 0);
        let assign_guid = editor == Some(false) && level_open;
        let registry = world.resource::<AppTypeRegistry>().clone();
        let registry = registry.read();
        let mut table = world.remove_resource::<DestinationTable>().unwrap_or_default();
        let index = NameIndex::build(world);
        let mut touched = HashSet::new();
        let mut originals = std::mem::take(&mut patches.originals);
        let mut names: Vec<String> = patches.running.keys().cloned().collect();
        names.sort();
        for name in names {
            let enabled = patches.runs(&name);
            let patch = patches.running.get_mut(&name).expect("listed above");
            patch.binds.resize(patch.program.binds.len(), BindStatus::default());
            for (i, def) in patch.program.binds.iter().enumerate() {
                let status = &mut patch.binds[i];
                match destinations::resolve(world, &def.target, &index, &mut table, &registry, assign_guid) {
                    Ok(targets) => {
                        status.error = None;
                        status.targets = targets;
                    }
                    Err(err) => {
                        status.error = Some(err);
                        status.targets.clear();
                    }
                }
                status.active = applying && enabled && !status.targets.is_empty();
                if !status.active {
                    continue;
                }
                let value = patch.state.binds.get(i).copied().unwrap_or_default();
                for target in &status.targets {
                    match destinations::write(world, target, value, &registry, &mut originals) {
                        Ok(()) => {
                            touched.insert(target.key());
                        }
                        Err(err) => status.error = Some(err),
                    }
                }
            }
        }
        // 4. What nobody writes any more goes back to its value.
        let stale: Vec<String> = originals.keys().filter(|key| !touched.contains(*key)).cloned().collect();
        for key in stale {
            if let Some(original) = originals.remove(&key) {
                destinations::restore(world, original, &registry);
            }
        }
        patches.originals = originals;
        patches.save_timer += dt;
        if patches.save_timer > 1.0 {
            patches.save_timer = 0.0;
            table.save_if_dirty();
        }
        world.insert_resource(table);
    });
}

/// Puts back every value the binds replaced (the patch runtime stops).
pub fn restore_all(world: &mut World) {
    let Some(mut patches) = world.get_resource_mut::<LivePatches>() else { return };
    let originals = std::mem::take(&mut patches.originals);
    let registry = world.resource::<AppTypeRegistry>().clone();
    let registry = registry.read();
    for (_, original) in originals {
        destinations::restore(world, original, &registry);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::destinations::LiveGuid;

    fn app_with_patch(source: &str) -> App {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default(), TransformPlugin))
            .init_resource::<LivePatches>()
            .init_resource::<CurrentLevel>()
            .init_resource::<Controllers>()
            .init_resource::<AudioAnalysis>()
            .init_resource::<MusicClock>()
            .register_type::<LiveGuid>()
            .register_type::<LevelPatches>()
            .register_type::<PointLight>()
            .register_type::<Transform>()
            .add_systems(Update, run_patches);
        let mut runtime = TarsiaRuntime::default();
        runtime.reload_source("live/test.ox", source).expect("the patch compiles");
        app.insert_resource(runtime);
        app
    }

    #[test]
    fn run_patches_has_valid_access() {
        let mut world = World::new();
        IntoSystem::into_system(run_patches).initialize(&mut world);
    }

    #[test]
    fn binds_write_and_restore() {
        let mut app = app_with_patch(
            r#"
patch Pulse {
    signal level = clock.beats() * 0.0 + 2.0
    bind Light("Wash").intensity <- level * 1000.0
    bind Entity("Ball").Transform.scale <- level
}
"#,
        );
        let light = app.world_mut().spawn((Name::new("Wash"), PointLight { intensity: 5.0, ..default() }, Transform::default())).id();
        let ball = app.world_mut().spawn((Name::new("Ball"), Transform::default())).id();
        app.update();
        app.update();
        assert_eq!(app.world().get::<PointLight>(light).unwrap().intensity, 2000.0);
        assert_eq!(app.world().get::<Transform>(ball).unwrap().scale, Vec3::splat(2.0));
        let rows = app.world().resource::<LivePatches>().rows();
        assert_eq!(rows[0].signals[0].value, vec![2.0]);
        assert!(rows[0].binds.iter().all(|b| b.active), "{rows:?}");
        assert_eq!(app.world().resource::<LivePatches>().bindings_of(light)[0].field, "PointLight.intensity");
        // Disabled: values go back.
        app.world_mut().resource_mut::<LivePatches>().disabled.insert("Pulse".into());
        app.update();
        assert_eq!(app.world().get::<PointLight>(light).unwrap().intensity, 5.0);
        assert_eq!(app.world().get::<Transform>(ball).unwrap().scale, Vec3::ONE);
        assert!(app.world().resource::<TarsiaRuntime>().disabled_systems.contains("Pulse"));
    }

    #[test]
    fn binds_drive_stage_devices() {
        let mut app = app_with_patch(
            r#"
patch Stage {
    bind Fixture("Wash 1").dimmer <- 0.25
    bind Fixture("Wash 1").color <- rgb(1.0, 0.0, 0.5)
    bind Laser("Main").shape <- 3.0
    bind Fixture("Ball").dimmer <- 1.0
}
"#,
        );
        let wash = app.world_mut().spawn((Name::new("Wash 1"), crate::stage::Fixture::default())).id();
        let laser = app.world_mut().spawn((Name::new("Main"), crate::stage::LaserProjector::default())).id();
        app.world_mut().spawn((Name::new("Ball"), Transform::default()));
        app.update();
        app.update();
        let overrides = app.world().get::<crate::stage::StageOverrides>(wash).expect("overrides on the fixture");
        assert_eq!(overrides.scalar("dimmer"), Some(0.25));
        assert_eq!(overrides.rgb("color"), Some([1.0, 0.0, 0.5]));
        assert_eq!(app.world().get::<crate::stage::Fixture>(wash).unwrap().dimmer, 1.0, "the saved settings stay as they are");
        assert_eq!(app.world().get::<crate::stage::StageOverrides>(laser).unwrap().scalar("shape"), Some(3.0));
        let rows = app.world().resource::<LivePatches>().rows();
        let ball = rows[0].binds.iter().find(|b| b.target.contains("Ball")).expect("the bind to Ball");
        assert!(ball.error.as_deref().is_some_and(|e| e.contains("not a Fixture")), "{ball:?}");
        // Disabled: the overrides go away.
        app.world_mut().resource_mut::<LivePatches>().disabled.insert("Stage".into());
        app.update();
        assert!(app.world().get::<crate::stage::StageOverrides>(wash).unwrap().values.is_empty());
    }

    #[test]
    fn editor_writes_only_while_playing_and_remembers_guids() {
        let mut app = app_with_patch("patch P { bind Light(\"Wash\").intensity <- 7.0 }");
        app.init_resource::<EditorState>();
        let light = app.world_mut().spawn((Name::new("Wash"), PointLight { intensity: 1.0, ..default() })).id();
        app.update();
        assert!(app.world().get::<LiveGuid>(light).is_none(), "no GUID before the editor opens a level");
        assert!(app.world().resource::<DestinationTable>().guids.is_empty());
        app.world_mut().resource_mut::<CurrentLevel>().changed_to(Some("levels/a.scn.ron".into()));
        app.update();
        assert_eq!(app.world().get::<PointLight>(light).unwrap().intensity, 1.0, "not while editing");
        let guid =app.world().get::<LiveGuid>(light).cloned().expect("a GUID behind the name");
        app.world_mut().resource_mut::<EditorState>().playing = true;
        app.update();
        assert_eq!(app.world().get::<PointLight>(light).unwrap().intensity, 7.0);
        // Renamed while playing: still found through the GUID.
        app.world_mut().entity_mut(light).insert(Name::new("Wash Left"));
        app.world_mut().get_mut::<PointLight>(light).unwrap().intensity = 3.0;
        app.update();
        assert_eq!(app.world().get::<PointLight>(light).unwrap().intensity, 7.0);
        assert_eq!(app.world().get::<LiveGuid>(light), Some(&guid));
        app.world_mut().resource_mut::<EditorState>().playing = false;
        app.update();
        assert_eq!(app.world().get::<PointLight>(light).unwrap().intensity, 1.0, "Stop puts back the value before the first write");
    }

    #[test]
    fn level_change_restarts_level_patches_only() {
        let mut app = app_with_patch(
            r#"
patch Level { signal n = const(10.0).slew(1.0) }
@persistent patch Game { signal n = const(10.0).slew(1.0) }
"#,
        );
        app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(std::time::Duration::from_millis(100)));
        for _ in 0..6 {
            app.update();
        }
        let value = |app: &App, name: &str| app.world().resource::<LivePatches>().running[name].state.signals[0].x();
        assert!(value(&app, "Level") > 0.3 && value(&app, "Game") > 0.3);
        app.world_mut().resource_mut::<CurrentLevel>().changed_to(Some("levels/b.scn.ron".into()));
        app.update();
        assert!(value(&app, "Level") <= 0.15, "level patch restarted: {}", value(&app, "Level"));
        assert!(value(&app, "Game") > 0.4, "persistent patch goes on");
    }

    #[test]
    fn levels_choose_their_patches() {
        let mut app = app_with_patch(
            r#"
patch A { bind Light("Wash").intensity <- 10.0 }
patch B { bind Light("Wash").range <- 3.0 }
@persistent patch Always { signal n = 1.0 }
"#,
        );
        let light = app.world_mut().spawn((Name::new("Wash"), PointLight { intensity: 1.0, range: 1.0, ..default() })).id();
        app.update();
        let get = |app: &App| *app.world().get::<PointLight>(light).unwrap();
        assert_eq!((get(&app).intensity, get(&app).range), (10.0, 3.0), "no choice: every patch runs");
        let settings = app.world_mut().spawn((Name::new(LevelPatches::ENTITY_NAME), LevelPatches { patches: vec!["A".into()] })).id();
        app.update();
        assert_eq!((get(&app).intensity, get(&app).range), (10.0, 1.0), "B is not in this level: its value goes back");
        assert_eq!(<LevelPatches as bevy::reflect::TypePath>::type_path(), LevelPatches::TYPE_PATH);
        let rows = app.world().resource::<LivePatches>().rows();
        let row = |name: &str| rows.iter().find(|r| r.name == name).unwrap().clone();
        assert!(row("A").in_level && !row("B").in_level && row("Always").in_level);
        assert!(app.world().resource::<TarsiaRuntime>().disabled_systems.contains("B"));
        app.world_mut().entity_mut(settings).insert(LevelPatches::default());
        app.update();
        assert_eq!(get(&app).range, 3.0, "an empty list runs them all again");
    }

    #[test]
    fn buses_are_destinations() {
        let mut app = app_with_patch(
            r#"
patch Mix {
    bind Bus("music").volume_db <- -12.0
    bind Bus("Music").reverb.mix <- 0.25
    bind Bus("Music").low_pass.cutoff_hz <- 500.0
}
"#,
        );
        let mut mixer = oxide_audio::AudioMixer::default();
        let reverb = oxide_audio::BusEffect::default_of("reverb").unwrap();
        mixer.config.bus_mut("Music").unwrap().effects.push(reverb);
        app.insert_resource(mixer);
        app.update();
        let mixer = app.world().resource::<oxide_audio::AudioMixer>();
        let music = mixer.config.bus("Music").unwrap();
        assert_eq!(music.volume_db, -12.0);
        assert_eq!(destinations::bus_get(music, "reverb.mix"), Some(0.25));
        assert!(!mixer.dirty, "a bind is not an edit of the mixer");
        let rows = app.world().resource::<LivePatches>().rows();
        assert!(rows[0].binds[0].active && rows[0].binds[1].active, "{rows:?}");
        assert!(rows[0].binds[2].error.as_deref().is_some_and(|e| e.contains("low_pass")), "{rows:?}");
        app.world_mut().resource_mut::<LivePatches>().disabled.insert("Mix".into());
        app.update();
        let music = app.world().resource::<oxide_audio::AudioMixer>().config.bus("Music").unwrap().clone();
        assert_eq!(music.volume_db, 0.0, "the volume goes back");
        assert_ne!(destinations::bus_get(&music, "reverb.mix"), Some(0.25));
    }

    use oxide_render::material_graph::{GraphMaterial, MaterialParameter};

    #[test]
    fn materials_are_found_by_asset_guid() {
        let guid = "0b5e1f8a-3c2d-4e6f-9a1b-7c8d9e0f1a2b";
        let content = std::env::temp_dir().join(format!("oxide_live_guid_{}", std::process::id()));
        std::fs::create_dir_all(content.join("materials")).unwrap();
        std::fs::write(content.join(".oxassets"), format!("{{\"path\":\"materials/screen.oxmat\",\"guid\":\"{guid}\"}}
")).unwrap();
        let mut app = app_with_patch(&format!(
            "patch Screen {{
    bind Material(\"screen\").param(\"hue\") <- 0.5
    bind Material(\"{guid}\").param(\"gain\") <- 2.0
}}
"
        ));
        app.register_type::<GraphMaterial>().register_type::<MaterialParameter>();
        let mut table = DestinationTable::default();
        table.content_dir = Some(content.clone());
        app.insert_resource(table);
        let screen = app.world_mut().spawn(GraphMaterial::new("materials/screen.oxmat")).id();
        app.update();
        let parameters = |app: &App| app.world().get::<GraphMaterial>(screen).unwrap().parameters.iter().map(|p| (p.name.clone(), p.value.x)).collect::<Vec<_>>();
        assert_eq!(parameters(&app), vec![("hue".to_owned(), 0.5), ("gain".to_owned(), 2.0)]);
        let key = format!("{:?}", oxide_tarsia::live::Selector::Material("screen".into()));
        assert_eq!(app.world().resource::<DestinationTable>().guids.get(&key), Some(&format!("asset:{guid}")));
        // The file is renamed (the registry follows): still found through the GUID.
        oxide_project::AssetRegistry::rename(&content, "materials/screen.oxmat", "materials/club_screen.oxmat").unwrap();
        app.world_mut().get_mut::<GraphMaterial>(screen).unwrap().material = "materials/club_screen.oxmat".into();
        app.world_mut().get_mut::<GraphMaterial>(screen).unwrap().parameters.clear();
        app.update();
        assert_eq!(parameters(&app).len(), 2, "{:?}", parameters(&app));
        let _ = std::fs::remove_dir_all(&content);
    }
}
