//! Where one can walk also where nothing is loaded: of what stands still in the level the
//! navigation is told from its text, once, when the level opens. An object that comes says the
//! same thing again, and nothing has to be made anew ([`oxide_gameplay::nav`]).

use std::collections::HashMap;
use std::time::Duration;

use bevy::platform::time::Instant;
use bevy::prelude::*;
use bevy::reflect::TypeRegistry;
use bevy::reflect::serde::TypedReflectDeserializer;
use oxide_gameplay::nav::{self, NavMeshIgnore, build::NavShape};
use oxide_mosaic::{Index, Object};
use oxide_physics::{CharacterController, Collider, NoCollision, Sensor};
use serde::de::DeserializeSeed;

use super::level::Mosaic;
use crate::assets::ProjectAssets;
use crate::collision::ModelCollisions;
use crate::numbers::LevelObjects;

/// What it takes of a frame, and how many objects between two looks at the clock.
const BUDGET: Duration = Duration::from_millis(1);
const AT_ONCE: usize = 100;

/// What the components of an object say about standing on it.
#[derive(Clone, Copy, Default)]
struct Traits {
    /// It is a character, or it said to be left out.
    never: bool,
    no_collision: bool,
}

/// The objects the navigation was not told of yet.
#[derive(Default)]
pub(crate) struct Untold {
    left: Option<Vec<u64>>,
    traits: HashMap<u32, Traits>,
    /// By the word they are written with.
    colliders: HashMap<u32, Option<Collider>>,
}

/// Tells the navigation of some more objects.
pub(crate) fn tell(world: &mut World, mosaic: &mut Mosaic) {
    let mut untold = std::mem::take(&mut mosaic.stream.untold);
    let left = untold.left.get_or_insert_with(|| mosaic.index().objects().map(|object| object.number).collect());
    if left.is_empty() || !world.contains_resource::<ModelCollisions>() {
        mosaic.stream.untold = untold;
        return;
    }
    let begun = Instant::now();
    let mut later = Vec::new();
    let mut shapes: Vec<(Entity, NavShape)> = Vec::new();
    {
        let index = mosaic.index();
        let known = world.resource::<LevelObjects>();
        let (assets, collisions) = (world.get_resource::<ProjectAssets>(), world.resource::<ModelCollisions>());
        let registry = world.resource::<AppTypeRegistry>().read();
        let mut look = |number: u64| {
            let object = index.get(number)?;
            let entity = known.entity(number)?;
            let traits = *untold.traits.entry(object.kind).or_insert_with(|| traits(index.types(object)));
            let model = object.model.filter(|_| object.collider.is_none() && !traits.no_collision);
            if traits.never || !(object.collider.is_some() || model.is_some()) || !stands_still(index, object) {
                return None;
            }
            let place = index.place(object);
            let place = Transform { translation: place.translation.into(), rotation: Quat::from_array(place.rotation).normalize(), scale: place.scale.into() };
            let shape = match model {
                Some(model) => match collisions.of(assets?, index.word(model)) {
                    Some(collision) => NavShape::model(collision?, place.compute_affine())?,
                    None => {
                        later.push(number);
                        return None;
                    }
                },
                None => {
                    let word = object.collider?;
                    let collider = untold.colliders.entry(word).or_insert_with(|| value(&registry, index.word(word))).as_ref()?;
                    nav::shape_of(collider, &place.into())?
                }
            };
            Some((entity, shape))
        };
        while !left.is_empty() && begun.elapsed() < BUDGET {
            shapes.extend(left.drain(left.len().saturating_sub(AT_ONCE)..).filter_map(&mut look));
        }
    }
    // Those whose model is still being read are first in the line, and are looked at last.
    left.splice(0..0, later);
    nav::remember(world, shapes);
    mosaic.stream.untold = untold;
}

fn traits(types: &[std::sync::Arc<str>]) -> Traits {
    let has = |path: &str| types.iter().any(|other| **other == *path);
    Traits {
        never: has(CharacterController::type_path()) || has(NavMeshIgnore::type_path()) || has(Sensor::type_path()),
        no_collision: has(NoCollision::type_path()),
    }
}

/// Neither it nor what it hangs from is a body that moves.
fn stands_still(index: &Index, object: &Object) -> bool {
    let mut object = Some(object);
    // A chain that closes on itself does not hang the game.
    for _ in 0..64 {
        let Some(this) = object else { break };
        if let Some(moves) = this.moves {
            return !moves;
        }
        object = this.parent.and_then(|parent| index.get(parent));
    }
    true
}

fn value(registry: &TypeRegistry, text: &str) -> Option<Collider> {
    let registration = registry.get(std::any::TypeId::of::<Collider>())?;
    let mut value = ron::de::Deserializer::from_str(text).ok()?;
    let value = TypedReflectDeserializer::new(registration, registry).deserialize(&mut value).ok()?;
    Collider::from_reflect(&*value)
}
