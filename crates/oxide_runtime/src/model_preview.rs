//! The glTF viewer (`oxide.model.preview`): the document of a
//! model opened in the editor shows the model alone, and the camera orbits
//! around it.
//!
//! Every document has a studio: the model, a floor under it, two
//! lights (the main one with shadows) and a camera, on a render layer of its own and
//! far from the scene. The image is as big as the panel and reaches
//! the editor in shared memory. It is redrawn when the view changes and for
//! a few frames after (shaders and geometry arriving), plus an image every
//! so often; with no requests for a few seconds the studio is torn down.

use crate::studio::{self, ModelInfo, ModelParts, StudioModelReady};
use bevy::camera::RenderTarget;
use bevy::core_pipeline::tonemapping::Tonemapping;
use bevy::light::GeneratedEnvironmentMapLight;
use bevy::pbr::wireframe::NoWireframe;
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy::remote::{BrpError, BrpResult};
use bevy::render::gpu_readback::{Readback, ReadbackComplete};
use bevy::render::render_resource::{TextureFormat, TextureUsages};
use bevy::render::view::Msaa;
use bevy::world_serialization::WorldAsset;
use oxide_protocol::shared_image::SharedImageWriter;
use oxide_protocol::thumbnail::{ModelPreviewParams, ModelPreviewReply};
use oxide_remote::{EditorOnly, parse_params};
use oxide_render::material_graph::preview::{PreviewCamera, environment_cubemap};
use oxide_render::settings::RenderInternal;
use serde_json::Value;
use std::time::{Duration, Instant};

/// The layer of the first studio; the others follow it.
const FIRST_LAYER: usize = 56;
/// Studios open together, at most.
const MAX_VIEWERS: usize = 4;
const ORIGIN: Vec3 = Vec3::new(0.0, 0.0, -8000.0);
const IDLE_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_FPS: f32 = 60.0;
/// Frames redrawn after a change.
const SETTLE_FRAMES: u32 = 30;
/// After loading: Facet's shaders and geometry arriving.
const LOADED_FRAMES: u32 = 180;
/// At rest, an image every so often.
const REFRESH: Duration = Duration::from_millis(1000);
const BACKGROUND: Color = Color::srgb(0.13, 0.135, 0.145);
const FOV_DEGREES: f32 = 30.0;

#[derive(Component)]
struct ModelViewerCamera;

struct Studio {
    root: Entity,
    model: Entity,
    camera: Entity,
    floor: Entity,
    reader: Entity,
    scene: Handle<WorldAsset>,
    image: Handle<Image>,
    size: UVec2,
    path: String,
    reload: u32,
    info: Option<ModelInfo>,
    since: u32,
}

struct Viewer {
    params: ModelPreviewParams,
    touched: Instant,
    index: usize,
    settle: u32,
    last_read: f32,
    last_refresh: Instant,
    frame: u64,
    error: Option<String>,
    shared: Option<SharedImageWriter>,
    studio: Option<Studio>,
}

#[derive(Resource, Default)]
pub struct ModelPreviews {
    viewers: HashMap<String, Viewer>,
    blocks: u32,
    graveyard: Vec<Entity>,
    environment: Option<Handle<Image>>,
    floor: Option<(Handle<Mesh>, Handle<StandardMaterial>)>,
}

impl ModelPreviews {
    fn request(&mut self, mut params: ModelPreviewParams) -> Result<ModelPreviewReply, String> {
        params.size = [params.size[0].clamp(64, 4096), params.size[1].clamp(64, 4096)];
        params.zoom = if params.zoom.is_finite() { params.zoom.clamp(0.05, 50.0) } else { 1.0 };
        if !self.viewers.contains_key(&params.session) {
            let used: Vec<usize> = self.viewers.values().map(|viewer| viewer.index).collect();
            let Some(index) = (0..MAX_VIEWERS).find(|index| !used.contains(index)) else {
                return Err("too many model previews are open".into());
            };
            let viewer = Viewer {
                params: params.clone(),
                touched: Instant::now(),
                index,
                settle: SETTLE_FRAMES,
                last_read: 0.0,
                last_refresh: Instant::now(),
                frame: 0,
                error: None,
                shared: None,
                studio: None,
            };
            self.viewers.insert(params.session.clone(), viewer);
        }
        let viewer = self.viewers.get_mut(&params.session).expect("just inserted");
        viewer.touched = Instant::now();
        if viewer.params != params {
            viewer.params = params;
            viewer.settle = viewer.settle.max(SETTLE_FRAMES);
        }
        let info = viewer.studio.as_ref().and_then(|studio| studio.info);
        let (size, radius) = info.map_or(([0.0; 3], 0.0), |info| ((info.max - info.min).to_array(), info.radius()));
        Ok(ModelPreviewReply {
            shared: viewer.shared.as_ref().filter(|_| viewer.frame > 0).map(|shared| shared.name().to_owned()).unwrap_or_default(),
            frame: viewer.frame,
            loading: info.is_none() && viewer.error.is_none(),
            error: viewer.error.clone(),
            size,
            radius,
            meshes: info.map_or(0, |info| info.meshes),
            triangles: info.map_or(0, |info| info.triangles),
            materials: info.map_or(0, |info| info.materials),
        })
    }
}

pub(crate) fn plugin(app: &mut App) {
    app.init_resource::<ModelPreviews>().add_observer(receive).add_systems(First, bury).add_systems(Update, (prepare, drive).chain());
}

/// `oxide.model.preview`.
pub fn preview_method(In(params): In<Option<Value>>, mut previews: ResMut<ModelPreviews>, assets: Option<Res<crate::assets::ProjectAssets>>) -> BrpResult {
    let request: ModelPreviewParams = parse_params(params)?;
    if let Some(assets) = &assets
        && !assets.contains(&request.path)
    {
        let reply = ModelPreviewReply { error: Some(format!("{} is not imported yet", request.path)), ..default() };
        return serde_json::to_value(reply).map_err(BrpError::internal);
    }
    let reply = previews.request(request).map_err(oxide_remote::invalid_params)?;
    serde_json::to_value(reply).map_err(BrpError::internal)
}

fn bury(mut commands: Commands, mut previews: ResMut<ModelPreviews>) {
    for entity in std::mem::take(&mut previews.graveyard) {
        if let Ok(mut entity) = commands.get_entity(entity) {
            entity.try_despawn();
        }
    }
}

fn target_image(size: UVec2) -> Image {
    // BGRA as the editor interface wants it: no conversion.
    let mut image = Image::new_target_texture(size.x, size.y, TextureFormat::Bgra8UnormSrgb, None);
    image.texture_descriptor.usage |= TextureUsages::COPY_SRC;
    image
}

/// Floor and environment map, at the first studio. A separate system: `drive`
/// reads the meshes (the bounds of the model).
fn prepare(mut previews: ResMut<ModelPreviews>, mut images: ResMut<Assets<Image>>, mut meshes: ResMut<Assets<Mesh>>, mut materials: ResMut<Assets<StandardMaterial>>) {
    if previews.viewers.is_empty() || previews.floor.is_some() {
        return;
    }
    previews.environment = Some(images.add(environment_cubemap()));
    let material = StandardMaterial { base_color: Color::srgb(0.2, 0.205, 0.215), perceptual_roughness: 0.95, reflectance: 0.1, ..default() };
    previews.floor = Some((meshes.add(Circle::new(1.0).mesh().resolution(96)), materials.add(material)));
}

#[allow(clippy::too_many_arguments)]
fn drive(
    mut commands: Commands,
    mut previews: ResMut<ModelPreviews>,
    mut images: ResMut<Assets<Image>>,
    server: Res<AssetServer>,
    assets: Option<Res<crate::assets::ProjectAssets>>,
    mut cameras: Query<(&mut Camera, &mut Transform, &mut Projection), With<ModelViewerCamera>>,
    mut floors: Query<(&mut Transform, &mut Visibility), Without<ModelViewerCamera>>,
    ready: Query<(), With<StudioModelReady>>,
    parts: ModelParts,
    time: Res<Time<Real>>,
) {
    if previews.viewers.is_empty() {
        return;
    }
    let previews = previews.as_mut();
    let (Some(environment), Some(floor)) = (previews.environment.clone(), previews.floor.clone()) else { return };
    let graveyard = &mut previews.graveyard;
    previews.viewers.retain(|_, viewer| {
        let open = viewer.touched.elapsed() < IDLE_TIMEOUT;
        if !open {
            graveyard.extend(viewer.studio.take().map(|studio| studio.root));
        }
        open
    });

    for viewer in previews.viewers.values_mut() {
        let params = viewer.params.clone();
        let size = UVec2::from_array(params.size);
        let layer = FIRST_LAYER + viewer.index;
        let origin = ORIGIN + Vec3::X * 1000.0 * viewer.index as f32;
        // Another model (or the same one reloaded): new studio.
        if viewer.studio.as_ref().is_some_and(|studio| studio.path != params.path || studio.reload != params.reload) {
            graveyard.extend(viewer.studio.take().map(|studio| studio.root));
            viewer.error = None;
        }
        if viewer.studio.is_none() {
            let render_layers = studio::layers(layer);
            let root = commands.spawn((Name::new("Model Preview"), Transform::from_translation(origin), Visibility::default(), RenderInternal, EditorOnly)).id();
            let (model, scene) = studio::spawn_model(&mut commands, &server, assets.as_deref(), root, &params.path, layer, true);
            let floor = commands
                .spawn((
                    Name::new("Model Preview Floor"),
                    Mesh3d(floor.0.clone()),
                    MeshMaterial3d(floor.1.clone()),
                    Transform::default(),
                    Visibility::Hidden,
                    NoWireframe,
                    render_layers.clone(),
                    RenderInternal,
                    EditorOnly,
                    ChildOf(root),
                ))
                .id();
            studio::spawn_lights(&mut commands, root, studio::layers(layer), true);
            let image = images.add(target_image(size));
            let camera = commands
                .spawn((
                    (Name::new("Model Preview Camera"), ModelViewerCamera, PreviewCamera, RenderInternal, EditorOnly, Camera3d::default()),
                    Camera { order: -85, clear_color: ClearColorConfig::Custom(BACKGROUND), ..default() },
                    RenderTarget::Image(image.clone().into()),
                    Msaa::Off,
                    bevy::anti_alias::smaa::Smaa::default(),
                    Tonemapping::TonyMcMapface,
                    Projection::Perspective(PerspectiveProjection { fov: FOV_DEGREES.to_radians(), ..default() }),
                    GeneratedEnvironmentMapLight { environment_map: environment.clone(), intensity: 600.0, ..default() },
                    studio::orbit(Vec3::ZERO, params.yaw, params.pitch, 4.0),
                    render_layers,
                    ChildOf(root),
                ))
                .id();
            let reader = commands.spawn((Name::new("Model Preview Readback"), RenderInternal, EditorOnly, ChildOf(root))).id();
            viewer.studio = Some(Studio { root, model, camera, floor, reader, scene, image, size, path: params.path.clone(), reload: params.reload, info: None, since: 0 });
            share(viewer, &mut previews.blocks);
        }
        let Some(studio) = &mut viewer.studio else { continue };
        if studio.size != size {
            studio.size = size;
            studio.image = images.add(target_image(size));
            commands.entity(studio.camera).insert(RenderTarget::Image(studio.image.clone().into()));
            // The reads in flight have the size of before.
            graveyard.push(studio.reader);
            studio.reader = commands.spawn((Name::new("Model Preview Readback"), RenderInternal, EditorOnly, ChildOf(studio.root))).id();
            share(viewer, &mut previews.blocks);
        }
        let Some(studio) = &mut viewer.studio else { continue };

        // ----- the model
        if studio.info.is_none() && viewer.error.is_none() {
            if server.load_state(&studio.scene).is_failed() {
                viewer.error = Some("The glTF cannot be loaded".into());
            } else if ready.contains(studio.model) && server.is_loaded_with_dependencies(&studio.scene) {
                studio.since += 1;
                // The mesh boxes are computed at the end of the frame.
                if studio.since > 3 {
                    match parts.info(studio.model) {
                        Some(info) => {
                            studio.info = Some(info);
                            viewer.settle = LOADED_FRAMES;
                            if let Ok((mut transform, mut visibility)) = floors.get_mut(studio.floor) {
                                let center = info.center() - origin;
                                *transform = Transform::from_translation(Vec3::new(center.x, center.y, info.min.z - origin.z))
                                    .with_scale(Vec3::splat(info.radius() * 4.0));
                                *visibility = Visibility::Inherited;
                            }
                        }
                        None if studio.since > 300 => viewer.error = Some("The glTF has no meshes".into()),
                        None => {}
                    }
                }
            }
        }
        if let Ok((_, mut visibility)) = floors.get_mut(studio.floor)
            && studio.info.is_some()
        {
            visibility.set_if_neq(if params.floor { Visibility::Inherited } else { Visibility::Hidden });
        }

        // ----- the camera
        let (center, radius) = studio.info.map_or((origin, 1.0), |info| (info.center(), info.radius()));
        let fov = FOV_DEGREES.to_radians();
        let distance = studio::fit_distance(radius, fov) * params.zoom;
        let target = center - origin + Vec3::from_array(params.pan) * radius;
        if viewer.last_refresh.elapsed() > REFRESH {
            viewer.last_refresh = Instant::now();
            viewer.settle = viewer.settle.max(2);
        }
        let drawing = viewer.settle > 0;
        viewer.settle = viewer.settle.saturating_sub(1);
        if let Ok((mut camera, mut transform, mut projection)) = cameras.get_mut(studio.camera) {
            if camera.is_active != drawing {
                camera.is_active = drawing;
            }
            transform.set_if_neq(studio::orbit(target, params.yaw, params.pitch, distance));
            if let Projection::Perspective(perspective) = projection.as_mut() {
                let near = (radius * 0.002).max(0.005);
                let far = distance + radius * 30.0;
                if perspective.near != near || perspective.far != far {
                    perspective.near = near;
                    perspective.far = far;
                }
            }
        }
        let now = time.elapsed_secs();
        if drawing && now - viewer.last_read >= 0.9 / MAX_FPS {
            viewer.last_read = now;
            commands.entity(studio.reader).insert(Readback::texture(studio.image.clone()));
        } else {
            commands.entity(studio.reader).remove::<Readback>();
        }
    }
}

/// A new shared block, as big as the image.
fn share(viewer: &mut Viewer, blocks: &mut u32) {
    *blocks += 1;
    let name = format!("Local\\OxideModelPreview-{}-{}", std::process::id(), blocks);
    let [width, height] = viewer.params.size;
    match SharedImageWriter::new(&name, width, height) {
        Ok(shared) => viewer.shared = Some(shared),
        Err(err) => error!("the model preview cannot be shared with the editor: {err}"),
    }
}

fn receive(event: On<ReadbackComplete>, mut previews: ResMut<ModelPreviews>) {
    for viewer in previews.viewers.values_mut() {
        let Some(studio) = &viewer.studio else { continue };
        if studio.reader != event.entity {
            continue;
        }
        let UVec2 { x: width, y: height } = studio.size;
        let stride = (width as usize * 4).next_multiple_of(256);
        // The background is opaque: with alpha 0 the camera has not drawn yet.
        if event.data.get(3).is_none_or(|alpha| *alpha == 0) {
            return;
        }
        let frame = viewer.frame + 1;
        if let Some(shared) = &mut viewer.shared
            && shared.write(frame, width, height, stride, &event.data)
        {
            viewer.frame = frame;
        }
        return;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// System parameters do not trample each other (in a game it would be a panic at startup).
    #[test]
    fn systems_have_disjoint_access() {
        let mut world = World::new();
        let mut prepare = IntoSystem::into_system(prepare);
        prepare.initialize(&mut world);
        let mut drive = IntoSystem::into_system(drive);
        drive.initialize(&mut world);
    }

    fn params(session: &str) -> ModelPreviewParams {
        ModelPreviewParams {
            session: session.into(),
            path: "a.glb".into(),
            size: [10, 9000],
            yaw: 0.0,
            pitch: 0.0,
            zoom: f32::NAN,
            pan: [0.0; 3],
            floor: true,
            reload: 0,
        }
    }

    #[test]
    fn every_document_has_its_own_studio() {
        let mut previews = ModelPreviews::default();
        let reply = previews.request(params("a")).unwrap();
        assert!(reply.loading && reply.shared.is_empty());
        previews.request(params("b")).unwrap();
        assert_eq!((previews.viewers["a"].index, previews.viewers["b"].index), (0, 1));
        assert_eq!(previews.viewers["a"].params.size, [64, 4096]);
        assert_eq!(previews.viewers["a"].params.zoom, 1.0);
        for session in ["c", "d"] {
            previews.request(params(session)).unwrap();
        }
        assert!(previews.request(params("e")).is_err());
    }
}
