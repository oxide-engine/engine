//! Saved worlds (`oxide_gameplay::save`): what a save has to know of levels and of actors.
//! It is what a match has to know too: an object has the same name for the other players and
//! in a save, and what is made during play is made again in the same way.

use bevy::prelude::*;
use oxide_gameplay::mechanisms::DoorLeaf;
use oxide_gameplay::prelude::*;
use oxide_gameplay::save::{AsMade, WorldHooks};
use oxide_net::online::replicon::prelude::Replicated;
use oxide_net::{ObjectId, OnlyHere, StillPlace};
use oxide_physics::RigidBody;
use oxide_protocol::LaunchArgs;
use oxide_remote::{CurrentLevel, EditorOnly};

use super::{GoneObjects, MadeActor, PlayedLevel};
use crate::actors::{Actor, ActorState};

/// Every how many minutes a world that a server keeps is saved.
const SERVER_SAVES_EVERY: f32 = 5.0;

pub(super) fn plugin(app: &mut App, launch: &LaunchArgs) {
    app.insert_resource(WorldHooks { name, level, open, build, settle });
    let mut policy = app.world_mut().get_resource_or_init::<SavePolicy>();
    policy.exclude.extend(["oxide_runtime::net::scripts::ScriptFields", "oxide_runtime::net::world_times::WorldTimes", "oxide_runtime::actors::ActorPart"].map(str::to_owned));
    // The hour, the day and the weather go on from where they were.
    policy.include.extend(["oxide_render::sky::Sky", "oxide_runtime::net::scripts::SavedScript", "oxide_runtime::net::scripts::SavedSystems"].map(str::to_owned));

    if let Some(slot) = launch.world.clone() {
        let mut settings = app.world_mut().get_resource_or_init::<SaveSettings>();
        settings.autosave_slot = slot;
        if settings.autosave_minutes <= 0.0 {
            settings.autosave_minutes = SERVER_SAVES_EVERY;
        }
        // Not before the world is open: it would be written over with one where nothing happened.
        let every = std::mem::take(&mut settings.autosave_minutes);
        app.insert_resource(TheWorld { every, state: WorldState::default() })
            .add_systems(Update, open_the_world)
            .add_systems(Last, save_at_the_end)
            .add_observer(the_world_is_open);
    }
}

/// The world of `--oxide-world`.
#[derive(Resource)]
struct TheWorld {
    /// How often it is saved, once it is open.
    every: f32,
    state: WorldState,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum WorldState {
    #[default]
    NotYet,
    /// The match was asked to begin.
    Beginning,
    Opening,
    Open,
}

/// When the match has begun: before, a new match would begin over it.
fn open_the_world(
    state: Res<State<GameState>>,
    mut settings: ResMut<SaveSettings>,
    mut world: ResMut<TheWorld>,
    mut requests: MessageWriter<SaveRequest>,
    mut flow: MessageWriter<GameFlow>,
) {
    if matches!(world.state, WorldState::Opening | WorldState::Open) {
        return;
    }
    if *state.get() != GameState::Playing {
        // A game with a menu: nobody is there to press the button.
        if world.state == WorldState::NotYet {
            world.state = WorldState::Beginning;
            flow.write(GameFlow::StartMatch);
        }
        return;
    }
    let slot = &settings.autosave_slot;
    if settings.directory.join(format!("{slot}.oxsave")).exists() {
        requests.write(SaveRequest::load(slot.clone()));
        world.state = WorldState::Opening;
    } else {
        info!("save: \"{slot}\" is a new world");
        settings.autosave_minutes = world.every;
        world.state = WorldState::Open;
    }
}

/// A world that cannot be opened is not written over: the program closes, and it is still
/// there for whoever finds out why.
fn the_world_is_open(loaded: On<LoadFinished>, mut settings: ResMut<SaveSettings>, mut world: ResMut<TheWorld>, mut exit: MessageWriter<AppExit>) {
    if world.state != WorldState::Opening || loaded.slot != settings.autosave_slot {
        return;
    }
    match &loaded.result {
        Ok(_) => {
            settings.autosave_minutes = world.every;
            world.state = WorldState::Open;
        }
        Err(err) => {
            error!("save: the world \"{}\" cannot be opened, and the game closes without touching it: {err}", loaded.slot);
            exit.write(AppExit::error());
        }
    }
}

fn save_at_the_end(world: &mut World) {
    if world.resource::<Messages<AppExit>>().is_empty() || world.resource::<TheWorld>().state != WorldState::Open {
        return;
    }
    let slot = world.resource::<SaveSettings>().autosave_slot.clone();
    match oxide_gameplay::save::save_now(world, &slot, "") {
        Ok(info) => info!("save: saved \"{slot}\" ({} entities) before closing", info.entities),
        Err(err) => error!("save: \"{slot}\" could not be saved before closing: {err}"),
    }
}

// ---- what a save asks

type MovedByPlay = (Without<ObjectId>, Without<Replicated>, Without<OnlyHere>, Without<StillPlace>, Without<DoorLeaf>, Without<EditorOnly>, Without<ControlledBy>);

fn name(world: &mut World) {
    // As when a match with others is open.
    let bodies: Vec<Entity> =
        world.query_filtered::<(Entity, &RigidBody), MovedByPlay>().iter(world).filter(|(_, body)| **body != RigidBody::Static).map(|(entity, _)| entity).collect();
    for body in bodies {
        world.entity_mut(body).insert(Replicated);
    }
    super::name_all(world, &mut false);
    #[cfg(feature = "tarsia")]
    super::scripts::write_down(world);
}

fn level(world: &World) -> String {
    match world.get_resource::<PlayedLevel>() {
        Some(play) => play.level.clone(),
        None => world.get_resource::<CurrentLevel>().and_then(|level| level.path.clone()).unwrap_or_default(),
    }
}

fn open(world: &mut World, level: &str) -> Result<(), String> {
    let played = world.get_resource::<PlayedLevel>().filter(|play| play.level == level).map(|play| play.file.clone());
    match played {
        // As it was in the editor when Play began.
        Some(file) => {
            let text = std::fs::read_to_string(&file).map_err(|err| format!("{}: {err}", file.display()))?;
            crate::scene::replace_scene(world, &text, level)?;
            world.get_resource_or_init::<CurrentLevel>().changed_to(Some(level.to_owned()));
            Ok(())
        }
        None => crate::level::open_level(world, level).map(|_| ()),
    }
}

fn build(world: &mut World, entity: Entity) {
    world.entity_mut(entity).insert(Replicated);
    let Some(made) = world.get::<MadeActor>(entity).cloned() else { return };
    if world.get::<ActorState>(entity).is_some() {
        return;
    }
    if world.get::<Transform>(entity).is_none() {
        world.entity_mut(entity).insert(made.at);
    }
    world.entity_mut(entity).insert(Actor { actor: made.actor.clone(), changes: made.changes });
    if let Err(err) = crate::actors::instance::make(world, entity) {
        warn!("save: {} cannot be made again: {err}", made.actor);
        return;
    }
    mark(world, entity);
    super::name_parts(world);
}

/// Until now it was as its actor says.
pub(super) fn mark(world: &mut World, root: Entity) {
    if let Some(ticks) = world.entity(root).get_change_ticks::<ActorState>() {
        world.entity_mut(root).insert(AsMade { root, part: String::new(), until: ticks.added });
    }
}

fn settle(world: &mut World) {
    let gone = world.resource::<GoneObjects>().objects.clone();
    let gone: std::collections::HashSet<u64> = gone.into_iter().collect();
    let away: Vec<Entity> = world.query::<(Entity, &ObjectId)>().iter(world).filter(|(_, id)| gone.contains(&id.0)).map(|(entity, _)| entity).collect();
    super::replacing(world, true);
    for entity in away {
        if let Ok(entity) = world.get_entity_mut(entity) {
            entity.despawn();
        }
    }
    super::replacing(world, false);
    #[cfg(feature = "tarsia")]
    super::scripts::read_systems(world);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systems_have_no_access_conflicts() {
        IntoSystem::into_system(open_the_world).initialize(&mut World::new());
        IntoSystem::into_system(save_at_the_end).initialize(&mut World::new());
        World::new().add_observer(the_world_is_open);
    }
}
