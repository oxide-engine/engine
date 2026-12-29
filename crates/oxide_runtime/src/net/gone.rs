//! What the match has taken away: objects that every machine has from the level, and that are
//! not there any more. Who comes later has to know it too.
//!
//! The list only gets longer, and with it a coin more would send all the coins of a world: the
//! server says to each client all of it once, and then what is new.

use bevy::platform::collections::{HashMap, HashSet};
use bevy::prelude::*;
use oxide_net::id::ObjectIds;
use oxide_net::online::replicon::prelude::*;
use oxide_net::online::{MatchLevel, PlaceSystems};
use oxide_net::{ObjectId, Role};
use serde::{Deserialize, Serialize};

use super::Replacing;
use crate::actors::ActorPart;

/// The objects of the level that the match has taken away.
#[derive(Resource, Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Resource, Default)]
pub struct GoneObjects {
    pub objects: Vec<u64>,
}

/// To a client: objects that the match has taken away.
#[derive(Event, Serialize, Deserialize, Clone, Debug)]
struct Gone {
    /// Of the level, in the match.
    generation: u32,
    /// All of them until now, and not only the new ones.
    all: bool,
    objects: Vec<u64>,
}

/// On the server, on the entity of a client: how much of the list it has.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq)]
struct Told {
    generation: u32,
    count: usize,
}

pub(super) fn plugin(app: &mut App) {
    app.register_type::<GoneObjects>()
        .init_resource::<GoneObjects>()
        .add_server_event::<Gone>(Channel::Ordered)
        .add_observer(taken_away)
        .add_observer(hear)
        .add_systems(PostUpdate, tell.before(ServerSystems::Send).after(super::follow_level).run_if(in_state(ServerState::Running)))
        .add_systems(PreUpdate, take_away.after(PlaceSystems::Show).run_if(super::is_client));
}

/// An object of the level that is no more.
#[allow(clippy::too_many_arguments)]
fn taken_away(
    removed: On<Remove<ObjectId>>,
    ids: Query<&ObjectId>,
    parts: Query<&ActorPart>,
    role: Res<Role>,
    replacing: Option<Res<Replacing>>,
    editor: Option<Res<crate::EditorState>>,
    gone: Option<ResMut<GoneObjects>>,
    mut commands: Commands,
) {
    if !role.has_authority() || replacing.is_some() || editor.is_some_and(|editor| !editor.playing) {
        return;
    }
    let Ok(id) = ids.get(removed.entity).copied() else { return };
    if !id.is_made() {
        gone.into_iter().for_each(|mut gone| gone.objects.push(id.0));
        return;
    }
    // A piece of an actor made during play, when the actor stays: whoever makes it again,
    // from its file, must take that piece away.
    if let Ok(root) = parts.get(removed.entity).map(|part| part.instance) {
        commands.queue(move |world: &mut World| {
            if world.get_entity(root).is_ok_and(|root| root.contains::<ObjectId>()) {
                world.resource_mut::<GoneObjects>().objects.push(id.0);
            }
        });
    }
}

fn tell(gone: Res<GoneObjects>, level: Res<MatchLevel>, clients: Query<(Entity, Option<&Told>), With<AuthorizedClient>>, mut commands: Commands) {
    let now = Told { generation: level.generation, count: gone.objects.len() };
    for (client, told) in &clients {
        if told == Some(&now) {
            continue;
        }
        // Another level, or another match in it: what it knew is not true any more.
        let known = told.filter(|told| told.generation == now.generation && told.count <= now.count).map(|told| told.count);
        let news = Gone { generation: now.generation, all: known.is_none(), objects: gone.objects[known.unwrap_or(0)..].to_vec() };
        commands.entity(client).insert(now);
        commands.server_trigger(ToClients { targets: SendTargets::Single(ClientId::Client(client)), message: news });
    }
}

fn hear(news: On<Gone>, role: Res<Role>, level: Res<MatchLevel>, mut gone: ResMut<GoneObjects>) {
    if *role != Role::Client || news.generation != level.generation || (news.objects.is_empty() && gone.objects.is_empty()) {
        return;
    }
    if news.all {
        gone.objects.clear();
    }
    gone.objects.extend(&news.objects);
}

/// On a client: the objects that are here go, and those that come later too: the piece of an
/// actor that is built now, the object of a part of the world that is loaded now.
fn take_away(gone: Res<GoneObjects>, ids: Res<ObjectIds>, new: Query<(Entity, &ObjectId), Added<ObjectId>>, mut known: Local<HashSet<u64>>, mut commands: Commands) {
    if gone.is_changed() {
        *known = gone.objects.iter().copied().collect();
        for entity in gone.objects.iter().filter_map(|id| ids.entity(ObjectId(*id))) {
            commands.entity(entity).try_despawn();
        }
    }
    if known.is_empty() {
        return;
    }
    for (entity, _) in new.iter().filter(|(_, id)| known.contains(&id.0)) {
        commands.entity(entity).try_despawn();
    }
}

/// Actors of the level are back with all their pieces, as their files say: those that play had
/// destroyed go again. `all` are the actors and the pieces.
pub(crate) fn take_gone_pieces(world: &mut World, all: &mut Vec<Entity>) {
    let Some(gone) = world.get_resource::<GoneObjects>().filter(|gone| !gone.objects.is_empty()) else { return };
    // They are few, and what a long match has taken away can be a lot.
    let pieces: HashMap<u64, Entity> = all.iter().filter(|entity| world.get::<ActorPart>(**entity).is_some()).filter_map(|entity| Some((world.get::<ObjectId>(*entity)?.0, *entity))).collect();
    let gone: Vec<Entity> = gone.objects.iter().filter_map(|id| pieces.get(id).copied()).collect();
    if gone.is_empty() {
        return;
    }
    super::replacing(world, true);
    for entity in gone {
        if let Ok(entity) = world.get_entity_mut(entity) {
            entity.despawn();
        }
    }
    super::replacing(world, false);
    all.retain(|entity| world.get_entity(*entity).is_ok());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systems_have_no_access_conflicts() {
        IntoSystem::into_system(tell).initialize(&mut World::new());
        IntoSystem::into_system(take_away).initialize(&mut World::new());
        let mut world = World::new();
        world.add_observer(taken_away);
        world.add_observer(hear);
    }
}
