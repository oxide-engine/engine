//! Selection by click in the viewport: a raycast from the editor camera.

use super::{AssetPart, EditorCamera, EditorOnly, EditorState, gizmo::GizmoDrag};
use bevy::ecs::system::SystemParam;
use bevy::picking::mesh_picking::ray_cast::{MeshRayCast, MeshRayCastSettings, RayCastVisibility};
use bevy::prelude::*;
use bevy::window::PrimaryWindow;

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

/// Left click in the viewport (not on the gizmo nor with the camera in flight):
/// selects what is under the cursor, or nothing.
pub fn click_to_select(
    input: Res<super::play_view::EditorInput>,
    window: Query<&Window, With<PrimaryWindow>>,
    drag: Res<GizmoDrag>,
    state: Res<EditorState>,
    mut commands: Commands,
) {
    let (buttons, keys) = (&input.buttons, &input.keys);
    if state.viewing_game() || state.brush_active || !buttons.just_pressed(MouseButton::Left) || buttons.pressed(MouseButton::Right) || drag.is_active() {
        return;
    }
    let Some(cursor) = window.single().ok().and_then(Window::cursor_position) else {
        return;
    };
    // Ctrl+click adds or removes from the selection, as in Unreal.
    let additive = keys.pressed(KeyCode::ControlLeft) || keys.pressed(KeyCode::ControlRight);
    commands.queue(move |world: &mut World| {
        let hit = pick(world, cursor);
        let mut state = world.resource_mut::<EditorState>();
        match (hit, additive) {
            (Some(entity), true) => state.toggle(entity),
            (None, true) => {}
            (hit, false) => state.select(hit.into_iter().collect()),
        }
    });
}
