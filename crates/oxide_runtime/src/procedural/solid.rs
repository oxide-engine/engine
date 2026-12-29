//! What a graph made is solid near the bodies that move, and only there: a wood of a hundred
//! thousand trees is too much for the physics, and nobody runs into most of them.

use std::collections::{HashMap, HashSet};

use bevy::ecs::entity::EntityHashMap;
use bevy::prelude::*;
use oxide_physics::{ModelCollider, RigidBody};
use oxide_procedural::Area;
use oxide_remote::EditorOnly;
use oxide_remote::editor::EditorState;

use super::{Procedural, transform_of};
use crate::assets::ProjectAssets;
use crate::collision::ModelCollisions;

type Bodies = (Entity, &'static GlobalTransform, &'static RigidBody);

/// Side of the squares that become solid, in metres.
const SIDE: f32 = 32.0;
/// How near to one a body is when it does, and how far it goes in half a second.
const NEAR: f32 = 24.0;
const AHEAD: f32 = 0.5;
/// How often it is looked at (s).
const EVERY: f32 = 0.1;
/// How long one stays when nobody is near any more (s).
const STAYS: f32 = 5.0;

/// The shapes of a model that a graph put somewhere.
#[derive(Component)]
pub(super) struct ProceduralCollision;

#[derive(Default)]
pub(super) struct Solid {
    looked: f32,
    /// Where the bodies were.
    were: EntityHashMap<Vec2>,
    /// Until when each square stays, and what is in it.
    squares: HashMap<(Entity, IVec2), Square>,
    /// There are others than when it was last asked.
    pub others: bool,
}

struct Square {
    until: f32,
    /// The objects changed: it is made again.
    stale: bool,
    models: Vec<Entity>,
}

impl Solid {
    /// The places that have to be made for an object because somebody is there, also where nobody
    /// looks.
    pub fn areas(&self, content: Entity) -> impl Iterator<Item = Area> {
        self.squares.keys().filter(move |(of, _)| *of == content).map(|(_, place)| super::area_of(*place, SIDE))
    }

    /// What the object made is another thing now.
    pub fn changed(&mut self, content: Entity) {
        self.squares.iter_mut().filter(|((of, _), _)| *of == content).for_each(|(_, square)| square.stale = true);
    }

    /// The object is not there any more.
    pub fn forget(&mut self, content: Entity) {
        self.changed(content);
        self.squares.iter_mut().filter(|((of, _), _)| *of == content).for_each(|(_, square)| square.until = 0.0);
    }
}

fn clear(world: &mut World, models: Vec<Entity>) {
    for model in models {
        if let Ok(model) = world.get_entity_mut(model) {
            model.despawn();
        }
    }
}

impl Procedural {
    pub(super) fn follow_solid(&mut self, world: &mut World) {
        let now = world.resource::<Time<Real>>().elapsed_secs();
        if now >= self.solid.looked && now - self.solid.looked < EVERY && self.solid.squares.values().all(|square| !square.stale) {
            return;
        }
        let elapsed = (now - self.solid.looked).max(1e-3);
        self.solid.looked = now;
        // Nobody moves while the level is edited.
        let plays = world.get_resource::<EditorState>().is_none_or(|editor| editor.playing);
        let near = if plays && !self.contents.is_empty() { self.solid.near(world, elapsed) } else { HashSet::new() };
        for (entity, content) in &self.contents {
            if !content.layers.iter().any(|layer| layer.models.collision) {
                continue;
            }
            let bounds = content.bounds.grown(SIDE);
            for place in near.iter().filter(|place| bounds.has((place.as_vec2() + 0.5) * SIDE)) {
                let square = self.solid.squares.entry((*entity, *place)).or_insert_with(|| {
                    self.solid.others = true;
                    Square { until: 0.0, stale: true, models: Vec::new() }
                });
                square.until = now + STAYS;
            }
        }
        let mut gone = Vec::new();
        self.solid.squares.retain(|_, square| {
            let stays = square.until >= now && plays;
            if !stays {
                gone.append(&mut square.models);
                self.solid.others = true;
            }
            stays
        });
        clear(world, gone);
        let stale: Vec<(Entity, IVec2)> = self.solid.squares.iter().filter(|(_, square)| square.stale).map(|(key, _)| *key).collect();
        for key in stale {
            let made = self.make_solid(world, key);
            // Its shapes are still being read, or there is nothing yet: the next time.
            let Some(models) = made else { continue };
            let square = self.solid.squares.get_mut(&key).unwrap();
            square.stale = false;
            clear(world, std::mem::replace(&mut square.models, models));
        }
    }

    /// The models of a square, with their shapes.
    fn make_solid(&self, world: &mut World, (entity, place): (Entity, IVec2)) -> Option<Vec<Entity>> {
        let content = self.contents.get(&entity)?;
        let here = super::area_of(place, SIDE);
        let mut found = Vec::new();
        for layer in content.layers.iter().filter(|layer| layer.models.collision) {
            let (assets, collisions) = (world.get_resource::<ProjectAssets>()?, world.get_resource::<ModelCollisions>()?);
            let shapes: Option<Vec<_>> = layer.models.models.iter().map(|model| collisions.of(assets, &model.model)).collect();
            let shapes = shapes?;
            let (low, high) = ((here.min / layer.side).floor().as_ivec2(), (here.max / layer.side).ceil().as_ivec2());
            let squares = (low.y..high.y).flat_map(|y| (low.x..high.x).map(move |x| IVec2::new(x, y)));
            let placed = squares.filter_map(|square| layer.squares.get(&square)).flat_map(|square| &square.placed);
            let placed = placed.filter(|placed| here.has(placed.point.position.truncate()));
            found.extend(placed.filter_map(|placed| Some((transform_of(placed), shapes.get(placed.model)?.clone()?))));
        }
        let made = found.into_iter().map(|(at, shape)| {
            world.spawn((Name::new("Procedural Collision"), EditorOnly, ProceduralCollision, at, GlobalTransform::from(at), ModelCollider(shape))).id()
        });
        Some(made.collect())
    }
}

impl Solid {
    /// The squares near the bodies that move.
    fn near(&mut self, world: &mut World, elapsed: f32) -> HashSet<IVec2> {
        let mut near = HashSet::new();
        let mut now = EntityHashMap::default();
        let mut bodies = world.query_filtered::<Bodies, Without<EditorOnly>>();
        for (entity, at, _) in bodies.iter(world).filter(|(.., body)| **body != RigidBody::Static) {
            let at = at.translation().truncate();
            let moved = self.were.get(&entity).map_or(Vec2::ZERO, |was| at - was);
            now.insert(entity, at);
            // Who jumps elsewhere is not going there fast.
            let ahead = if moved.length() < 50.0 { at + moved / elapsed * AHEAD } else { at };
            let (low, high) = ((at.min(ahead) - NEAR) / SIDE, (at.max(ahead) + NEAR) / SIDE);
            let (low, high) = (low.floor().as_ivec2(), high.floor().as_ivec2());
            near.extend((low.y..=high.y).flat_map(|y| (low.x..=high.x).map(move |x| IVec2::new(x, y))));
        }
        self.were = now;
        near
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_is_solid_near_who_moves() {
        let mut world = World::new();
        world.spawn((GlobalTransform::from_xyz(1000.0, 0.0, 0.0), RigidBody::Static));
        let car = world.spawn((GlobalTransform::from_xyz(16.0, 16.0, 0.0), RigidBody::Dynamic)).id();
        let mut solid = Solid::default();
        let has = |near: &HashSet<IVec2>, x: i32, y: i32| near.contains(&IVec2::new(x, y));
        let near = solid.near(&mut world, 0.1);
        assert!(near.len() == 9 && has(&near, 0, 0) && has(&near, -1, 1), "{near:?}");
        // It goes at 80 m/s: the places it is about to reach are solid too.
        *world.get_mut::<GlobalTransform>(car).unwrap() = GlobalTransform::from_xyz(24.0, 16.0, 0.0);
        let near = solid.near(&mut world, 0.1);
        assert!(has(&near, 2, 0) && !has(&near, 5, 0), "{near:?}");
        // Somebody put it elsewhere.
        *world.get_mut::<GlobalTransform>(car).unwrap() = GlobalTransform::from_xyz(-3000.0, 16.0, 0.0);
        let near = solid.near(&mut world, 0.1);
        assert!(!has(&near, 0, 0) && near.len() <= 12, "{near:?}");
    }
}
