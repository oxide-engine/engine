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
use oxide_protocol::render::{self as render_protocol, BakeStarted, CameraRow, LightKind, LightRow, RenderState};
use oxide_remote::{invalid_params, parse_params};
use oxide_render::decals::Decal;
use oxide_render::probes::{BakeProbe, LastProbeBake, ReflectionProbe};
use oxide_render::settings::{RenderInternal, RenderSettings};
use bevy::light::FogVolume;
use oxide_render::visualize::{ActiveVisualization, VisualizationRegistry};
use serde_json::Value;

pub fn register(remote: OxideRemotePlugin) -> OxideRemotePlugin {
    remote
        .with_method(methods::VIEW_MODES, view_modes_method)
        .with_method(render_protocol::methods::STATE, render_state_method)
        .with_method(render_protocol::methods::BAKE_PROBE, bake_probe_method)
}

/// `oxide.render.state`: camere, impostazioni globali, luci, probe, decal e
/// volumi di nebbia della scena, per i pannelli Render Settings e Lights.
#[allow(clippy::type_complexity)]
fn render_state_method(
    In(_): In<Option<Value>>,
    names: Query<&Name>,
    cameras: Query<(Entity, &Camera, Has<RenderSettings>), (With<Camera3d>, Without<EditorOnly>, Without<RenderInternal>, Without<PatinaInternal>)>,
    settings: Query<Entity, (With<RenderSettings>, Without<Camera>)>,
    directional: Query<(Entity, &DirectionalLight)>,
    points: Query<(Entity, &PointLight)>,
    spots: Query<(Entity, &SpotLight)>,
    probes: Query<Entity, With<ReflectionProbe>>,
    decals: Query<Entity, With<Decal>>,
    fog_volumes: Query<Entity, With<FogVolume>>,
    last_bake: Option<Res<LastProbeBake>>,
) -> BrpResult {
    let name = |entity: Entity| names.get(entity).map(|n| n.as_str().to_owned()).unwrap_or_else(|_| format!("{entity}"));
    let row = |entity: Entity| render_protocol::EntityRow { entity: entity.to_bits(), name: name(entity) };
    let srgb = |color: Color| {
        let c = color.to_srgba();
        [c.red, c.green, c.blue]
    };
    let sun = directional.iter().max_by(|a, b| a.1.illuminance.total_cmp(&b.1.illuminance)).map(|l| l.0);
    let mut lights: Vec<LightRow> = directional
        .iter()
        .map(|(entity, l)| LightRow {
            entity: entity.to_bits(),
            name: name(entity),
            kind: LightKind::Directional,
            intensity: l.illuminance,
            color: srgb(l.color),
            shadows: l.shadow_maps_enabled,
            sun: Some(entity) == sun,
        })
        .collect();
    lights.extend(points.iter().map(|(entity, l)| LightRow {
        entity: entity.to_bits(),
        name: name(entity),
        kind: LightKind::Point,
        intensity: l.intensity,
        color: srgb(l.color),
        shadows: l.shadow_maps_enabled,
        sun: false,
    }));
    lights.extend(spots.iter().map(|(entity, l)| LightRow {
        entity: entity.to_bits(),
        name: name(entity),
        kind: LightKind::Spot,
        intensity: l.intensity,
        color: srgb(l.color),
        shadows: l.shadow_maps_enabled,
        sun: false,
    }));
    lights.sort_by(|a, b| a.name.cmp(&b.name).then(a.entity.cmp(&b.entity)));
    let mut cameras: Vec<CameraRow> = cameras
        .iter()
        .map(|(entity, camera, own)| CameraRow { entity: entity.to_bits(), name: name(entity), own_settings: own, active: camera.is_active })
        .collect();
    cameras.sort_by(|a, b| a.name.cmp(&b.name));
    let sorted = |mut rows: Vec<render_protocol::EntityRow>| {
        rows.sort_by(|a, b| a.name.cmp(&b.name));
        rows
    };
    let last = last_bake.map(|b| b.clone()).unwrap_or_default();
    let state = RenderState {
        global_settings: settings.iter().min().map(Entity::to_bits),
        cameras,
        lights,
        probes: sorted(probes.iter().map(row).collect()),
        decals: sorted(decals.iter().map(row).collect()),
        fog_volumes: sorted(fog_volumes.iter().map(row).collect()),
        last_bake: render_protocol::ProbeBakeStatus {
            entity: last.entity.map(Entity::to_bits),
            cubemap: last.logical,
            finished: last.finished,
            error: last.error,
        },
    };
    serde_json::to_value(state).map_err(BrpError::internal)
}

/// `oxide.render.bake_probe`: avvia il bake della probe; la cubemap va in
/// `probes/<nome>.ktx2` nel Content.
fn bake_probe_method(
    In(params): In<Option<Value>>,
    mut commands: Commands,
    probes: Query<Option<&Name>, With<ReflectionProbe>>,
    assets: Option<Res<crate::assets::ProjectAssets>>,
    mut last: ResMut<LastProbeBake>,
) -> BrpResult {
    let request: render_protocol::BakeProbe = parse_params(params)?;
    let entity = Entity::try_from_bits(request.entity).ok_or_else(|| invalid_params("entità non valida"))?;
    let name = probes.get(entity).map_err(|_| invalid_params("l'entità non ha una ReflectionProbe"))?;
    let stem: String = name
        .map(|n| n.as_str().to_owned())
        .unwrap_or_else(|| format!("probe-{}", entity.index()))
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c.to_ascii_lowercase() } else { '_' })
        .collect();
    let cubemap = format!("probes/{stem}.ktx2");
    let file = assets.as_ref().and_then(|a| a.content_dir()).map(|dir| dir.join(&cubemap));
    *last = LastProbeBake { entity: Some(entity), logical: cubemap.clone(), error: None, finished: false };
    commands.entity(entity).insert(BakeProbe { output: file.clone(), logical: cubemap.clone() });
    let started = BakeStarted { cubemap, file: file.map(|f| f.display().to_string()) };
    serde_json::to_value(started).map_err(BrpError::internal)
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
