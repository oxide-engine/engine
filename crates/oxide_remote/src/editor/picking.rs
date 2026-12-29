//! Selection by click in the viewport: a raycast from the editor camera.

use super::{AssetPart, EditorCamera, EditorOnly, EditorState, gizmo::GizmoDrag};
use bevy::ecs::system::SystemParam;
use bevy::picking::mesh_picking::ray_cast::{MeshRayCast, MeshRayCastSettings, RayCastVisibility, RayMeshHit};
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

    /// The mesh along a ray: itself, also when it is a piece of an asset.
    pub fn hit_mesh(&mut self, ray: Ray3d) -> Option<MeshUnderCursor> {
        let (entity, hit) = self.cast(ray)?;
        Some(MeshUnderCursor { entity, point: ray.get_point(hit.distance), normal: hit.normal })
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
        let (hit, distance) = self.cast(ray).map(|(entity, hit)| (entity, hit.distance))?;
        let (owner, part) = whole(hit, |piece| self.parts.get(piece).ok().map(|part| part.instance));
        Some((owner, distance, part))
    }

    fn cast(&mut self, ray: Ray3d) -> Option<(Entity, RayMeshHit)> {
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
        self.ray_cast.cast_ray(ray, &settings).first().cloned()
    }
}

/// A mesh of the level under the cursor.
#[derive(Clone, Copy, Debug)]
pub struct MeshUnderCursor {
    pub entity: Entity,
    pub point: Vec3,
    pub normal: Vec3,
}

/// What is selected with a mesh that was hit: when it is a piece of an asset (a mesh of a glTF)
/// the whole instance, and then the piece too. The asset may be itself a piece of something:
/// the outermost.
fn whole(hit: Entity, instance_of: impl Fn(Entity) -> Option<Entity>) -> (Entity, Option<Entity>) {
    let mut owner = hit;
    while let Some(instance) = instance_of(owner) {
        owner = instance;
    }
    (owner, (owner != hit).then_some(hit))
}

/// Rays against what Bevy's does not find (the terrain, the models with virtual geometry): the
/// entity, which can be a piece of an asset, and the distance.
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
    let surface_hit = SurfaceRaycasts::cast(world, ray);
    let surface = |(hit, _): (Entity, f32)| whole(hit, |piece| world.get::<AssetPart>(piece).map(|part| part.instance));
    match (mesh, surface_hit) {
        (Some(mesh), Some(hit)) if hit.1 < mesh.1 => Some(surface(hit)),
        (Some(mesh), _) => Some((mesh.0, mesh.2)),
        (None, hit) => hit.map(surface),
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
    if state.viewing_game() || state.brush.is_active() || drag.is_active() {
        return;
    }
    let (cursor, combine) = (click.at, click.combine);
    let icon = icons.at(cursor);
    commands.queue(move |world: &mut World| {
        let hit = icon.or_else(|| pick(world, cursor));
        let mut state = world.resource_mut::<EditorState>();
        state.click(hit, combine);
    });
}

/// A right click in the viewport without flying: what is under the cursor is
/// selected, unless it is already part of the selection, and the editor opens
/// its menu there. On nothing the selection stays, and the menu is the one that adds.
pub fn context_click(
    mut navigation: ResMut<super::camera::Navigation>,
    state: Res<EditorState>,
    icons: Res<super::icons::IconHits>,
    mut commands: Commands,
) {
    let Some(at) = navigation.context.take() else { return };
    if state.viewing_game() {
        return;
    }
    let icon = icons.at(at);
    commands.queue(move |world: &mut World| {
        let hit = icon.or_else(|| pick(world, at));
        let mut state = world.resource_mut::<EditorState>();
        if hit.is_some_and(|hit| !state.selection.contains(&hit)) {
            state.click(hit, super::camera::Combine::Replace);
        }
        state.context_click = Some(oxide_protocol::ContextClick { entity: hit.map(Entity::to_bits), at: at.to_array() });
    });
}

/// Where a material dragged in the editor would be dropped, in physical pixels
/// from the corner of the viewport: the mesh under it is outlined, whatever the
/// Hover Highlight preference, so the target shows before the drop.
#[derive(Resource, Default, Debug, Clone, Copy, PartialEq)]
pub struct DropPoint(pub Option<Vec2>);

/// How often the entity under a still cursor is looked for again (the scene moves).
const HOVER_REFRESH: f32 = 0.25;

/// Where the cursor was when the entity under it was last looked for.
#[derive(Default)]
pub(crate) struct HoverProbe {
    at: Option<Vec2>,
    age: f32,
}

/// The entity a click would select, under the cursor: the selection outline
/// highlights it. Only with the Hover Highlight preference on, while the cursor is still over the viewport and no
/// button, gizmo or handle is in use; a ray is cast only when the cursor
/// moves, or every [`HOVER_REFRESH`] seconds.
pub fn track_hover(world: &mut World, mut probe: Local<HoverProbe>) {
    let delta = world.resource::<Time<Real>>().delta_secs();
    let window = world.query_filtered::<&Window, With<bevy::window::PrimaryWindow>>().single(world).ok().map(|window| (window.cursor_position(), window.scale_factor()));
    // A material dragged over the viewport: the mesh under it, at once. The
    // editor holds the mouse during the drag, so the game's cursor is stale.
    if let Some(point) = world.get_resource::<DropPoint>().and_then(|drop| drop.0) {
        let scale = window.map_or(1.0, |(_, scale)| scale);
        let hovered = pick(world, point / scale);
        probe.at = None;
        let mut state = world.resource_mut::<EditorState>();
        if state.hovered != hovered {
            state.hovered = hovered;
        }
        return;
    }
    let cursor = window.and_then(|(cursor, _)| cursor);
    let idle = {
        let state = world.resource::<EditorState>();
        let input = world.resource::<super::play_view::EditorInput>();
        let navigation = world.resource::<super::camera::Navigation>();
        let gizmo = world.resource::<GizmoDrag>();
        let handles = world.resource::<super::handles::RadiusHandles>();
        let pressed = [MouseButton::Left, MouseButton::Right, MouseButton::Middle].into_iter().any(|button| input.buttons.pressed(button));
        !state.viewing_game()
            && !state.brush.is_active()
            && state.show.outline
            && state.show.selection.hover
            && !state.show.game_view
            && !pressed
            && navigation.gesture.is_none()
            && gizmo.hovered().is_none()
            && !gizmo.is_active()
            && !handles.is_busy()
    };
    let hovered = match cursor.filter(|_| idle) {
        None => {
            probe.at = None;
            None
        }
        Some(at) => {
            probe.age += delta;
            if probe.at == Some(at) && probe.age < HOVER_REFRESH {
                return;
            }
            probe.at = Some(at);
            probe.age = 0.0;
            let icon = world.resource::<super::icons::IconHits>().at(at);
            icon.or_else(|| pick(world, at))
        }
    };
    let mut state = world.resource_mut::<EditorState>();
    if state.hovered != hovered {
        state.hovered = hovered;
    }
}
