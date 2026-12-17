//! Selection by click in the viewport: a raycast from the editor camera.

use super::{AssetPart, EditorCamera, EditorOnly, EditorState, gizmo::GizmoDrag};
use bevy::ecs::system::SystemParam;
use bevy::picking::mesh_picking::ray_cast::{MeshRayCast, MeshRayCastSettings, RayCastVisibility};
use bevy::prelude::*;

#[derive(SystemParam)]
pub struct Picker<'w, 's> {
    ray_cast: MeshRayCast<'w, 's>,
    camera: Query<'w, 's, (&'static Camera, &'static GlobalTransform), With<EditorCamera>>,
    editor_only: Query<'w, 's, (), With<EditorOnly>>,
    parents: Query<'w, 's, &'static ChildOf>,
    parts: Query<'w, 's, &'static AssetPart>,
}

impl Picker<'_, '_> {
    pub fn ray(&self, logical: Vec2) -> Option<Ray3d> {
        let (camera, camera_transform) = self.camera.single().ok()?;
        camera.viewport_to_world(camera_transform, logical).ok()
    }

    /// The point of the scene (meshes) under a viewport point.
    pub fn hit_point(&mut self, logical: Vec2) -> Option<Vec3> {
        let ray = self.ray(logical)?;
        let (_, distance, _) = self.cast_part(ray)?;
        Some(ray.origin + *ray.direction * distance)
    }

    /// `point` is in front of the editor camera and inside the picture.
    pub fn on_screen(&self, point: Vec3) -> bool {
        let Ok((camera, camera_transform)) = self.camera.single() else { return false };
        let Some(size) = camera.logical_viewport_size() else { return false };
        let ahead = (point - camera_transform.translation()).dot(camera_transform.forward().as_vec3()) > 0.0;
        ahead && camera.world_to_viewport(camera_transform, point).is_ok_and(|at| at.x >= 0.0 && at.y >= 0.0 && at.x <= size.x && at.y <= size.y)
    }

    /// The entity hit, its distance, and the mesh hit when it is a piece of an
    /// asset (the entity is then the instance).
    fn cast_part(&mut self, ray: Ray3d) -> Option<(Entity, f32, Option<Entity>)> {
        let editor_only = &self.editor_only;
        let parents = &self.parents;
        // An editor entity, or a child of one, is not selected.
        let filter = |entity: Entity| {
            editor_only.get(entity).is_err()
                && !parents.iter_ancestors(entity).any(|ancestor| editor_only.get(ancestor).is_ok())
        };
        let settings = MeshRayCastSettings::default()
            .with_visibility(RayCastVisibility::VisibleInView)
            .with_filter(&filter);
        let (hit, distance) = self.ray_cast.cast_ray(ray, &settings).first().map(|(entity, hit)| (*entity, hit.distance))?;
        // A piece of an asset (a mesh of a glTF): the whole instance is selected.
        Some(match self.parts.get(hit) {
            Ok(part) => (part.instance, distance, Some(hit)),
            Err(_) => (hit, distance, None),
        })
    }
}

/// Rays against surfaces that are not meshes (the terrain): the entity and the distance.
#[derive(Resource, Default, Clone)]
pub struct SurfaceRaycasts(pub Vec<fn(&World, Ray3d) -> Option<(Entity, f32)>>);

impl SurfaceRaycasts {
    /// The nearest surface along the ray.
    pub fn cast(world: &World, ray: Ray3d) -> Option<(Entity, f32)> {
        let casts = world.get_resource::<Self>()?;
        casts.0.iter().filter_map(|cast| cast(world, ray)).min_by(|a, b| a.1.total_cmp(&b.1))
    }
}

/// The entity under a viewport point, in logical pixels.
pub fn pick(world: &mut World, logical: Vec2) -> Option<Entity> {
    pick_part(world, logical).map(|(entity, _)| entity)
}

/// The entity under a viewport point and, for the instance of an asset, the
/// mesh of it under the point.
pub fn pick_part(world: &mut World, logical: Vec2) -> Option<(Entity, Option<Entity>)> {
    let (ray, mesh) = world.run_system_cached_with(pick_mesh, logical).ok()??;
    let surface = SurfaceRaycasts::cast(world, ray);
    match (mesh, surface) {
        (Some(mesh), Some(surface)) if surface.1 < mesh.1 => Some((surface.0, None)),
        (Some(mesh), _) => Some((mesh.0, mesh.2)),
        (None, surface) => surface.map(|hit| (hit.0, None)),
    }
}

type MeshHit = Option<(Entity, f32, Option<Entity>)>;

fn pick_mesh(In(logical): In<Vec2>, mut picker: Picker) -> Option<(Ray3d, MeshHit)> {
    let ray = picker.ray(logical)?;
    Some((ray, picker.cast_part(ray)))
}

/// A left click in the viewport (press and release without moving, not on
/// the gizmo): selects what is under the cursor (an actor icon first), or nothing.
pub fn click_to_select(
    mut navigation: ResMut<super::camera::Navigation>,
    drag: Res<GizmoDrag>,
    state: Res<EditorState>,
    icons: Res<super::icons::IconHits>,
    mut commands: Commands,
) {
    let Some(click) = navigation.click.take() else { return };
    if state.viewing_game() || state.brush_active || drag.is_active() {
        return;
    }
    let (cursor, additive) = (click.at, click.additive);
    let icon = icons.at(cursor);
    commands.queue(move |world: &mut World| {
        // Ctrl+click adds or removes from the selection, as in Unreal.
        let hit = icon.or_else(|| pick(world, cursor));
        let mut state = world.resource_mut::<EditorState>();
        match (hit, additive) {
            (Some(entity), true) => state.toggle(entity),
            (None, true) => {}
            (hit, false) => state.select(hit.into_iter().collect()),
        }
    });
}
