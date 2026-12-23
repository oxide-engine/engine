//! The light of the sky, filtered a few times a second and not at every frame.
//!
//! Bevy turns an environment map into what a surface needs (a blurred map per roughness,
//! and one for the diffuse light) at every frame, for every [`RenderEnvironmentMap`]:
//! the sky of each camera and each reflection probe, which nearly always are as they
//! were. Half a millisecond each. Here each one is done again every [`PERIOD`] frames,
//! in turns, and at once when it is new.

use std::collections::HashMap;

use bevy::pbr::generate::{GeneratorBindGroups, GeneratorPipelines, IntermediateTextures, RenderEnvironmentMap};
use bevy::prelude::*;
use bevy::render::render_resource::{PipelineCache, TextureId};
use bevy::render::{Render, RenderApp, RenderSystems};

/// Frames between two filterings of the same map.
const PERIOD: u32 = 4;

pub(crate) struct EnvironmentPacePlugin;

impl Plugin for EnvironmentPacePlugin {
    fn build(&self, app: &mut App) {
        if let Some(render_app) = app.get_sub_app_mut(RenderApp) {
            // Between Bevy's textures and its bind groups, which take half a millisecond
            // of processor and are not made without the textures.
            render_app.add_systems(Render, pace_environment_maps.in_set(RenderSystems::PrepareResourcesFlush));
        }
    }
}

/// Which maps have been filtered, and when it is their turn.
#[derive(Default)]
struct Pace {
    frame: u32,
    /// The textures each entity had when it was last filtered.
    done: HashMap<Entity, [TextureId; 2]>,
}

impl Pace {
    /// Whether this map, the `rank`th, is to be filtered now.
    fn is_due(&mut self, entity: Entity, textures: [TextureId; 2], rank: u32) -> bool {
        let new = self.done.get(&entity) != Some(&textures);
        self.done.insert(entity, textures);
        new || (self.frame.wrapping_add(rank)).is_multiple_of(PERIOD)
    }
}

/// Takes the work away from Bevy's passes when it is not the turn of a map.
fn pace_environment_maps(
    mut pace: Local<Pace>,
    maps: Query<(Entity, &RenderEnvironmentMap), With<IntermediateTextures>>,
    pipelines: Option<Res<GeneratorPipelines>>,
    cache: Res<PipelineCache>,
    mut commands: Commands,
) {
    pace.frame = pace.frame.wrapping_add(1);
    // Until all of them are compiled the passes do nothing, and nothing has been filtered.
    let ready = pipelines.is_some_and(|p| {
        [p.downsample_first, p.downsample_second, p.copy, p.radiance, p.irradiance].iter().all(|id| cache.get_compute_pipeline(*id).is_some())
    });
    if !ready {
        pace.done.clear();
        return;
    }
    let mut maps: Vec<_> = maps.iter().collect();
    maps.sort_unstable_by_key(|(entity, _)| *entity);
    pace.done.retain(|entity, _| maps.iter().any(|(other, _)| other == entity));
    for (rank, (entity, map)) in maps.into_iter().enumerate() {
        if !pace.is_due(entity, [map.environment_map.texture.id(), map.specular_map.texture.id()], rank as u32) {
            commands.entity(entity).remove::<(IntermediateTextures, GeneratorBindGroups)>();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_system_has_compatible_access() {
        IntoSystem::into_system(pace_environment_maps).initialize(&mut World::new());
    }

    #[test]
    fn a_new_map_is_filtered_at_once_and_then_in_its_turn() {
        let (mut pace, one, other) = (Pace::default(), Entity::from_bits(1), Entity::from_bits(2));
        let (map, larger) = ([TextureId::new(), TextureId::new()], [TextureId::new(), TextureId::new()]);
        let mut frame = |maps: &[(Entity, [TextureId; 2])]| {
            pace.frame += 1;
            maps.iter().enumerate().map(|(rank, (entity, map))| pace.is_due(*entity, *map, rank as u32)).collect::<Vec<_>>()
        };
        assert_eq!(frame(&[(one, map), (other, map)]), [true, true]);
        let turns: Vec<_> = (0..8).map(|_| frame(&[(one, map), (other, map)])).collect();
        assert!(turns.iter().all(|turn| *turn != [true, true]), "never two in the same frame");
        assert_eq!([0, 1].map(|i| turns.iter().filter(|turn| turn[i]).count()), [2, 2]);
        // Another texture (a sky of another size): at once.
        assert!((0..8).any(|_| !frame(&[(one, map)])[0]));
        assert_eq!(frame(&[(one, larger)]), [true]);
    }
}
