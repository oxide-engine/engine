//! Gaussian splats on the editor link: `oxide.splat.state` and the bounds the
//! editor picks and frames with.

use bevy::camera::primitives::Aabb;
use bevy::prelude::*;
use bevy::remote::{BrpError, BrpResult};
use oxide_protocol::splat::SplatRow;
use oxide_remote::EditorOnly;
use oxide_remote::editor::{EditorGizmos, EditorState, SurfaceRaycasts};
use oxide_render::splat::{GaussianSplat, SplatAsset, SplatHandles};
use serde_json::Value;

/// `oxide.splat.state`: the splats of the level.
pub fn state_method(
    In(_): In<Option<Value>>,
    splats: Query<(Entity, Option<&Name>, &GaussianSplat), Without<EditorOnly>>,
    handles: Res<SplatHandles>,
    assets: Res<Assets<SplatAsset>>,
    server: Res<AssetServer>,
) -> BrpResult {
    let mut rows: Vec<SplatRow> = splats
        .iter()
        .map(|(entity, name, splat)| {
            let handle = handles.0.get(&entity).map(|(_, handle)| handle);
            let asset = handle.and_then(|handle| assets.get(handle));
            let status = match handle {
                None => "none",
                Some(_) if asset.is_some() => "loaded",
                Some(handle) if server.load_state(handle).is_failed() => "failed",
                Some(_) => "loading",
            };
            let (min, max) = asset.map_or(([0.0; 3], [0.0; 3]), |a| (a.header.min, a.header.max));
            SplatRow {
                entity: entity.to_bits(),
                name: name.map(|n| n.as_str().to_owned()).unwrap_or_else(|| format!("{entity}")),
                splat: splat.splat.clone(),
                status: status.to_owned(),
                count: asset.map_or(0, |a| a.header.count),
                sh_degree: asset.map_or(0, |a| a.header.sh_degree),
                min,
                max,
            }
        })
        .collect();
    rows.sort_by(|a, b| a.name.cmp(&b.name).then(a.entity.cmp(&b.entity)));
    serde_json::to_value(rows).map_err(BrpError::internal)
}

/// Splats in the editor: a click picks them (by the box of their bulk), the
/// selected ones show that box.
pub fn plugin(app: &mut App) {
    app.add_systems(Update, draw_selected_splats);
    if let Some(mut raycasts) = app.world_mut().get_resource_mut::<SurfaceRaycasts>() {
        raycasts.0.push(raycast);
    } else {
        app.insert_resource(SurfaceRaycasts(vec![raycast]));
    }
}

/// The nearest splat box along the ray.
pub fn raycast(world: &World, ray: Ray3d) -> Option<(Entity, f32)> {
    let mut splats = world.try_query_filtered::<(Entity, &GlobalTransform, &Aabb, &InheritedVisibility), (With<GaussianSplat>, Without<EditorOnly>)>()?;
    splats
        .iter(world)
        .filter(|(_, _, _, visible)| visible.get())
        .filter_map(|(entity, at, aabb, _)| Some((entity, hit_box(at, aabb, ray)?)))
        .min_by(|a, b| a.1.total_cmp(&b.1))
}

/// Distance along the ray (world units) where it enters the box, or `None`.
fn hit_box(at: &GlobalTransform, aabb: &Aabb, ray: Ray3d) -> Option<f32> {
    let inverse = at.affine().inverse();
    let origin = inverse.transform_point3(ray.origin);
    let direction = inverse.transform_vector3(*ray.direction);
    let (min, max) = (Vec3::from(aabb.min()), Vec3::from(aabb.max()));
    let (mut near, mut far) = (0.0f32, f32::INFINITY);
    for axis in 0..3 {
        if direction[axis].abs() < 1e-8 {
            if origin[axis] < min[axis] || origin[axis] > max[axis] {
                return None;
            }
            continue;
        }
        let a = (min[axis] - origin[axis]) / direction[axis];
        let b = (max[axis] - origin[axis]) / direction[axis];
        near = near.max(a.min(b));
        far = far.min(a.max(b));
        if near > far {
            return None;
        }
    }
    // The local parameter is the world one: the direction was transformed with the ray.
    // From inside (a captured room around the camera) the exit counts, so the
    // meshes in the room still win the click.
    Some(if near > 0.0 { near } else { far })
}

/// The box of the selected splats, on the editor gizmo layer.
fn draw_selected_splats(
    editor: Option<Res<EditorState>>,
    splats: Query<(&GlobalTransform, &Aabb), With<GaussianSplat>>,
    // Optional: the gizmo group exists only with the editor plugins.
    gizmos: Option<Gizmos<EditorGizmos>>,
) {
    let (Some(editor), Some(mut gizmos)) = (editor, gizmos) else { return };
    if editor.playing {
        return;
    }
    for entity in &editor.selection {
        let Ok((at, aabb)) = splats.get(*entity) else { continue };
        let local = Transform::from_translation(aabb.center.into()).with_scale(Vec3::from(aabb.half_extents) * 2.0);
        gizmos.cube(at.mul_transform(local), Color::srgb(0.85, 0.55, 0.8));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systems_initialize() {
        IntoSystem::into_system(state_method).initialize(&mut World::new());
        IntoSystem::into_system(draw_selected_splats).initialize(&mut World::new());
    }

    #[test]
    fn rays_hit_the_box_of_the_bulk() {
        let at = GlobalTransform::from(Transform::from_xyz(10.0, 0.0, 0.0).with_scale(Vec3::splat(2.0)));
        let aabb = Aabb::from_min_max(Vec3::splat(-1.0), Vec3::splat(1.0));
        // From x = 0 toward +X: the box (scaled 2×) starts at x = 8.
        let hit = hit_box(&at, &aabb, Ray3d::new(Vec3::ZERO, Dir3::X)).unwrap();
        assert!((hit - 8.0).abs() < 1e-4, "{hit}");
        assert!(hit_box(&at, &aabb, Ray3d::new(Vec3::ZERO, Dir3::Y)).is_none());
        assert!(hit_box(&at, &aabb, Ray3d::new(Vec3::ZERO, Dir3::NEG_X)).is_none());
        // From inside: where the ray leaves the box.
        let exit = hit_box(&at, &aabb, Ray3d::new(Vec3::new(10.0, 0.0, 0.0), Dir3::X)).unwrap();
        assert!((exit - 2.0).abs() < 1e-4, "{exit}");
    }
}
