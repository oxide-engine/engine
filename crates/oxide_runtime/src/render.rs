//! Oxide's renderer (`oxide_render`) connected to the runtime: visualizers
//! chosen by the editor, list of modes over BRP and Patina also on the
//! editor camera.

use bevy::prelude::*;
use bevy::remote::{BrpError, BrpResult};
use oxide_protocol::editing::ViewMode;
use oxide_protocol::visualization::methods;
use oxide_remote::EditorOnly;
use oxide_remote::OxideRemotePlugin;
use oxide_remote::editor::{EditorCamera, EditorState, PartOfWindow};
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
use oxide_render::view_resolution::ShownInWindow;
use oxide_render::view_style::ViewStyle;
use oxide_render::visualize::{ActiveVisualization, VisualizationRegistry};
use serde_json::Value;

pub fn register(remote: OxideRemotePlugin) -> OxideRemotePlugin {
    crate::vertex_paint::register(crate::weather::register(crate::material::register(remote)))
        .with_method(methods::VIEW_MODES, view_modes_method)
        .with_method(methods::SHADER_COMPLEXITY, shader_complexity_method)
        .with_method(render_protocol::methods::STATE, render_state_method)
        .with_method(render_protocol::methods::BAKE_PROBE, bake_probe_method)
        .with_method(oxide_protocol::vfx::methods::STATE, vfx_state_method)
        .with_method(oxide_protocol::vfx::methods::RESTART, vfx_restart_method)
        .with_method(oxide_protocol::vfx::methods::SAVE, vfx_save_method)
        .with_method(oxide_protocol::vfx::methods::PREVIEW, vfx_preview_method)
        .with_method(oxide_protocol::splat::methods::STATE, crate::splat::state_method)
        .with_method(oxide_protocol::zones::methods::STATE, crate::zones::state_method)
        .with_method(oxide_protocol::zones::methods::OVERRIDE, crate::zones::override_method)
        .with_method(oxide_protocol::spline::methods::GET, crate::spline_edit::get_method)
        .with_method(oxide_protocol::spline::methods::EDIT, crate::spline_edit::edit_method)
        .with_method(oxide_protocol::thumbnail::methods::RENDER, crate::thumbnails::render_method)
        .with_method(oxide_protocol::thumbnail::methods::MODEL_PREVIEW, crate::model_preview::preview_method)
}

/// `oxide.vfx.state`: the particle effects of the scene.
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

/// `oxide.vfx.restart`: the effect restarts from zero.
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

/// `oxide.vfx.save`: the effect definition into an `.oxfx` of the Content;
/// the effect then uses that file.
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

/// `oxide.vfx.preview`: updates what an effect preview shows and
/// says where the last image is.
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

/// Changes to the definition of an effect that comes from a file (from the
/// Particles panel or from `entity.set_field`) are written back to the file, and the
/// other effects that use it pick them up right away; the import and reload that
/// follow the write find the same definition and change nothing.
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

/// `oxide.render.state`: cameras, global settings, lights, probes, decals and
/// fog volumes of the scene, for the Render Settings and Lights panels.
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

/// `oxide.render.bake_probe`: starts the bake of the probe; the cubemap goes to
/// `probes/<name>.ktx2` in the Content.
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
        // A click finds the meshes Facet draws too.
        app.world_mut().get_resource_or_init::<oxide_remote::editor::SurfaceRaycasts>().0.push(facet_under);
        // Vertex snap (V while moving, Edit Pivot) reaches them as well.
        match app.world_mut().get_resource_mut::<oxide_remote::editor::VertexSources>() {
            Some(mut sources) => sources.0.push(facet_vertices),
            None => {
                app.insert_resource(oxide_remote::editor::VertexSources(vec![facet_vertices]));
            }
        }
        app.add_systems(Startup, |support: Option<Res<oxide_render::facet::FacetSupport>>, mut commands: Commands| {
            if support.is_some_and(|support| !support.supported()) {
                commands.insert_resource(oxide_remote::WithoutVirtualGeometry);
            }
        });
        app.add_observer(|added: On<Add<EditorCamera>>, mut commands: Commands| {
            commands.entity(added.entity).try_insert(oxide_render::camera_memory::KeepsMemory);
        });
        // The renderer does not know who plays: it is told which images are a part of the window.
        app.add_observer(|part: On<Add<PartOfWindow>>, mut commands: Commands| {
            commands.entity(part.entity).try_insert(ShownInWindow);
        })
        .add_observer(|part: On<Remove<PartOfWindow>>, mut commands: Commands| {
            commands.entity(part.entity).try_remove::<ShownInWindow>();
        });
        app.add_plugins((oxide_render::OxideRenderPlugin::default(), crate::editor_quality::plugin))
            .add_plugins((
                crate::studio::plugin,
                crate::thumbnails::plugin,
                crate::model_preview::plugin,
                crate::splat::plugin,
                crate::gltf_lights::plugin,
                crate::zones::plugin,
                crate::vertex_paint::plugin,
                crate::volumes::plugin,
                crate::spline_edit::plugin,
                crate::weather::plugin,
            ))
            .add_systems(
                PostUpdate,
                (follow_editor_view_mode, view_style_on_editor_camera, patina_on_editor_camera, settings_on_editor_camera, outline_selection),
            )
            .add_systems(Update, write_back_effects)
            // After PostUpdate too: what it makes must not flash in the Outliner.
            .add_systems(PreUpdate, hide_internal_entities)
            .add_systems(PostUpdate, hide_internal_entities.after(TransformSystems::Propagate));
    }
}

/// The vertices of the meshes Facet draws, for vertex snap: those of their
/// fallback mesh (a simplified cut, the original mesh is gone from memory),
/// so a snap on a Facet model lands on a vertex near the real one.
fn facet_vertices(world: &World, visit: &mut dyn FnMut(Entity, &GlobalTransform, Option<&bevy::camera::primitives::Aabb>, &[[f32; 3]])) {
    use oxide_render::facet::{FacetAsset, FacetMesh3d};
    let Some(mut meshes) = world.try_query::<(Entity, &FacetMesh3d, &GlobalTransform, Option<&bevy::camera::primitives::Aabb>)>() else { return };
    let Some(assets) = world.get_resource::<Assets<FacetAsset>>() else { return };
    for (entity, mesh, place, aabb) in meshes.iter(world) {
        if let Some(data) = assets.get(&mesh.asset).and_then(|asset| asset.meshes.get(mesh.mesh as usize)) {
            visit(entity, place, aabb, &data.fallback.positions);
        }
    }
}

/// The mesh that Facet draws under a ray, and how far. Not one of the editor's own (the model
/// of a window).
fn facet_under(world: &World, ray: Ray3d) -> Option<(Entity, f32)> {
    let of_the_level = |entity: Entity| {
        let mut above = Some(entity);
        while let Some(entity) = above {
            if world.get::<EditorOnly>(entity).is_some() {
                return false;
            }
            above = world.get::<ChildOf>(entity).map(ChildOf::parent);
        }
        true
    };
    crate::model_pieces::hit_mesh(world, ray, of_the_level)
}

/// The selection outline of the editor camera: the selected entities (the
/// main one brighter) and the one under the cursor, with the meshes of their
/// children (a glTF model is outlined whole when its root is selected). Off
/// in Play, in Game View and with Show › Selection Outline off; never on a
/// game camera.
fn outline_selection(
    mut commands: Commands,
    state: Option<Res<EditorState>>,
    mut targets: ResMut<oxide_render::outline::OutlineTargets>,
    cameras: Query<(Entity, Option<&oxide_render::outline::SelectionOutline>), With<EditorCamera>>,
    children: Query<&Children>,
    meshes: Query<
        (),
        Or<(With<Mesh3d>, With<oxide_render::facet::FacetMesh3d>, With<oxide_render::facet::FacetInstances>)>,
    >,
    editor_only: Query<(), With<EditorOnly>>,
    windows: Option<Res<crate::actors::window::ActorWindows>>,
) {
    use oxide_render::outline::{OutlineClass, OutlineTargets, SelectionOutline};
    let state = state.filter(|state| !state.viewing_game() && state.show.outline && !state.show.game_view);
    let wanted = state.as_ref().map(|state| {
        let style = state.show.selection.sanitized();
        SelectionOutline { color: Color::srgb(style.color[0], style.color[1], style.color[2]), width: style.width }
    });
    for (camera, current) in &cameras {
        match wanted {
            Some(outline) if current != Some(&outline) => {
                commands.entity(camera).insert(outline);
            }
            None if current.is_some() => {
                commands.entity(camera).remove::<SelectionOutline>();
            }
            _ => {}
        }
    }
    let mut next = OutlineTargets::default();
    if let Some(state) = state {
        let mut add = |root: Entity, class: OutlineClass| {
            for entity in std::iter::once(root).chain(children.iter_descendants(root)) {
                if meshes.contains(entity) && (entity == root || !editor_only.contains(entity)) {
                    next.insert(entity, class);
                }
            }
        };
        let primary = state.primary();
        for entity in &state.selection {
            add(*entity, if Some(*entity) == primary { OutlineClass::Primary } else { OutlineClass::Selected });
        }
        if let Some(hovered) = state.hovered.filter(|hovered| !state.selection.contains(hovered)) {
            add(hovered, OutlineClass::Hovered);
        }
    }
    // What is selected in the windows of the actors.
    for (root, class) in windows.iter().flat_map(|windows| windows.outlined()) {
        for entity in std::iter::once(root).chain(children.iter_descendants(root)).filter(|entity| meshes.contains(*entity)) {
            next.insert(entity, class);
        }
    }
    if *targets != next {
        *targets = next;
    }
}

/// `oxide.view.modes`: the visualizers that this game knows how to draw.
fn view_modes_method(In(_): In<Option<Value>>, registry: Res<VisualizationRegistry>) -> BrpResult {
    serde_json::to_value(registry.modes()).map_err(|err| BrpError::internal(err))
}

/// `oxide.view.shader_complexity`: the materials in view, the most expensive first.
fn shader_complexity_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let params: oxide_protocol::visualization::ShaderComplexityParams = match params {
        Some(Value::Null) | None => Default::default(),
        params => parse_params(params)?,
    };
    let report = oxide_render::shader_complexity::report(world, params.limit, |world, entity| world.get::<EditorOnly>(entity).is_some());
    serde_json::to_value(report).map_err(BrpError::internal)
}

/// The view mode chosen in the editor becomes the active visualizer. During
/// Play the game is seen as it is, as for Unlit and Wireframe.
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

/// Unlit and Wireframe apply only to the viewport camera: the game's cameras
/// and the previews (materials, animations) have their own [`ViewStyle`].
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

/// The editor camera looks at the same scene as the game: if a game
/// camera uses Patina, it uses it too, with the same settings.
fn patina_on_editor_camera(
    mut commands: Commands,
    state: Option<Res<EditorState>>,
    game: Query<&Patina, (With<Camera3d>, Without<EditorOnly>)>,
    editor: Query<(Entity, Option<&Patina>), (With<Camera3d>, With<EditorOnly>, Without<PartOfWindow>, Without<PatinaInternal>, Without<RenderInternal>, Without<PreviewCamera>)>,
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

/// The rendering settings proper to the game camera also apply
/// to the editor camera: the viewport shows what the game will see.
/// Without them (global settings or none) the editor camera has none
/// of its own and follows the global ones like the game.
fn settings_on_editor_camera(
    mut commands: Commands,
    state: Option<Res<EditorState>>,
    global: Query<(Entity, &RenderSettings), Without<Camera>>,
    game: Query<(&Camera, &RenderSettings), (With<Camera3d>, Without<EditorOnly>)>,
    editor: Query<(Entity, Option<&RenderSettings>), (With<Camera3d>, With<EditorOnly>, Without<PartOfWindow>, Without<PatinaInternal>, Without<RenderInternal>, Without<PreviewCamera>)>,
) {
    let source = game.iter().filter(|(camera, _)| camera.is_active).chain(game.iter()).map(|(_, s)| s).next();
    // With a quality or view mode of its own, the editor camera always has
    // a copy of its own, even when the scene uses the global settings.
    let own = state.map(|state| (state.quality, state.view_mode)).filter(|(quality, mode)| !crate::editor_quality::untouched(quality, *mode));
    let adjusted = own.and_then(|(quality, mode)| {
        let scene = source.or_else(|| global.iter().min_by_key(|(entity, _)| *entity).map(|(_, settings)| settings)).cloned();
        // Unlit removes the tonemapping even from a scene without settings.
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

/// The renderer's internal entities (card capture cameras, atmosphere
/// planet) do not belong to the game: no Outliner, no saved scenes.
fn hide_internal_entities(
    mut commands: Commands,
    // The lower levels of detail are the model's own: only the renderer's
    // extras leave them out.
    internal: Query<Entity, (Or<(With<PatinaInternal>, With<RenderInternal>)>, Without<EditorOnly>, Without<crate::lods::LowerLod>)>,
) {
    for entity in &internal {
        commands.entity(entity).insert(EditorOnly);
    }
}

#[cfg(test)]
mod outline_tests {
    use super::*;

    #[test]
    fn outline_selection_has_valid_access() {
        IntoSystem::into_system(outline_selection).initialize(&mut World::new());
    }

    /// A selected glTF root outlines its meshes; the main selection wins over
    /// the hover; editor helpers under the root are left out.
    #[test]
    fn outline_follows_the_selection() {
        use oxide_render::outline::{OutlineClass, OutlineTargets};
        let mut app = App::new();
        app.init_resource::<OutlineTargets>().add_systems(Update, outline_selection);
        let mesh = Mesh3d(Handle::default());
        let root = app.world_mut().spawn_empty().id();
        let part = app.world_mut().spawn((mesh.clone(), ChildOf(root))).id();
        let helper = app.world_mut().spawn((mesh.clone(), EditorOnly, ChildOf(root))).id();
        let other = app.world_mut().spawn(mesh).id();
        let mut state = EditorState::default();
        state.selection = vec![other, root].into();
        state.hovered = Some(other);
        app.insert_resource(state);
        app.update();
        let targets = &app.world().resource::<OutlineTargets>().0;
        assert_eq!(targets.get(&part), Some(&OutlineClass::Primary));
        assert_eq!(targets.get(&other), Some(&OutlineClass::Selected));
        assert!(!targets.contains_key(&helper) && !targets.contains_key(&root));

        app.world_mut().resource_mut::<EditorState>().show.outline = false;
        app.update();
        assert!(app.world().resource::<OutlineTargets>().0.is_empty());
    }
}
