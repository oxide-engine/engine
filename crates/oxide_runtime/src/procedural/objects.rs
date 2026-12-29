//! What a graph makes as objects of the level, one by one: for who wants to go on by hand.

use std::collections::HashMap;
use std::sync::Arc;

use bevy::ecs::system::RunSystemOnce;
use bevy::prelude::*;
use bevy::tasks::ComputeTaskPool;
use oxide_procedural::Placed;
use oxide_terrain::TerrainQuery;

use super::{Level, MOST_SQUARES, Procedural, WIDE, area_of, transform_of};
use crate::folders::EditorFolder;
use crate::instances::{AssetInstance, file_stem};

/// Objects that a graph can become, at most: more are not a level that somebody edits by hand.
const MOST: usize = 20_000;

/// A model that a graph places.
struct Model {
    path: String,
    placed: Placed,
    solid: bool,
}

/// Puts in the level an object for each model that `content` makes, in a folder with its name.
/// `content` stays.
pub(super) fn make(world: &mut World, content: Entity) -> Result<Vec<Entity>, String> {
    let models = world.resource_scope(|world, procedural: Mut<Procedural>| all_of(&procedural, world, content))?;
    if models.is_empty() {
        return Err("The graph places nothing here".to_owned());
    }
    let name = world.get::<Name>(content).map_or("Procedural Content", |name| name.as_str()).replace('/', " ");
    let folder = match world.get::<EditorFolder>(content).map(|folder| folder.path.as_str()).filter(|path| !path.is_empty()) {
        Some(above) => format!("{above}/{name}"),
        None => name,
    };
    let mut count: HashMap<String, u32> = HashMap::new();
    let objects = models.into_iter().map(|Model { path, placed, solid }| {
        let name = file_stem(&path);
        let number = count.entry(name.clone()).or_default();
        *number += 1;
        let name = Name::new(format!("{name} {number}"));
        let object = world.spawn((name, transform_of(&placed), Visibility::default(), AssetInstance { path }, EditorFolder { path: folder.clone() })).id();
        #[cfg(feature = "physics")]
        if !solid {
            world.entity_mut(object).insert(oxide_physics::NoCollision);
        }
        #[cfg(not(feature = "physics"))]
        let _ = solid;
        object
    });
    Ok(objects.collect())
}

/// All that the graph of an object makes in its area, also what is made only near who looks.
fn all_of(procedural: &Procedural, world: &mut World, content: Entity) -> Result<Vec<Model>, String> {
    let content = procedural.contents.get(&content).filter(|content| !content.waits).ok_or("The graph is still being read")?;
    if let Some(problem) = content.problems.first() {
        return Err(problem.text.clone());
    }
    let ground = Arc::new(world.run_system_once(|terrain: TerrainQuery| terrain.copy()).unwrap_or_default());
    let level = Level { ground, height: content.height };
    let too_many = || format!("It would be more than {},000 objects: make the area smaller, or the graph sparser", MOST / 1000);
    let (low, high) = ((content.bounds.min / WIDE).floor().as_ivec2(), (content.bounds.max / WIDE).ceil().as_ivec2());
    let count = (high - low).max(IVec2::ZERO).as_vec2();
    if count.x * count.y > MOST_SQUARES as f32 {
        return Err(too_many());
    }
    let squares: Vec<_> = (low.y..high.y).flat_map(|y| (low.x..high.x).map(move |x| area_of(IVec2::new(x, y), WIDE))).collect();
    let mut all = Vec::new();
    for layer in &content.layers {
        let touched: Vec<_> = squares.iter().copied().filter(|area| layer.plan.touches(*area)).collect();
        // Some at a time: that there are millions is not found out by making them all.
        for some in touched.chunks(64) {
            let level = &level;
            let made = ComputeTaskPool::get().scope(|scope| some.iter().for_each(|area| scope.spawn(async move { layer.plan.run(level, *area) })));
            for made in made {
                let made = made.map_err(|problem| problem.text)?;
                all.extend(made.placed.into_iter().filter_map(|placed| {
                    let path = layer.models.models.get(placed.model)?.model.clone();
                    Some(Model { path, placed, solid: layer.models.collision })
                }));
            }
            if all.len() > MOST {
                return Err(too_many());
            }
        }
    }
    Ok(all)
}
