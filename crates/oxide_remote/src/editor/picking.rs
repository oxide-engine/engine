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
    /// `physical` è in pixel fisici dall'angolo del viewport, come lo manda l'editor.
    pub fn pick(&mut self, physical: Vec2) -> Option<Entity> {
        let scale = self.window.single().map(Window::scale_factor).unwrap_or(1.0);
        self.pick_logical(physical / scale)
    }

    pub fn pick_logical(&mut self, logical: Vec2) -> Option<Entity> {
        let (camera, camera_transform) = self.camera.single().ok()?;
        let ray = camera.viewport_to_world(camera_transform, logical).ok()?;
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
        let hit = self.ray_cast.cast_ray(ray, &settings).first().map(|(entity, _)| *entity)?;
        // Un pezzo di un asset (una mesh di un glTF): si seleziona l'istanza intera.
        Some(self.parts.get(hit).map(|part| part.instance).unwrap_or(hit))
    }
}

/// Click sinistro nel viewport (che non sia sul gizmo né a camera in volo):
/// seleziona quello che c'è sotto il cursore, o niente.
pub fn click_to_select(
    input: Res<super::play_view::EditorInput>,
    window: Query<&Window, With<PrimaryWindow>>,
    drag: Res<GizmoDrag>,
    mut state: ResMut<EditorState>,
    mut picker: Picker,
) {
    let (buttons, keys) = (&input.buttons, &input.keys);
    if state.viewing_game() || !buttons.just_pressed(MouseButton::Left) || buttons.pressed(MouseButton::Right) || drag.is_active() {
        return;
    }
    let Some(cursor) = window.single().ok().and_then(Window::cursor_position) else {
        return;
    };
    let hit = picker.pick_logical(cursor);
    // Ctrl+click aggiunge o toglie dalla selezione, come in Unreal.
    let additive = keys.pressed(KeyCode::ControlLeft) || keys.pressed(KeyCode::ControlRight);
    match (hit, additive) {
        (Some(entity), true) => state.toggle(entity),
        (None, true) => {}
        (hit, false) => state.select(hit.into_iter().collect()),
    }
}
