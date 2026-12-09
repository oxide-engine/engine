//! The Live module of OxideEngine (`docs/live.md`): 3D scenes that react to
//! music and controllers.
//!
//! This crate is behind the `live` feature of `oxide_runtime`; the rest of
//! the module lives where it serves games too:
//!
//! - `oxide_audio`: audio analysis ([`oxide_audio::AudioAnalysis`]), the
//!   musical clock ([`oxide_audio::MusicClock`]) and the music player
//!   ([`oxide_audio::MusicPlayer`]);
//! - `oxide_tarsia`: the `patch`/`signal`/`bind` language, its checks and the
//!   compiled [`oxide_tarsia::live::PatchProgram`];
//! - `oxide_runtime`: runtime level change (`level.open`).
//!
//! Here:
//!
//! - [`controllers`]: MIDI (midir) and OSC (rosc) input, named controls,
//!   MIDI learn, MIDI clock in;
//! - [`clock_out`]: MIDI clock out, so other gear follows the engine clock;
//! - [`patches`]: signals and binds evaluated every frame;
//! - [`destinations`]: where binds write, with GUIDs behind the names;
//! - [`brp`]: `oxide.live.*` methods for the editor and the control API;
//! - [`stage`]: the virtual stage (DMX fixtures, projectors, screens,
//!   simulated lasers);
//! - [`outputs`]: extra windows on monitors and projectors with warp and
//!   blend, Spout, recording, show mode;
//! - [`capture`]: cameras of the level rendered into textures (stage and
//!   outputs);
//! - Tarsia natives `midi.*` and `osc.*` for states and handlers.

pub mod brp;
pub mod capture;
pub mod clock_out;
pub mod controllers;
pub mod destinations;
pub mod outputs;
pub mod patches;
pub mod stage;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use bevy::prelude::*;
use oxide_cvar::{CvarAppExt, CvarHelp, CvarRange};
use oxide_tarsia::bevy_runtime::{NativeHook, TarsiaNativeHooks};
use oxide_tarsia::vm::Value;

pub use brp::{live_state, register_methods};
pub use controllers::{Controllers, Inbox, InputPorts, RawMessage, Source};
pub use destinations::{DestinationTable, LiveGuid};
pub use patches::{LevelPatches, LivePatches};

/// Settings of the Live inputs, as console variables (`live.*`).
#[derive(Resource, Reflect, Clone, Debug)]
#[reflect(Resource)]
pub struct LiveSettings {
    #[reflect(@CvarRange::new(0.0, 65535.0), @CvarHelp("UDP port where OSC messages arrive (0 = off)."))]
    pub osc_port: u16,
    #[reflect(@CvarHelp("Listen for OSC from other devices on the network, not only from this computer."))]
    pub osc_lan: bool,
    #[reflect(@CvarHelp("Open every MIDI input when the game starts."))]
    pub midi_autoconnect: bool,
    #[reflect(@CvarHelp("MIDI output port (name or part of it) that receives MIDI clock, Start, Stop and Song Position from the engine clock; empty = off."))]
    pub midi_clock_out: String,
}

impl Default for LiveSettings {
    fn default() -> Self {
        Self { osc_port: 9000, osc_lan: false, midi_autoconnect: false, midi_clock_out: String::new() }
    }
}

/// Inputs, patches, destinations. Add it with `oxide_audio` and Tarsia.
pub struct OxideLivePlugin;

impl Plugin for OxideLivePlugin {
    fn build(&self, app: &mut App) {
        app.register_type::<LiveGuid>()
            .register_type::<LevelPatches>()
            .register_cvars::<LiveSettings>("live")
            .init_resource::<Inbox>()
            .init_resource::<Controllers>()
            .init_resource::<InputPorts>()
            .init_resource::<clock_out::ClockOut>()
            .init_resource::<LivePatches>()
            .init_resource::<DestinationTable>()
            .init_resource::<capture::CameraCaptures>()
            .add_systems(PostStartup, controllers::open_inputs)
            .add_systems(
                PreUpdate,
                (controllers::pump_controllers, publish_natives, clock_out::publish_clock).chain().after(oxide_audio::AudioAnalysisSystems),
            )
            .add_systems(Update, patches::run_patches)
            .add_systems(Update, capture::maintain_captures.after(patches::run_patches))
            .add_plugins((stage::StagePlugin, outputs::OutputsPlugin));
    }
}

/// Where the project's Content is (to save mappings and destinations).
pub fn set_content_dir(world: &mut World, dir: Option<PathBuf>) {
    if let Some(mut controllers) = world.get_resource_mut::<Controllers>() {
        controllers.content_dir = dir.clone();
    }
    if let Some(mut content) = world.get_resource_mut::<stage::StageContent>() {
        content.0 = dir.clone();
    }
    if let Some(mut outputs) = world.get_resource_mut::<outputs::Outputs>() {
        outputs.set_content_dir(dir.clone());
    }
    if let Some(mut table) = world.get_resource_mut::<DestinationTable>() {
        table.content_dir = dir;
        table.load();
    }
}

/// Values of the controllers for the Tarsia natives (read at the fixed tick).
#[derive(Default)]
struct ControllerSnapshot {
    values: HashMap<String, f32>,
}

/// `midi.cc(channel, number)`, `midi.note(channel, note)`, `midi.bend(channel)`,
/// `midi.control(name)`, `osc.get(address, index)` for states and handlers.
fn publish_natives(controllers: Res<Controllers>, hooks: Option<ResMut<TarsiaNativeHooks>>) {
    let Some(mut hooks) = hooks else { return };
    let mut snapshot = ControllerSnapshot::default();
    for (name, source) in &controllers.mappings {
        snapshot.values.insert(format!("control:{}", name.to_ascii_lowercase()), controllers.source(source));
    }
    let snapshot = Arc::new(snapshot);
    let controllers_copy = Arc::new(ControllerValues::from(&*controllers));
    let midi: NativeHook = {
        let values = controllers_copy.clone();
        let snapshot = snapshot.clone();
        Arc::new(move |name: &str, args: &[Value]| {
            let int = |i: usize, default: i64| args.get(i).map(Value::as_i64).unwrap_or(default).clamp(0, 127) as u8;
            Some(Value::Float(match name {
                "midi.cc" => values.cc.get(&(int(0, 1), int(1, 0))).copied().unwrap_or(0.0),
                "midi.note" => values.notes.get(&(int(0, 1), int(1, 0))).copied().unwrap_or(0.0),
                "midi.bend" => values.bend.get(&int(0, 1)).copied().unwrap_or(0.0),
                "midi.control" | "osc.control" => match args.first() {
                    Some(Value::String(control)) => snapshot.values.get(&format!("control:{}", control.to_ascii_lowercase())).copied().unwrap_or(0.0),
                    _ => 0.0,
                },
                _ => return None,
            }))
        })
    };
    let osc: NativeHook = {
        let values = controllers_copy;
        let midi = midi.clone();
        Arc::new(move |name: &str, args: &[Value]| match name {
            "osc.get" | "osc.value" => {
                let Some(Value::String(address)) = args.first() else { return Some(Value::Float(0.0)) };
                let index = args.get(1).map(Value::as_i64).unwrap_or(0).max(0) as usize;
                Some(Value::Float(values.osc.get(address).and_then(|a| a.get(index)).copied().unwrap_or(0.0)))
            }
            "osc.control" => midi(name, args),
            _ => None,
        })
    };
    hooks.natives.insert("midi".into(), midi);
    hooks.natives.insert("osc".into(), osc);
}

/// A copy of the raw values for the natives.
struct ControllerValues {
    cc: HashMap<(u8, u8), f32>,
    notes: HashMap<(u8, u8), f32>,
    bend: HashMap<u8, f32>,
    osc: HashMap<String, Vec<f32>>,
}

impl From<&Controllers> for ControllerValues {
    fn from(controllers: &Controllers) -> Self {
        let (cc, notes, bend, osc) = controllers.raw_values();
        Self { cc, notes, bend, osc }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_systems_have_valid_access() {
        let mut world = World::new();
        IntoSystem::into_system(publish_natives).initialize(&mut world);
        IntoSystem::into_system(controllers::pump_controllers).initialize(&mut world);
        IntoSystem::into_system(controllers::open_inputs).initialize(&mut world);
        IntoSystem::into_system(clock_out::publish_clock).initialize(&mut world);
        IntoSystem::into_system(patches::run_patches).initialize(&mut world);
    }

    #[test]
    fn natives_read_controllers() {
        let mut app = App::new();
        app.init_resource::<Controllers>().init_resource::<TarsiaNativeHooks>().add_systems(Update, publish_natives);
        app.world_mut().resource_mut::<Controllers>().receive(&RawMessage::Midi(vec![0xB0, 7, 127]), 0.0, None);
        app.world_mut().resource_mut::<Controllers>().receive(&RawMessage::Osc { address: "/x".into(), args: vec![0.5] }, 0.0, None);
        app.update();
        let hooks = app.world().resource::<TarsiaNativeHooks>();
        assert_eq!(hooks.natives["midi"]("midi.cc", &[Value::Int(1), Value::Int(7)]), Some(Value::Float(1.0)));
        assert_eq!(hooks.natives["osc"]("osc.get", &[Value::String("/x".into())]), Some(Value::Float(0.5)));
        assert_eq!(hooks.natives["midi"]("midi.unknown", &[]), None);
    }
}
