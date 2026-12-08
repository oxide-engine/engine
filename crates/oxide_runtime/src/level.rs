//! Runtime level change, minimal version (`docs/live.md`, "Tra un livello e
//! l'altro"): `level.open` from Rust ([`LevelRequests::open`]), Tarsia
//! (`level.open("levels/club_2.scn.ron", next_bar)`) and the control API
//! (`oxide.level.open`).
//!
//! The entities of the current level are replaced by those of the new one
//! (like opening it in the editor). What belongs to the game goes on:
//! resources (the musical clock, the music player, the audio analysis),
//! `@persistent` patches and their filter state. Level patches restart.
//! The change can wait for the next beat or bar of the clock.
//!
//! Transitions (fades of the outputs) and level streaming come later.

use bevy::prelude::*;
use bevy::remote::BrpResult;
use oxide_protocol::live::{self as protocol, LevelOpen, LevelState, Quantize};
use oxide_remote::{CurrentLevel, OxideRemotePlugin, internal_error, invalid_params, parse_params};
use serde_json::Value;

/// Level changes asked and not done yet.
#[derive(Resource, Default, Debug)]
pub struct LevelRequests {
    pending: Option<(String, Quantize)>,
    /// The clock beat a quantised change waits for.
    target: Option<f64>,
    pub error: Option<String>,
}

impl LevelRequests {
    /// Opens a level of the Content (`.scn.ron`) at the end of this frame,
    /// or on the next beat or bar of the clock.
    pub fn open(&mut self, path: impl Into<String>, at: Quantize) {
        self.pending = Some((path.into().replace('\\', "/"), at));
        self.target = None;
        self.error = None;
    }

    pub fn pending(&self) -> Option<&str> {
        self.pending.as_ref().map(|(path, _)| path.as_str())
    }
}

pub(crate) fn register(plugin: OxideRemotePlugin) -> OxideRemotePlugin {
    plugin.with_method(protocol::methods::LEVEL_OPEN, open_method).with_method(protocol::methods::LEVEL, current_method)
}

pub(crate) fn plugin(app: &mut App) {
    app.init_resource::<LevelRequests>().add_systems(Last, process_level_requests);
}

fn state(world: &World) -> LevelState {
    let level = world.get_resource::<CurrentLevel>().cloned().unwrap_or_default();
    LevelState {
        path: level.path,
        generation: level.generation,
        pending: world.get_resource::<LevelRequests>().and_then(|r| r.pending().map(str::to_owned)),
    }
}

fn open_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: LevelOpen = parse_params(params)?;
    let path = request.path.trim().replace('\\', "/");
    if !path.ends_with(".scn.ron") {
        return Err(invalid_params("`path`: a level of the Content (`.scn.ron`)"));
    }
    if let Some(assets) = world.get_resource::<crate::assets::ProjectAssets>()
        && !assets.contains(&path)
    {
        return Err(invalid_params(format!("no level {path} in the project")));
    }
    world.resource_mut::<LevelRequests>().open(path, request.at);
    serde_json::to_value(state(world)).map_err(|err| internal_error(err.to_string()))
}

fn current_method(In(_): In<Option<Value>>, world: &mut World) -> BrpResult {
    serde_json::to_value(state(world)).map_err(|err| internal_error(err.to_string()))
}

/// The clock position and the beat a quantised change waits for.
#[cfg(feature = "audio")]
fn clock_ready(world: &World, at: Quantize, target: &mut Option<f64>) -> bool {
    let Some(clock) = world.get_resource::<oxide_audio::MusicClock>() else { return true };
    if !clock.playing {
        return true;
    }
    let goal = *target.get_or_insert_with(|| match at {
        Quantize::NextBeat => clock.next_beat(),
        Quantize::NextBar => clock.next_bar(),
        Quantize::Now | Quantize::End => clock.beats(),
    });
    clock.beats() >= goal - 1e-6
}

#[cfg(not(feature = "audio"))]
fn clock_ready(_: &World, _: Quantize, _: &mut Option<f64>) -> bool {
    true
}

/// `Last`: the change happens between two frames.
pub(crate) fn process_level_requests(world: &mut World) {
    let Some(mut requests) = world.remove_resource::<LevelRequests>() else { return };
    if let Some((path, at)) = requests.pending.clone()
        && clock_ready(world, at, &mut requests.target)
    {
        requests.pending = None;
        requests.target = None;
        match open_level(world, &path) {
            Ok(count) => info!("level {path} opened ({count} entities)"),
            Err(err) => {
                error!("cannot open the level {path}: {err}");
                requests.error = Some(err);
            }
        }
    }
    world.insert_resource(requests);
}

/// Replaces the entities of the level now. Returns how many were created.
pub fn open_level(world: &mut World, path: &str) -> Result<usize, String> {
    let text = match world.get_resource::<crate::assets::ProjectAssets>() {
        Some(assets) => assets.read(path).map_err(|err| format!("{err:#}")).and_then(|bytes| String::from_utf8(bytes).map_err(|err| err.to_string()))?,
        None => std::fs::read_to_string(path).map_err(|err| format!("{path}: {err}"))?,
    };
    let count = crate::scene::replace_scene(world, &text)?;
    world.get_resource_or_init::<CurrentLevel>().changed_to(Some(path.to_owned()));
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn level_requests_have_valid_access() {
        let mut world = World::new();
        IntoSystem::into_system(process_level_requests).initialize(&mut world);
    }

    #[test]
    fn open_keeps_the_latest_request() {
        let mut requests = LevelRequests::default();
        requests.open("levels\\a.scn.ron", Quantize::NextBar);
        requests.open("levels/b.scn.ron", Quantize::Now);
        assert_eq!(requests.pending(), Some("levels/b.scn.ron"));
    }
}
