//! The people of a saved world. Each has their own things under an identity that is the same
//! every time they play: who leaves, or was away when the world was opened again, finds
//! their character where they left it, with what it had.

use std::collections::BTreeMap;

use bevy::prelude::*;
use oxide_net::Role;

use super::file::{SavedEntity, SavedPlayer};
#[cfg(feature = "online")]
use super::world::Memory;
use super::world::{Applying, AsMade, WorldHooks};
use super::LoadReport;
use crate::player::{Controls, LocalPlayer, PlayerState};

/// Who has played in this world and is not here now, by identity.
#[derive(Resource, Clone, Debug, Default)]
pub struct AwayPlayers(pub BTreeMap<String, SavedPlayer>);

/// The identity of a player in a save.
pub(super) fn key_of(world: &World, player: Entity) -> String {
    #[cfg(feature = "online")]
    if let Some(identity) = world.get::<crate::online::PlayerIdentity>(player) {
        return format!("{:016x}", identity.0);
    }
    // Who sits here: the person of this machine, and who plays beside them.
    let number = world.get::<PlayerState>(player).map_or(0, |player| player.number);
    let before = world
        .try_query_filtered::<&PlayerState, With<LocalPlayer>>()
        .map_or(0, |mut here| here.iter(world).filter(|other| other.number < number).count());
    #[cfg(feature = "online")]
    let me = world.get_resource::<oxide_net::online::WhoIAm>().map_or_else(|| "here".to_owned(), |me| format!("{:016x}", me.identity));
    #[cfg(not(feature = "online"))]
    let me = "here".to_owned();
    if before == 0 { me } else { format!("{me}-{}", before + 1) }
}

/// Somebody leaves: what they had stays in the world.
#[cfg(feature = "online")]
pub(crate) fn remember(world: &mut World, player: Entity) {
    if !world.contains_resource::<Memory>() || world.get::<PlayerState>(player).is_none() {
        return;
    }
    if let Some(hooks) = world.get_resource::<WorldHooks>().copied() {
        (hooks.name)(world);
    }
    let key = key_of(world, player);
    let saved = world.resource_scope(|world, mut memory: Mut<Memory>| memory.player(world, player));
    if let Some(saved) = saved {
        world.resource_mut::<AwayPlayers>().0.insert(key, saved);
    }
}

/// A new match: nobody finds anything of the last one.
pub(crate) fn forget(away: &mut AwayPlayers) {
    away.0.clear();
}

/// Everybody of the save is away until they have their things back.
pub(super) fn expect(world: &mut World, mut players: BTreeMap<String, SavedPlayer>, host: &str) {
    // The world of another person, or of another machine: who opens it goes on from where
    // whoever saved it was.
    let first = world.query_filtered::<(&PlayerState, Entity), With<LocalPlayer>>().iter(world).min_by_key(|(player, _)| player.number).map(|(_, entity)| entity);
    if let Some(first) = first {
        let me = key_of(world, first);
        if !players.contains_key(&me)
            && let Some(theirs) = players.remove(host)
        {
            players.insert(me, theirs);
        }
    }
    world.resource_mut::<AwayPlayers>().0 = players;
}

pub(super) fn somebody_is_expected(away: Res<AwayPlayers>, role: Option<Res<Role>>) -> bool {
    !away.0.is_empty() && role.is_none_or(|role| role.has_authority())
}

/// Who is here gets back what is theirs, the character as soon as there is one.
pub(super) fn give_back(world: &mut World) {
    let here: Vec<(Entity, Option<Entity>)> =
        world.query_filtered::<(Entity, Option<&Controls>), With<PlayerState>>().iter(world).map(|(player, controls)| (player, controls.and_then(Controls::pawn))).collect();
    let mut named = false;
    for (player, pawn) in here {
        let key = key_of(world, player);
        let Some(mut saved) = world.resource_mut::<AwayPlayers>().0.remove(&key) else { continue };
        let registry = world.resource::<AppTypeRegistry>().clone();
        let registry = registry.read();
        // The steps are those of now: what a player has does not hang on them.
        let applying = Applying { registry: &registry, here: default(), later: 0 };
        let mut report = LoadReport::default();
        if !saved.here {
            // The number and the name are of this match.
            let now = world.get::<PlayerState>(player).cloned();
            let own = SavedEntity { id: saved.name.clone(), components: saved.components.clone(), ..default() };
            applying.put(world, player, &own, &mut report);
            if let (Some(now), Some(mut state)) = (now, world.get_mut::<PlayerState>(player)) {
                (state.number, state.name, state.ping_ms) = (now.number, now.name, now.ping_ms);
            }
            saved.here = true;
        }
        let name = saved.name.clone();
        match pawn {
            _ if saved.pawn.is_empty() => {}
            None => {
                world.resource_mut::<AwayPlayers>().0.insert(key, saved);
            }
            Some(pawn) => {
                if !std::mem::replace(&mut named, true)
                    && let Some(hooks) = world.get_resource::<WorldHooks>().copied()
                {
                    (hooks.name)(world);
                }
                let mut pieces: BTreeMap<String, Entity> =
                    world.query::<(Entity, &AsMade)>().iter(world).filter(|(_, made)| made.root == pawn).map(|(entity, made)| (made.part.clone(), entity)).collect();
                pieces.insert(String::new(), pawn);
                for piece in &saved.pawn {
                    match pieces.get(&piece.id) {
                        Some(entity) => applying.put(world, *entity, piece, &mut report),
                        None => report.skipped.push(format!("the character has no piece {}", piece.id)),
                    }
                }
                info!("save: {name} is back ({} values)", report.values);
            }
        }
        for reason in &report.skipped {
            warn!("save: {name}: {reason}");
        }
    }
}
