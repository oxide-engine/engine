//! Selezione col click nel viewport: un raycast dalla camera dell'editor.

use super::{AssetPart, EditorCamera, EditorOnly, EditorState, gizmo::GizmoDrag};
use bevy::ecs::system::SystemParam;
use bevy::picking::mesh_picking::ray_cast::{MeshRayCast, MeshRayCastSettings, RayCastVisibility};
use bevy::prelude::*;
use bevy::window::PrimaryWindow;

#[derive(SystemParam)]
pub struct Picker<'w, 's> {
    ray_cast: MeshRayCast<'w, 's>,
    camera: Query<'w, 's, (&'static Camera, &'static GlobalTransform), With<EditorCamera>>,
    window: Query<'w, 's, &'static Window, With<PrimaryWindow>>,
    editor_only: Query<'w, 's, (), With<EditorOnly>>,
    parents: Query<'w, 's, &'static ChildOf>,
    parts: Query<'w, 's, &'static AssetPart>,
}

impl Picker<'_, '_> {
    pub fn ray(&self, logical: Vec2) -> Option<Ray3d> {
        let (camera, camera_transform) = self.camera.single().ok()?;
        camera.viewport_to_world(camera_transform, logical).ok()
    }

    /// L'entità colpita e la sua distanza.
    fn cast(&mut self, ray: Ray3d) -> Option<(Entity, f32)> {
        let editor_only = &self.editor_only;
        let parents = &self.parents;
        // Un'entità dell'editor, o figlia di una, non si seleziona.
        let filter = |entity: Entity| {
            editor_only.get(entity).is_err()
                && !parents.iter_ancestors(entity).any(|ancestor| editor_only.get(ancestor).is_ok())
        };
        let settings = MeshRayCastSettings::default()
            .with_visibility(RayCastVisibility::VisibleInView)
            .with_filter(&filter);
        let (hit, distance) = self.ray_cast.cast_ray(ray, &settings).first().map(|(entity, hit)| (*entity, hit.distance))?;
        // Un pezzo di un asset (una mesh di un glTF): si seleziona l'istanza intera.
        Some((self.parts.get(hit).map(|part| part.instance).unwrap_or(hit), distance))
    }
}

/// Raggi contro superfici che non sono mesh (il terreno): l'entità e la distanza.
#[derive(Resource, Default, Clone)]
pub struct SurfaceRaycasts(pub Vec<fn(&World, Ray3d) -> Option<(Entity, f32)>>);

impl SurfaceRaycasts {
    /// La superficie più vicina lungo il raggio.
    pub fn cast(world: &World, ray: Ray3d) -> Option<(Entity, f32)> {
        let casts = world.get_resource::<Self>()?;
        casts.0.iter().filter_map(|cast| cast(world, ray)).min_by(|a, b| a.1.total_cmp(&b.1))
    }
}

/// L'entità sotto un punto del viewport, in pixel logici.
pub fn pick(world: &mut World, logical: Vec2) -> Option<Entity> {
    let (ray, mesh) = world.run_system_cached_with(pick_mesh, logical).ok()??;
    let surface = SurfaceRaycasts::cast(world, ray);
    match (mesh, surface) {
        (Some(mesh), Some(surface)) if surface.1 < mesh.1 => Some(surface.0),
        (mesh, surface) => mesh.or(surface).map(|hit| hit.0),
    }
}

type MeshHit = Option<(Entity, f32)>;

fn pick_mesh(In(logical): In<Vec2>, mut picker: Picker) -> Option<(Ray3d, MeshHit)> {
    let ray = picker.ray(logical)?;
    Some((ray, picker.cast(ray)))
}

/// Click sinistro nel viewport (che non sia sul gizmo né a camera in volo):
/// seleziona quello che c'è sotto il cursore, o niente.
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
    // Ctrl+click aggiunge o toglie dalla selezione, come in Unreal.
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
