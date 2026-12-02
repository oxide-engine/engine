//! Il renderer di Oxide (`oxide_render`) collegato al runtime: visualizer
//! scelti dall'editor, elenco dei modi via BRP e Patina anche sulla camera
//! dell'editor.

use bevy::prelude::*;
use bevy::remote::{BrpError, BrpResult};
use oxide_protocol::editing::ViewMode;
use oxide_protocol::visualization::methods;
use oxide_remote::EditorOnly;
use oxide_remote::OxideRemotePlugin;
use oxide_remote::editor::EditorState;
use oxide_render::patina::Patina;
use oxide_render::patina::surface_cache::PatinaInternal;
use oxide_render::settings::{RenderInternal, RenderSettings};
use oxide_render::visualize::{ActiveVisualization, VisualizationRegistry};
use serde_json::Value;

pub fn register(remote: OxideRemotePlugin) -> OxideRemotePlugin {
    remote.with_method(methods::VIEW_MODES, view_modes_method)
}

pub struct RenderGluePlugin;

impl Plugin for RenderGluePlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(oxide_render::OxideRenderPlugin::default())
            .add_systems(PostUpdate, (follow_editor_view_mode, patina_on_editor_camera, settings_on_editor_camera))
            .add_systems(PreUpdate, hide_internal_entities);
    }
}

/// `oxide.view.modes`: i visualizer che questo gioco sa disegnare.
fn view_modes_method(In(_): In<Option<Value>>, registry: Res<VisualizationRegistry>) -> BrpResult {
    serde_json::to_value(registry.modes()).map_err(|err| BrpError::internal(err))
}

/// Il modo di vista scelto nell'editor diventa il visualizer attivo. Durante il
/// Play si vede il gioco com'è, come per Unlit e Wireframe.
fn follow_editor_view_mode(state: Option<Res<EditorState>>, mut active: ResMut<ActiveVisualization>) {
    let Some(state) = state else { return };
    let wanted = match state.view_mode {
        ViewMode::Visualize(mode) if !state.playing => Some(mode),
        _ => None,
    };
    if active.0 != wanted {
        active.0 = wanted;
    }
}

/// La camera dell'editor guarda la stessa scena del gioco: se una camera del
/// gioco usa Patina, la usa anche lei, con le stesse impostazioni.
fn patina_on_editor_camera(
    mut commands: Commands,
    game: Query<&Patina, (With<Camera3d>, Without<EditorOnly>)>,
    editor: Query<(Entity, Option<&Patina>), (With<Camera3d>, With<EditorOnly>, Without<PatinaInternal>)>,
) {
    let source = game.iter().next();
    for (camera, current) in &editor {
        match (source, current) {
            (Some(patina), None) => {
                commands.entity(camera).insert(patina.clone());
            }
            (None, Some(_)) => {
                commands.entity(camera).remove::<Patina>();
            }
            _ => {}
        }
    }
}

/// Le impostazioni di rendering proprie della camera del gioco valgono anche
/// per la camera dell'editor: il viewport mostra quello che vedrà il gioco.
/// Senza (impostazioni globali o nessuna) la camera dell'editor non ne ha di
/// sue e segue le globali come il gioco.
fn settings_on_editor_camera(
    mut commands: Commands,
    game: Query<(&Camera, &RenderSettings), (With<Camera3d>, Without<EditorOnly>)>,
    editor: Query<(Entity, Option<&RenderSettings>), (With<Camera3d>, With<EditorOnly>, Without<PatinaInternal>)>,
) {
    let source = game.iter().filter(|(camera, _)| camera.is_active).chain(game.iter()).map(|(_, s)| s).next();
    for (camera, current) in &editor {
        match (source, current) {
            (Some(settings), current) if current != Some(settings) => {
                commands.entity(camera).insert(settings.clone());
            }
            (None, Some(_)) => {
                commands.entity(camera).remove::<RenderSettings>();
            }
            _ => {}
        }
    }
}

/// Le entità interne del renderer (camere di cattura delle card, pianeta
/// dell'atmosfera) non sono del gioco: niente Outliner, niente scene salvate.
fn hide_internal_entities(
    mut commands: Commands,
    internal: Query<Entity, (Or<(With<PatinaInternal>, With<RenderInternal>)>, Without<EditorOnly>)>,
) {
    for entity in &internal {
        commands.entity(entity).insert(EditorOnly);
    }
}
