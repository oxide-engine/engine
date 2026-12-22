//! The levels of detail of an imported model (`Crate_LOD0`, `Crate_LOD1`…).
//!
//! The import (`oxide_import::lods`) leaves every level as a node with the
//! distances it is shown at in its `extras.oxide_lod`; here they become the
//! [`VisibilityRange`]s of its meshes, longer on instances that are larger. A
//! level fades into the next one with a dither, over a short distance.
//!
//! The global illumination sees the first level only: all of them stand in the
//! same place, and it would light the object with its own copies.

use bevy::camera::visibility::VisibilityRange;
use bevy::gltf::GltfExtras;
use bevy::prelude::*;
use oxide_render::settings::RenderInternal;
use serde::Deserialize;

#[derive(Deserialize)]
struct Extras {
    oxide_lod: Option<Level>,
}

#[derive(Deserialize, Clone, Copy, Debug, PartialEq)]
struct Level {
    level: u32,
    start: f32,
    end: Option<f32>,
    /// The scale of the node inside the model.
    size: Option<f32>,
}

/// A node that is a level of detail.
#[derive(Component, Clone, Copy, Debug, PartialEq)]
pub(crate) struct LodNode {
    level: Level,
    /// The size of the instance the distances were made for.
    scale: f32,
}

/// A mesh of a level after the first.
#[derive(Component)]
pub(crate) struct LowerLod;

/// The part of a distance over which a level fades into the next.
const FADE: f32 = 0.06;

pub(crate) fn plugin(app: &mut App) {
    app.add_systems(PreUpdate, find_levels).add_systems(PostUpdate, apply_ranges.after(TransformSystems::Propagate));
}

fn find_levels(mut commands: Commands, nodes: Query<(Entity, &GltfExtras), Added<GltfExtras>>) {
    for (entity, extras) in &nodes {
        if !extras.value.contains("oxide_lod") {
            continue;
        }
        if let Ok(Extras { oxide_lod: Some(level) }) = serde_json::from_str(&extras.value) {
            commands.entity(entity).insert(LodNode { level, scale: 0.0 });
        }
    }
}

fn range(level: &Level, scale: f32) -> VisibilityRange {
    // Where a level ends the next begins: the same two numbers.
    let border = |distance: f32| distance * scale..distance * scale * (1.0 + FADE);
    VisibilityRange {
        start_margin: if level.level == 0 { 0.0..0.0 } else { border(level.start) },
        end_margin: level.end.map_or(f32::INFINITY..f32::INFINITY, border),
        use_aabb: true,
    }
}

fn apply_ranges(
    mut commands: Commands,
    mut nodes: Query<(Entity, &mut LodNode, &GlobalTransform), Or<(Changed<LodNode>, Changed<GlobalTransform>)>>,
    children: Query<&Children>,
    meshes: Query<(), With<Mesh3d>>,
) {
    for (entity, mut node, transform) in &mut nodes {
        // Without the scale the node has in the model, that of the instance is left.
        let scale = transform.scale().abs().max_element() / node.level.size.unwrap_or(1.0).max(1e-6);
        if (scale - node.scale).abs() <= node.scale * 1e-3 {
            continue;
        }
        node.scale = scale;
        for mesh in children.iter_descendants(entity).chain([entity]).filter(|part| meshes.contains(*part)) {
            let mut mesh = commands.entity(mesh);
            mesh.try_insert(range(&node.level, scale));
            if node.level.level > 0 {
                mesh.try_insert((LowerLod, RenderInternal));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systems_have_no_access_conflicts() {
        IntoSystem::into_system(find_levels).initialize(&mut World::new());
        IntoSystem::into_system(apply_ranges).initialize(&mut World::new());
    }

    #[test]
    fn levels_share_their_borders_and_follow_the_size() {
        let mut app = App::new();
        app.add_systems(Update, (find_levels, apply_ranges).chain());
        let node = |app: &mut App, extras: &str| {
            let node = app.world_mut().spawn((GltfExtras { value: extras.into() }, GlobalTransform::from_scale(Vec3::splat(2.0)))).id();
            app.world_mut().spawn((Mesh3d::default(), ChildOf(node))).id()
        };
        let first = node(&mut app, r#"{"oxide_lod":{"level":0,"start":0.0,"end":10.0}}"#);
        let second = node(&mut app, r#"{"oxide_lod":{"level":1,"start":10.0}}"#);
        let scaled = node(&mut app, r#"{"oxide_lod":{"level":0,"start":0.0,"end":10.0,"size":2.0}}"#);
        let other = node(&mut app, r#"{"note":"oxide_lod"}"#);
        app.update();
        let range = |entity: Entity| app.world().get::<VisibilityRange>(entity).cloned();
        let (near, far) = (range(first).unwrap(), range(second).unwrap());
        assert_eq!(near.end_margin, far.start_margin);
        assert_eq!((near.end_margin.start, far.end_margin.start), (20.0, f32::INFINITY));
        assert_eq!(range(scaled).unwrap().end_margin.start, 10.0, "the file scales the node, the instance is at its size");
        assert!(range(other).is_none());
        assert!(app.world().get::<LowerLod>(second).is_some() && app.world().get::<LowerLod>(first).is_none());
    }
}
