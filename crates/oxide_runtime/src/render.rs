//! Il renderer di Oxide (`oxide_render`) collegato al runtime: visualizer
//! scelti dall'editor, elenco dei modi via BRP e Patina anche sulla camera
//! dell'editor.

use bevy::prelude::*;
use bevy::remote::{BrpError, BrpResult};
use oxide_protocol::editing::ViewMode;
use oxide_protocol::visualization::methods;
use oxide_remote::EditorOnly;
use oxide_remote::OxideRemotePlugin;
use oxide_remote::editor::{EditorCamera, EditorState};
use oxide_render::material_graph::preview::PreviewCamera;
use oxide_render::patina::Patina;
use oxide_render::patina::surface_cache::PatinaInternal;
use oxide_protocol::render::{self as render_protocol, BakeStarted, CameraRow, LightKind, LightRow, RenderState};
use oxide_remote::{invalid_params, parse_params};
use oxide_render::decals::Decal;
use oxide_render::probes::{BakeProbe, LastProbeBake, ReflectionProbe};
use oxide_render::settings::{RenderInternal, RenderSettings};
use oxide_render::vfx::preview::{EffectPreviews, PreviewView};
use oxide_render::vfx::{EffectDef, EffectSources, ParticleEffect, ParticleEffectAsset, RestartEffect};
use bevy::light::FogVolume;
use oxide_render::view_style::ViewStyle;
use oxide_render::visualize::{ActiveVisualization, VisualizationRegistry};
use serde_json::Value;

pub fn register(remote: OxideRemotePlugin) -> OxideRemotePlugin {
    crate::material::register(remote)
        .with_method(methods::VIEW_MODES, view_modes_method)
        .with_method(render_protocol::methods::STATE, render_state_method)
        .with_method(render_protocol::methods::BAKE_PROBE, bake_probe_method)
        .with_method(oxide_protocol::vfx::methods::STATE, vfx_state_method)
        .with_method(oxide_protocol::vfx::methods::RESTART, vfx_restart_method)
        .with_method(oxide_protocol::vfx::methods::SAVE, vfx_save_method)
        .with_method(oxide_protocol::vfx::methods::PREVIEW, vfx_preview_method)
        .with_method(oxide_protocol::splat::methods::STATE, crate::splat::state_method)
        .with_method(oxide_protocol::thumbnail::methods::RENDER, crate::thumbnails::render_method)
        .with_method(oxide_protocol::thumbnail::methods::MODEL_PREVIEW, crate::model_preview::preview_method)
}

/// `oxide.vfx.state`: gli effetti di particelle della scena.
fn vfx_state_method(In(_): In<Option<Value>>, effects: Query<(Entity, Option<&Name>, &ParticleEffect), Without<EditorOnly>>) -> BrpResult {
    let mut rows: Vec<oxide_protocol::vfx::EffectRow> = effects
        .iter()
        .map(|(entity, name, effect)| oxide_protocol::vfx::EffectRow {
            entity: entity.to_bits(),
            name: name.map(|n| n.as_str().to_owned()).unwrap_or_else(|| format!("{entity}")),
            effect: effect.effect.clone(),
            playing: effect.playing,
        })
        .collect();
    rows.sort_by(|a, b| a.name.cmp(&b.name).then(a.entity.cmp(&b.entity)));
    serde_json::to_value(rows).map_err(BrpError::internal)
}

/// `oxide.vfx.restart`: l'effetto riparte da zero.
fn vfx_restart_method(In(params): In<Option<Value>>, mut commands: Commands, effects: Query<(), With<ParticleEffect>>) -> BrpResult {
    #[derive(serde::Deserialize)]
    struct Restart {
        entity: u64,
    }
    let request: Restart = parse_params(params)?;
    let entity = Entity::try_from_bits(request.entity).ok_or_else(|| invalid_params("invalid entity"))?;
    if !effects.contains(entity) {
        return Err(invalid_params("the entity has no ParticleEffect"));
    }
    commands.entity(entity).insert(RestartEffect);
    Ok(Value::Null)
}

/// `oxide.vfx.save`: la definizione dell'effetto in un `.oxfx` del Content;
/// l'effetto poi usa quel file.
fn vfx_save_method(
    In(params): In<Option<Value>>,
    mut effects: Query<(Option<&Name>, &mut ParticleEffect)>,
    assets: Option<Res<crate::assets::ProjectAssets>>,
) -> BrpResult {
    let request: oxide_protocol::vfx::SaveEffect = parse_params(params)?;
    let entity = Entity::try_from_bits(request.entity).ok_or_else(|| invalid_params("invalid entity"))?;
    let (name, mut effect) = effects.get_mut(entity).map_err(|_| invalid_params("the entity has no ParticleEffect"))?;
    let content = assets
        .as_ref()
        .and_then(|a| a.content_dir())
        .ok_or_else(|| invalid_params("no project open: the Content cannot be written"))?;
    let path = match request.path {
        Some(path) => path.trim().replace('\\', "/").trim_start_matches('/').to_owned(),
        None => {
            let stem: String = name
                .map(|n| n.as_str().to_owned())
                .unwrap_or_else(|| format!("effect-{}", entity.index()))
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c.to_ascii_lowercase() } else { '_' })
                .collect();
            format!("effects/{stem}.oxfx")
        }
    };
    if !path.ends_with(".oxfx") {
        return Err(invalid_params("an effect file must end in .oxfx"));
    }
    if path.split('/').any(|part| part.is_empty() || part == "." || part == ".." || part.contains(':')) {
        return Err(invalid_params("the path must stay inside the Content"));
    }
    let file = path.split('/').fold(content.to_path_buf(), |file, part| file.join(part));
    write_effect(&file, &effect.definition).map_err(|err| BrpError::internal(format!("{}: {err}", file.display())))?;
    effect.effect = path.clone();
    serde_json::to_value(oxide_protocol::vfx::SavedEffect { path, file: file.display().to_string() }).map_err(BrpError::internal)
}

/// `oxide.vfx.preview`: aggiorna ciò che l'anteprima di un effetto mostra e
/// dice dov'è l'ultima immagine.
fn vfx_preview_method(
    In(params): In<Option<Value>>,
    mut previews: ResMut<EffectPreviews>,
    assets: Option<Res<crate::assets::ProjectAssets>>,
) -> BrpResult {
    let request: oxide_protocol::vfx::PreviewParams = parse_params(params)?;
    let definition = EffectDef::from_ron(&request.effect).map_err(|err| invalid_params(err.to_string()))?;
    let content = assets.as_ref().and_then(|assets| assets.content_dir());
    // The textures straight from their files: one just chosen is not imported yet.
    let pictures = content
        .map(|content| {
            definition
                .files()
                .into_iter()
                .filter(|(hint, _)| *hint == oxide_render::effect_model::AssetHint::Texture)
                .map(|(_, path)| (path.clone(), content.join(&path)))
                .collect()
        })
        .unwrap_or_default();
    let state = previews.request(
        &request.session,
        PreviewView {
            definition,
            pictures,
            size: UVec2::from_array(request.size),
            yaw: request.yaw,
            pitch: request.pitch,
            distance: request.distance,
            target: Vec3::from_array(request.target),
            paused: request.paused,
            speed: request.speed,
            looping: request.looping,
            floor: request.floor,
            restart: request.restart,
        },
    );
    let reply = oxide_protocol::vfx::PreviewReply { shared: state.shared, frame: state.frame, alive: state.alive, time: state.time };
    serde_json::to_value(reply).map_err(BrpError::internal)
}

fn write_effect(file: &std::path::Path, definition: &EffectDef) -> std::io::Result<()> {
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(file, definition.to_ron())
}

/// Le modifiche alla definizione di un effetto che viene da un file (dal
/// pannello Particles o da `entity.set_field`) si riscrivono nel file, e gli
/// altri effetti che lo usano le prendono subito; l'import e la ricarica che
/// seguono la scrittura trovano la stessa definizione e non cambiano nulla.
fn write_back_effects(
    effects: Query<(Entity, &ParticleEffect), Changed<ParticleEffect>>,
    mut sources: ResMut<EffectSources>,
    mut files: ResMut<Assets<ParticleEffectAsset>>,
    assets: Option<Res<crate::assets::ProjectAssets>>,
) {
    let Some(content) = assets.as_ref().and_then(|a| a.content_dir()) else { return };
    for (entity, effect) in &effects {
        let Some(source) = sources.0.get_mut(&entity) else { continue };
        let Some(from_file) = &source.from_file else { continue };
        if *from_file == effect.definition {
            continue;
        }
        let file = content.join(&source.path);
        if let Err(err) = write_effect(&file, &effect.definition) {
            warn!("effect {}: cannot write: {err}", file.display());
            continue;
        }
        source.from_file = Some(effect.definition.clone());
        if let Some(mut asset) = files.get_mut(&source.handle) {
            asset.0 = effect.definition.clone();
        }
        info!("effect {} saved", source.path);
    }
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
    let entity = Entity::try_from_bits(request.entity).ok_or_else(|| invalid_params("invalid entity"))?;
    let name = probes.get(entity).map_err(|_| invalid_params("the entity has no ReflectionProbe"))?;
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
        crate::material::build(app);
        app.add_plugins((oxide_render::OxideRenderPlugin::default(), crate::editor_quality::plugin))
            .add_plugins((crate::studio::plugin, crate::thumbnails::plugin, crate::model_preview::plugin, crate::splat::plugin))
            .add_systems(PostUpdate, (follow_editor_view_mode, view_style_on_editor_camera, patina_on_editor_camera, settings_on_editor_camera))
            .add_systems(Update, write_back_effects)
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

/// Unlit e Wireframe valgono solo per la camera del viewport: le camere del
/// gioco e le anteprime (materiali, animazioni) hanno il loro [`ViewStyle`].
fn view_style_on_editor_camera(
    mut commands: Commands,
    state: Option<Res<EditorState>>,
    cameras: Query<(Entity, Option<&ViewStyle>), With<EditorCamera>>,
) {
    let Some(state) = state else { return };
    let wanted = match state.view_mode {
        ViewMode::Unlit => ViewStyle::Unlit,
        ViewMode::Wireframe => ViewStyle::Wireframe,
        _ => ViewStyle::Lit,
    };
    for (camera, current) in &cameras {
        if current.copied().unwrap_or_default() != wanted {
            commands.entity(camera).insert(wanted);
        }
    }
}

/// La camera dell'editor guarda la stessa scena del gioco: se una camera del
/// gioco usa Patina, la usa anche lei, con le stesse impostazioni.
fn patina_on_editor_camera(
    mut commands: Commands,
    state: Option<Res<EditorState>>,
    game: Query<&Patina, (With<Camera3d>, Without<EditorOnly>)>,
    editor: Query<(Entity, Option<&Patina>), (With<Camera3d>, With<EditorOnly>, Without<PatinaInternal>, Without<RenderInternal>, Without<PreviewCamera>)>,
) {
    let limit = state.and_then(|state| crate::editor_quality::patina_limit(state.quality.effects));
    let source = game.iter().next();
    for (camera, current) in &editor {
        match (source, current) {
            (Some(patina), current) => {
                let quality = limit.map_or(patina.quality, |limit| patina.quality.min(limit));
                if current.is_none_or(|current| current.quality != quality) {
                    commands.entity(camera).insert(Patina { quality, ..patina.clone() });
                }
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
    state: Option<Res<EditorState>>,
    global: Query<(Entity, &RenderSettings), Without<Camera>>,
    game: Query<(&Camera, &RenderSettings), (With<Camera3d>, Without<EditorOnly>)>,
    editor: Query<(Entity, Option<&RenderSettings>), (With<Camera3d>, With<EditorOnly>, Without<PatinaInternal>, Without<RenderInternal>, Without<PreviewCamera>)>,
) {
    let source = game.iter().filter(|(camera, _)| camera.is_active).chain(game.iter()).map(|(_, s)| s).next();
    // Con una qualità o un modo di vista suoi, la camera dell'editor ha sempre
    // una copia sua, anche quando la scena usa le impostazioni globali.
    let own = state.map(|state| (state.quality, state.view_mode)).filter(|(quality, mode)| !crate::editor_quality::untouched(quality, *mode));
    let adjusted = own.and_then(|(quality, mode)| {
        let scene = source.or_else(|| global.iter().min_by_key(|(entity, _)| *entity).map(|(_, settings)| settings)).cloned();
        // Unlit toglie il tonemapping anche a una scena senza impostazioni.
        let mut settings = scene.or_else(|| (mode == ViewMode::Unlit).then(RenderSettings::default))?;
        crate::editor_quality::adjust(&mut settings, &quality, mode);
        Some(settings)
    });
    let source = adjusted.as_ref().or(source);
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
