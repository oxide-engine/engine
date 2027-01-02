//! The shadow of characters in Patina's light.
//!
//! Patina's scene (distance fields, cards, ray tracing) is made of meshes that keep their shape.
//! One with a skin would be in it in the pose it was modelled in, arms wide, wherever its node
//! is, so it is left out ([`super::scene`]), and its shadow in the light from all around comes
//! from a few capsules on its bones: [`super::core::capsules`] fits them to the mesh, once, away
//! from the frame; here they follow the joints at every frame, for the characters near the
//! camera, and `shaders/body_shadows.wesl` works out how much light they hide from each pixel
//! near them. The composite dims the indirect light by it.
//!
//! A character is every mesh with a skin on the same joints: body, head and clothes are one.
//! See `docs/patina.md`.

use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use bevy::asset::{AssetEventSystems, AssetId, RenderAssetUsages, embedded_asset, load_embedded_asset};
use bevy::camera::primitives::{Frustum, Sphere};
use bevy::camera::visibility::{InheritedVisibility, RenderLayers};
use bevy::core_pipeline::prepass::ViewPrepassTextures;
use bevy::core_pipeline::schedule::{Core3d, Core3dSystems};
use bevy::light::NotShadowCaster;
use bevy::mesh::skinning::{SkinnedMesh, SkinnedMeshInverseBindposes};
use bevy::mesh::{Indices, PrimitiveTopology, VertexAttributeValues};
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy::render::camera::ExtractedCamera;
use bevy::render::diagnostic::RecordDiagnostics;
use bevy::render::extract_resource::{ExtractResource, ExtractResourcePlugin};
use bevy::render::render_resource::binding_types::{
    storage_buffer_read_only_sized, texture_2d, texture_depth_2d, texture_storage_2d, uniform_buffer, uniform_buffer_sized,
};
use bevy::render::render_resource::*;
use bevy::render::renderer::{RenderContext, RenderDevice, ViewQuery};
use bevy::render::view::{ExtractedView, ViewUniform, ViewUniformOffset, ViewUniforms};
use bevy::render::{Render, RenderApp, RenderStartup, RenderSystems};
use bevy::shape::ViewFrustum;
use bytemuck::{Pod, Zeroable};
use oxide_platform::background::{self, Pending};

use super::core::capsules::{self, Capsule, Limb, MOST_CAPSULES, Piece, Whole};
use super::gather::{GatherTextures, patina_composite, patina_gather, storage_texture, storage_texture_with};
use super::sdf::SceneMaterials;
use super::settings::{Patina, PatinaSettings};
use super::surface_cache::{CardCaptureCamera, PatinaInternal};
use crate::settings::RenderInternal;

/// Characters with a shadow at most: the nearest ones.
pub const MOST_BODIES: usize = 64;
/// Metres from the camera beyond which a character has no shadow of this kind; it goes away over
/// the last fifth of them.
pub const FARTHEST_BODY: f32 = 40.0;
/// How much of its shadow a body keeps on its own skin and clothes.
const ON_ITSELF: f32 = 0.5;

/// The characters near the cameras, as they stand in this frame.
#[derive(Resource, Clone, Default, ExtractResource)]
#[extract_app(RenderApp)]
pub struct BodyShadows(Arc<Posed>);

#[derive(Default)]
struct Posed {
    bodies: Vec<Body>,
    capsules: Vec<Capsule>,
}

struct Body {
    whole: Whole,
    /// In [`Posed::capsules`].
    capsules: Range<usize>,
    /// The cameras that see it.
    layers: RenderLayers,
    /// How much of its shadow there is, 0 to 1.
    strength: f32,
}

pub(super) fn build(app: &mut App) {
    embedded_asset!(app, "shaders/body_shadows.wesl");
    app.init_resource::<BodyShadows>()
        .add_plugins(ExtractResourcePlugin::<BodyShadows>::default())
        // Before the events of this frame: a model that is loaded again has its new joints in the
        // next one, when its entities have been made anew.
        .add_systems(PostUpdate, pose_bodies.after(TransformSystems::Propagate).before(AssetEventSystems).in_set(super::PatinaPrepares));
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
    render_app
        .add_systems(RenderStartup, init_pipelines)
        .add_systems(Render, prepare_body_shadows.in_set(RenderSystems::PrepareResources))
        .add_systems(Core3d, patina_body_shadows.after(patina_gather).before(patina_composite).before(Core3dSystems::MainPass));
}

/// The meshes of a character and their skins, in order. All those made from the same model have
/// the same, and the same capsules.
type Model = Vec<(AssetId<Mesh>, AssetId<SkinnedMeshInverseBindposes>)>;

/// A limb, and which mesh of the character has its joint.
struct Carried {
    mesh: usize,
    limb: Limb,
}

/// The limbs that are being made, and per joint of the character a mesh that has it and its
/// number there.
type Coming = (Pending<Vec<Limb>>, Vec<(usize, u32)>);

/// The capsules of a model.
#[derive(Default)]
struct Fit {
    /// Empty until they are made the first time, and when the meshes have nothing to fit.
    limbs: Vec<Carried>,
    coming: Option<Coming>,
    /// A mesh or a skin of the model has changed since they were begun. They stay until there are
    /// new ones, so a mesh that a game writes at every frame has a shadow too.
    old: bool,
}

/// The meshes with a skin on the same joints.
struct Character {
    /// As many as in `model`, in the same order.
    meshes: Vec<Entity>,
    model: Model,
}

/// What [`pose_bodies`] keeps from one frame to the next.
#[derive(Default)]
struct Followed {
    /// The meshes with a skin near the cameras, when `characters` was made.
    near: Vec<Entity>,
    characters: Vec<Character>,
    fits: HashMap<Model, Fit>,
    said_too_many: bool,
}

impl Followed {
    /// A model that was imported again keeps its ids: what was fitted to it is old.
    fn asset_changed<A: Asset>(&mut self, event: &AssetEvent<A>, part: impl Fn(&(AssetId<Mesh>, AssetId<SkinnedMeshInverseBindposes>)) -> AssetId<A>) {
        match event {
            AssetEvent::Modified { id } => {
                for (model, fit) in &mut self.fits {
                    fit.old |= model.iter().any(|ids| part(ids) == *id);
                }
            }
            AssetEvent::Removed { id } => self.fits.retain(|model, _| model.iter().all(|ids| part(ids) != *id)),
            _ => {}
        }
    }
}

type HasSkin = (Without<NotShadowCaster>, Without<RenderInternal>, Without<PatinaInternal>);
type SkinOf = (Entity, &'static SkinnedMesh, &'static Mesh3d, &'static InheritedVisibility, Option<&'static RenderLayers>);

/// The characters near the cameras, each in its capsules. Nothing to do in a scene without.
#[allow(clippy::type_complexity, clippy::too_many_arguments)]
fn pose_bodies(
    settings: Res<PatinaSettings>,
    cameras: Query<(&Camera, &GlobalTransform, Option<&RenderLayers>), (With<Patina>, Without<CardCaptureCamera>)>,
    skins: Query<SkinOf, HasSkin>,
    changed: Query<(), (With<SkinnedMesh>, Or<(Changed<SkinnedMesh>, Changed<Mesh3d>)>)>,
    places: Query<&GlobalTransform>,
    parents: Query<&ChildOf>,
    materials: SceneMaterials,
    meshes: Res<Assets<Mesh>>,
    binds: Option<Res<Assets<SkinnedMeshInverseBindposes>>>,
    mut mesh_events: MessageReader<AssetEvent<Mesh>>,
    mut bind_events: MessageReader<AssetEvent<SkinnedMeshInverseBindposes>>,
    mut followed: Local<Followed>,
    mut shadows: ResMut<BodyShadows>,
) {
    let followed = &mut *followed;
    for event in mesh_events.read() {
        followed.asset_changed(event, |(mesh, _)| *mesh);
    }
    for event in bind_events.read() {
        followed.asset_changed(event, |(_, binds)| *binds);
    }
    let strength = settings.character_shadows.clamp(0.0, 1.0);
    let eyes: Vec<(Vec3, RenderLayers)> = cameras
        .iter()
        .filter(|(camera, ..)| camera.is_active && strength > 0.0)
        .map(|(_, place, layers)| (place.translation(), layers.cloned().unwrap_or_default()))
        .collect();
    let to_an_eye = |p: Vec3, layers: &RenderLayers| {
        eyes.iter().filter(|(_, seen)| seen.intersects(layers)).map(|(eye, _)| eye.distance(p)).fold(f32::INFINITY, f32::min)
    };
    let mut near = Vec::new();
    if !eyes.is_empty() {
        near.extend(skins.iter().filter_map(|(entity, skin, _, visible, layers)| {
            // (Its first joint may be at its feet, or where it was spawned: some metres more.)
            let root = places.get(*skin.joints.first()?).ok()?.translation();
            let seen = visible.get() && to_an_eye(root, layers.unwrap_or_default()) < 1.25 * FARTHEST_BODY;
            (seen && !materials.is_translucent(entity)).then_some(entity)
        }));
    }
    if near.is_empty() {
        followed.near.clear();
        followed.characters.clear();
        if !shadows.0.bodies.is_empty() {
            *shadows = BodyShadows::default();
        }
        return;
    }
    if near != followed.near || near.iter().any(|entity| changed.contains(*entity)) {
        followed.characters = characters(&near, |entity| skins.get(entity).ok().map(|(_, skin, mesh, ..)| (skin, mesh)));
        followed.near = near;
    }

    for fit in followed.fits.values_mut() {
        if let Some((pending, owners)) = &mut fit.coming
            && let Some(limbs) = pending.poll()
        {
            let carried = limbs.unwrap_or_default().into_iter().map(|limb| {
                let (mesh, joint) = owners[limb.joint as usize];
                Carried { mesh, limb: Limb { joint, ..limb } }
            });
            fit.limbs = carried.collect();
            fit.coming = None;
        }
    }
    // One model at a time: the copy of its meshes is made in the frame. First those that have no
    // capsules yet: a mesh that changes all the time keeps nobody else waiting.
    let (known, fits) = (&followed.characters, &followed.fits);
    let new = known.iter().filter(|character| !fits.contains_key(&character.model));
    let old = known.iter().filter(|character| fits.get(&character.model).is_some_and(|fit| fit.old));
    if fits.values().all(|fit| fit.coming.is_none())
        && let Some(binds) = &binds
        && let Some((model, coming)) =
            new.chain(old).find_map(|character| Some((character.model.clone(), start_fit(character, &skins, &parents, &meshes, binds)?)))
    {
        let fit = followed.fits.entry(model).or_default();
        if coming.is_none() {
            fit.limbs.clear();
        }
        (fit.coming, fit.old) = (coming, false);
    }

    let mut posed = Posed::default();
    let mut found: Vec<(f32, Body)> = Vec::new();
    for character in &followed.characters {
        let Some(Fit { limbs, .. }) = followed.fits.get(&character.model) else { continue };
        let first = posed.capsules.len();
        posed.capsules.extend(limbs.iter().filter_map(|Carried { mesh, limb }| {
            let (_, skin, ..) = skins.get(*character.meshes.get(*mesh)?).ok()?;
            let place = places.get(*skin.joints.get(limb.joint as usize)?).ok()?.affine();
            let capsule = Capsule {
                a: place.transform_point3(limb.capsule.a),
                b: place.transform_point3(limb.capsule.b),
                radius: limb.capsule.radius * place.matrix3.determinant().abs().cbrt(),
            };
            (capsule.a.is_finite() && capsule.b.is_finite() && capsule.radius.is_finite() && capsule.radius > 1e-4).then_some(capsule)
        }));
        let capsules = first..posed.capsules.len();
        if capsules.is_empty() {
            continue;
        }
        let whole = Whole::of(&posed.capsules[capsules.clone()]);
        let layers = character
            .meshes
            .iter()
            .filter_map(|mesh| skins.get(*mesh).ok())
            .map(|(.., layers)| layers.cloned().unwrap_or_default())
            .reduce(|all, layers| all.union(&layers))
            .unwrap_or_default();
        found.push((to_an_eye(whole.center(), &layers), Body { whole, capsules, layers, strength }));
    }
    if found.len() > MOST_BODIES && !std::mem::replace(&mut followed.said_too_many, true) {
        info!("Patina: {} characters within {FARTHEST_BODY} m of the camera, only the nearest {MOST_BODIES} have a shadow in the indirect light", found.len());
    }
    posed.bodies = nearest(found);
    *shadows = BodyShadows(Arc::new(posed));
}

/// The nearest bodies, those at the edge of what there is room for with less of their shadow:
/// none appears all at once.
fn nearest(mut found: Vec<(f32, Body)>) -> Vec<Body> {
    found.sort_by(|a, b| a.0.total_cmp(&b.0));
    let farthest = found.get(MOST_BODIES).map_or(FARTHEST_BODY, |(distance, _)| distance.min(FARTHEST_BODY));
    found.truncate(MOST_BODIES);
    let fade = |distance: f32| ((1.0 - distance / farthest.max(1e-3)) * 5.0).clamp(0.0, 1.0);
    found
        .into_iter()
        .map(|(distance, body)| Body { strength: body.strength * fade(distance), ..body })
        .filter(|body| body.strength > 0.0)
        .collect()
}

/// Puts together the meshes whose skins share a joint.
fn characters<'a>(near: &[Entity], skin_of: impl Fn(Entity) -> Option<(&'a SkinnedMesh, &'a Mesh3d)>) -> Vec<Character> {
    let parts: Vec<(Entity, &SkinnedMesh, &Mesh3d)> = near.iter().filter_map(|entity| skin_of(*entity).map(|(skin, mesh)| (*entity, skin, mesh))).collect();
    let mut same: Vec<usize> = (0..parts.len()).collect();
    fn first(same: &mut [usize], mut at: usize) -> usize {
        while same[at] != at {
            same[at] = same[same[at]];
            at = same[at];
        }
        at
    }
    let mut owners: HashMap<Entity, usize> = HashMap::default();
    for (index, (_, skin, _)) in parts.iter().enumerate() {
        for joint in &skin.joints {
            let owner = *owners.entry(*joint).or_insert(index);
            let (a, b) = (first(&mut same, owner), first(&mut same, index));
            same[a.max(b)] = a.min(b);
        }
    }
    let mut groups: Vec<Vec<usize>> = vec![Vec::new(); parts.len()];
    for index in 0..parts.len() {
        groups[first(&mut same, index)].push(index);
    }
    groups
        .into_iter()
        .filter(|group| !group.is_empty())
        .map(|mut group| {
            let id = |index: &usize| (parts[*index].2.id(), parts[*index].1.inverse_bindposes.id());
            group.sort_by_key(|index| (id(index), parts[*index].0));
            Character { model: group.iter().map(id).collect(), meshes: group.iter().map(|index| parts[*index].0).collect() }
        })
        .collect()
}

/// Begins to fit the capsules of a character. `None` while its meshes are on their way, nothing
/// inside when there is nothing to fit.
fn start_fit(
    character: &Character,
    skins: &Query<SkinOf, HasSkin>,
    parents: &Query<&ChildOf>,
    meshes: &Assets<Mesh>,
    binds: &Assets<SkinnedMeshInverseBindposes>,
) -> Option<Option<Coming>> {
    // The joints of the character, each with a mesh that has it and its number there.
    let mut joints: Vec<Entity> = Vec::new();
    let mut owners: Vec<(usize, u32)> = Vec::new();
    let mut known: HashMap<Entity, u32> = HashMap::default();
    let mut pieces = Vec::new();
    for (index, entity) in character.meshes.iter().enumerate() {
        let (_, skin, mesh, ..) = skins.get(*entity).ok()?;
        let (mesh, binds) = (meshes.get(&mesh.0)?, binds.get(&skin.inverse_bindposes)?);
        let skeleton = skin.joints.iter().enumerate().map(|(number, joint)| {
            *known.entry(*joint).or_insert_with(|| {
                joints.push(*joint);
                owners.push((index, number as u32));
                joints.len() as u32 - 1
            })
        });
        let skeleton = skeleton.collect();
        // One that is not in memory, or is not made of triangles, leaves the others.
        pieces.extend(piece_of(mesh, binds, skeleton));
    }
    if pieces.is_empty() {
        debug!("Patina: a mesh with a skin has no shadow in the indirect light, its vertices are not in memory");
        return Some(None);
    }
    let above = joints.iter().map(|joint| parents.iter_ancestors(*joint).find_map(|parent| known.get(&parent).copied())).collect::<Vec<_>>();
    match background::spawn("patina-bodies", move || capsules::fit(&pieces, &above, MOST_CAPSULES)) {
        Ok(pending) => Some(Some((pending, owners))),
        Err(error) => {
            warn!("Patina: no thread for the shadow of a character: {error}");
            Some(None)
        }
    }
}

fn piece_of(mesh: &Mesh, binds: &[Mat4], skeleton: Vec<u32>) -> Option<Piece> {
    if !mesh.asset_usage.contains(RenderAssetUsages::MAIN_WORLD) || mesh.primitive_topology() != PrimitiveTopology::TriangleList {
        return None;
    }
    let Some(VertexAttributeValues::Float32x3(positions)) = mesh.attribute(Mesh::ATTRIBUTE_POSITION) else { return None };
    let joints = match mesh.attribute(Mesh::ATTRIBUTE_JOINT_INDEX)? {
        VertexAttributeValues::Uint16x4(joints) => joints.clone(),
        VertexAttributeValues::Uint8x4(joints) => joints.iter().map(|joints| joints.map(u16::from)).collect(),
        _ => return None,
    };
    let weights = match mesh.attribute(Mesh::ATTRIBUTE_JOINT_WEIGHT)? {
        VertexAttributeValues::Float32x4(weights) => weights.clone(),
        VertexAttributeValues::Unorm8x4(weights) => weights.iter().map(|weights| weights.map(|weight| f32::from(weight) / 255.0)).collect(),
        VertexAttributeValues::Unorm16x4(weights) => weights.iter().map(|weights| weights.map(|weight| f32::from(weight) / 65535.0)).collect(),
        _ => return None,
    };
    let triangles = match mesh.indices() {
        Some(Indices::U32(indices)) => indices.clone(),
        Some(Indices::U16(indices)) => indices.iter().map(|index| u32::from(*index)).collect(),
        None => (0..positions.len() as u32).collect(),
    };
    Some(Piece { positions: positions.iter().map(|p| Vec3::from_array(*p)).collect(), joints, weights, triangles, inverse_binds: binds.to_vec(), skeleton })
}

/// `BodyShadowParams` in `body_shadows.wesl`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuParams {
    counts: [u32; 4],
    values: [f32; 4],
}

/// `Body` in `body_shadows.wesl`.
#[repr(C)]
#[derive(Clone, Copy, Default, Pod, Zeroable)]
struct GpuBody {
    a: [f32; 3],
    around: f32,
    b: [f32; 3],
    thick: f32,
    first: u32,
    end: u32,
    start: f32,
    reach: f32,
    strength: f32,
    unused: [f32; 3],
}

/// `Capsule` in `body_shadows.wesl`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuCapsule {
    a: [f32; 3],
    radius: f32,
    b: [f32; 3],
    unused: f32,
}

/// The bodies whose shadow a view can show, as its shader reads them.
fn bodies_of_view(posed: &Posed, layers: &RenderLayers, frustum: &Frustum) -> Option<(u32, Vec<u8>)> {
    let mut bodies: Vec<GpuBody> = Vec::new();
    let mut capsules: Vec<GpuCapsule> = Vec::new();
    for body in &posed.bodies {
        let (whole, around) = (&body.whole, &body.whole.around);
        let reached = Sphere { center: whole.center().into(), radius: whole.radius() + whole.reach() };
        if !body.layers.intersects(layers) || !frustum.intersects_sphere(&reached, false) || bodies.len() == MOST_BODIES {
            continue;
        }
        let first = capsules.len() as u32;
        capsules.extend(posed.capsules[body.capsules.clone()].iter().map(|capsule| GpuCapsule {
            a: capsule.a.into(),
            radius: capsule.radius,
            b: capsule.b.into(),
            unused: 0.0,
        }));
        bodies.push(GpuBody {
            a: around.a.into(),
            around: around.radius,
            b: around.b.into(),
            thick: whole.thick,
            first,
            end: capsules.len() as u32,
            start: whole.start,
            reach: whole.reach(),
            strength: body.strength,
            unused: [0.0; 3],
        });
    }
    let count = bodies.len() as u32;
    bodies.resize(MOST_BODIES, GpuBody::default());
    (count > 0).then(|| (count, [bytemuck::cast_slice::<_, u8>(&bodies), bytemuck::cast_slice(&capsules)].concat()))
}

/// The shadows of a view; it has them from the first time that a character is near.
#[derive(Component)]
pub(crate) struct ViewBodyShadows {
    size: UVec2,
    probes: UVec2,
    /// Per pixel, how much of the indirect light gets past the bodies.
    open: (Texture, TextureView),
    /// Per screen probe, where its light mostly comes from: this frame's and that before.
    light: [(Texture, TextureView); 2],
    /// The frame of the gather `light` was last written in.
    lit: AtomicU32,
    /// How many bodies there are in this frame, and the bodies.
    bodies: Option<(u32, Buffer)>,
    /// `open` is of this frame.
    drawn: AtomicBool,
}

impl ViewBodyShadows {
    fn new(device: &RenderDevice, size: UVec2, probes: UVec2) -> Self {
        Self {
            size,
            probes,
            open: storage_texture_with(device, "patina_body_shadows", size, TextureFormat::R32Float),
            light: ["patina_body_light_a", "patina_body_light_b"].map(|label| storage_texture(device, label, probes)),
            lit: AtomicU32::new(0),
            bodies: None,
            drawn: AtomicBool::new(false),
        }
    }

    /// What the composite reads, if a character is near.
    pub(super) fn drawn(&self) -> Option<&TextureView> {
        self.drawn.load(Ordering::Relaxed).then_some(&self.open.1)
    }
}

#[allow(clippy::type_complexity)]
fn prepare_body_shadows(
    mut commands: Commands,
    device: Res<RenderDevice>,
    shadows: Option<Res<BodyShadows>>,
    mut views: Query<(Entity, &ExtractedView, &ExtractedCamera, Option<&RenderLayers>, Option<&mut ViewBodyShadows>), With<Patina>>,
    left: Query<Entity, (With<ViewBodyShadows>, Without<Patina>)>,
) {
    for entity in &left {
        commands.entity(entity).remove::<ViewBodyShadows>();
    }
    let Some(shadows) = shadows else { return };
    for (entity, view, camera, layers, existing) in &mut views {
        let wanted = (!shadows.0.bodies.is_empty()).then(|| {
            let clip_from_world = view.clip_from_world.unwrap_or_else(|| view.clip_from_view * view.world_from_view.to_matrix().inverse());
            let frustum = Frustum(ViewFrustum::from_clip_from_world(&clip_from_world));
            bodies_of_view(&shadows.0, layers.unwrap_or_default(), &frustum)
        });
        let bodies = wanted.flatten().map(|(count, contents)| {
            let buffer = device.create_buffer_with_data(&BufferInitDescriptor { label: Some("patina_bodies"), contents: &contents, usage: BufferUsages::STORAGE });
            (count, buffer)
        });
        let size = camera.physical_viewport_size.unwrap_or_default();
        match existing {
            Some(mut existing) if existing.size == size || bodies.is_none() => {
                existing.bodies = bodies;
                existing.drawn.store(false, Ordering::Relaxed);
            }
            _ if bodies.is_some() && size.min_element() > 0 => {
                let mut new = ViewBodyShadows::new(&device, size, GatherTextures::probes_of(size));
                new.bodies = bodies;
                commands.entity(entity).insert(new);
            }
            _ => {}
        }
    }
}

#[derive(Resource)]
pub(crate) struct BodyShadowPipelines {
    layouts: [BindGroupLayoutDescriptor; 2],
    light: CachedComputePipelineId,
    shade: CachedComputePipelineId,
}

fn init_pipelines(mut commands: Commands, asset_server: Res<AssetServer>, pipeline_cache: Res<PipelineCache>) {
    let unfiltered = || texture_2d(TextureSampleType::Float { filterable: false });
    let light_layout = BindGroupLayoutDescriptor::new(
        "patina_body_light",
        &BindGroupLayoutEntries::with_indices(
            ShaderStages::COMPUTE,
            (
                (1, uniform_buffer_sized(false, None)),
                (2, texture_depth_2d()),
                (4, unfiltered()),
                (5, unfiltered()),
                (6, storage_buffer_read_only_sized(false, None)),
                (7, storage_buffer_read_only_sized(false, None)),
                (8, texture_storage_2d(TextureFormat::Rgba16Float, StorageTextureAccess::WriteOnly)),
            ),
        ),
    );
    let shade_layout = BindGroupLayoutDescriptor::new(
        "patina_body_shadows",
        &BindGroupLayoutEntries::with_indices(
            ShaderStages::COMPUTE,
            (
                (0, uniform_buffer::<ViewUniform>(true)),
                (1, uniform_buffer_sized(false, None)),
                (2, texture_depth_2d()),
                (3, texture_2d(TextureSampleType::Uint)),
                (4, unfiltered()),
                (9, storage_buffer_read_only_sized(false, None)),
                (10, texture_storage_2d(TextureFormat::R32Float, StorageTextureAccess::WriteOnly)),
            ),
        ),
    );
    let shader = load_embedded_asset!(asset_server.as_ref(), "shaders/body_shadows.wesl");
    let pipeline = |label: &'static str, entry: &'static str, layout: &BindGroupLayoutDescriptor| {
        pipeline_cache.queue_compute_pipeline(ComputePipelineDescriptor {
            label: Some(label.into()),
            layout: vec![layout.clone()],
            shader: shader.clone(),
            entry_point: Some(entry.into()),
            // `shade` only raises the depths and the bits of its tile: they must begin at zero,
            // and without this they begin with what the group before left there.
            zero_initialize_workgroup_memory: true,
            ..default()
        })
    };
    commands.insert_resource(BodyShadowPipelines {
        light: pipeline("patina_body_light", "light", &light_layout),
        shade: pipeline("patina_body_shadows", "shade", &shade_layout),
        layouts: [light_layout, shade_layout],
    });
}

/// How much of the indirect light gets past the characters, where there are any.
pub(crate) fn patina_body_shadows(
    view: ViewQuery<(&ViewPrepassTextures, &ViewUniformOffset, &GatherTextures, &ViewBodyShadows)>,
    pipelines: Option<Res<BodyShadowPipelines>>,
    pipeline_cache: Res<PipelineCache>,
    view_uniforms: Res<ViewUniforms>,
    mut ctx: RenderContext,
) {
    let (prepass, view_offset, gather, shadows) = view.into_inner();
    let (Some((count, bodies)), Some(pipelines)) = (&shadows.bodies, pipelines) else { return };
    let (Some(light), Some(shade)) = (pipeline_cache.get_compute_pipeline(pipelines.light), pipeline_cache.get_compute_pipeline(pipelines.shade)) else {
        return;
    };
    let (Some(view_binding), Some(depth), Some(gbuffer), Some(motion)) =
        (view_uniforms.uniforms.binding(), prepass.depth_only_view(), prepass.deferred_view(), prepass.motion_vectors_view())
    else {
        return;
    };
    // (Low quality has no screen probes: the light is as even as it can be.)
    let probes = gather.light_of_probes().filter(|_| gather.probes() == shadows.probes);
    let frame = gather.frame();
    let follows = probes.is_some() && shadows.lit.load(Ordering::Relaxed).wrapping_add(1) == frame;
    let (before, now) = (&shadows.light[frame as usize % 2].1, &shadows.light[(frame as usize + 1) % 2].1);
    let params = GpuParams { counts: [*count, probes.is_some() as u32, follows as u32, 0], values: [ON_ITSELF, 0.0, 0.0, 0.0] };
    let device = ctx.render_device().clone();
    let params_buffer = device.create_buffer_with_data(&BufferInitDescriptor {
        label: Some("patina_body_shadow_params"),
        contents: bytemuck::bytes_of(&params),
        usage: BufferUsages::UNIFORM,
    });
    let light_group = probes.map(|probe_sh| {
        device.create_bind_group(
            "patina_body_light",
            &pipeline_cache.get_bind_group_layout(&pipelines.layouts[0]),
            &BindGroupEntries::with_indices((
                (1, params_buffer.as_entire_binding()),
                (2, depth),
                (4, before),
                (5, motion),
                (6, gather.probe_buffer().as_entire_binding()),
                (7, probe_sh.as_entire_binding()),
                (8, now),
            )),
        )
    });
    let shade_group = device.create_bind_group(
        "patina_body_shadows",
        &pipeline_cache.get_bind_group_layout(&pipelines.layouts[1]),
        &BindGroupEntries::with_indices((
            (0, view_binding),
            (1, params_buffer.as_entire_binding()),
            (2, depth),
            (3, gbuffer),
            (4, now),
            (9, bodies.as_entire_binding()),
            (10, &shadows.open.1),
        )),
    );
    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let mut pass = ctx
        .command_encoder()
        .begin_compute_pass(&ComputePassDescriptor { label: Some("patina_body_shadows"), timestamp_writes: None });
    let span = diagnostics.pass_span(&mut pass, "patina_body_shadows");
    if let Some(light_group) = &light_group {
        pass.set_pipeline(light);
        pass.set_bind_group(0, light_group, &[]);
        pass.dispatch_workgroups(shadows.probes.x.div_ceil(8), shadows.probes.y.div_ceil(8), 1);
        shadows.lit.store(frame, Ordering::Relaxed);
    }
    pass.set_pipeline(shade);
    pass.set_bind_group(0, &shade_group, &[view_offset.offset]);
    pass.dispatch_workgroups(shadows.size.x.div_ceil(8), shadows.size.y.div_ceil(8), 1);
    span.end(&mut pass);
    shadows.drawn.store(true, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::camera::{CameraProjection, PerspectiveProjection};

    #[test]
    fn systems_have_no_access_conflicts() {
        IntoSystem::into_system(pose_bodies).initialize(&mut World::new());
        IntoSystem::into_system(prepare_body_shadows).initialize(&mut World::new());
        IntoSystem::into_system(init_pipelines).initialize(&mut World::new());
        IntoSystem::into_system(patina_body_shadows).initialize(&mut World::new());
    }

    /// What the shaders take from Bevy, enough to check them without a GPU.
    const FROM_BEVY: &str = "
        struct View {
            clip_from_world: mat4x4<f32>, world_from_clip: mat4x4<f32>, clip_from_view: mat4x4<f32>, world_position: vec3<f32>, exposure: f32,
        }
        fn ssao_multibounce(visibility: f32, base_color: vec3<f32>) -> vec3<f32> { return base_color * visibility; }
    ";

    #[test]
    fn the_shaders_are_valid() {
        for source in [include_str!("shaders/body_shadows.wesl"), include_str!("shaders/composite.wesl")] {
            wgsl_parse::parse_str(source).unwrap_or_else(|error| panic!("{error}"));
            let body: String = source.lines().filter(|line| !line.starts_with("import ")).flat_map(|line| [line, "\n"]).collect();
            let source = format!("{FROM_BEVY}{body}");
            let module = naga::front::wgsl::parse_str(&source).unwrap_or_else(|error| panic!("{}", error.emit_to_string(&source)));
            naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::all())
                .validate(&module)
                .unwrap_or_else(|error| panic!("{}", error.emit_to_string(&source)));
        }
    }

    #[test]
    fn the_shader_and_the_code_agree() {
        let shader = include_str!("shaders/body_shadows.wesl");
        assert!(shader.contains(&format!("const MOST_BODIES: u32 = {MOST_BODIES}u;")));
        assert!(shader.contains(&format!("const TILE: u32 = {}u;", super::super::gather::PROBE_TILE)));
        assert_eq!((size_of::<GpuBody>(), size_of::<GpuCapsule>(), size_of::<GpuParams>()), (64, 32, 32));
    }

    fn body(distance: f32) -> (f32, Body) {
        let capsule = Capsule { a: Vec3::X * distance, b: Vec3::new(distance, 0.0, 1.5), radius: 0.2 };
        (distance, Body { whole: Whole::of(&[capsule]), capsules: 0..1, layers: RenderLayers::default(), strength: 1.0 })
    }

    #[test]
    fn the_nearest_bodies_stay_and_the_last_ones_fade() {
        let few = nearest([30.0, 5.0, 39.0, 45.0].map(body).into());
        assert_eq!(few.iter().map(|body| body.strength).collect::<Vec<_>>()[..2], [1.0, 1.0]);
        assert!(few.len() == 3 && few[2].strength < 0.2, "the one beyond the last metre has none");
        // A crowd: what is left out is where the others have faded out.
        let crowd = nearest((0..100).map(|index| body(0.2 * index as f32)).collect());
        assert!(crowd.len() <= MOST_BODIES && crowd[0].strength == 1.0);
        assert!(crowd.last().unwrap().strength < 0.1);
    }

    #[test]
    fn a_view_has_only_the_bodies_it_can_show() {
        let capsule = Capsule { a: Vec3::ZERO, b: Vec3::Z * 1.5, radius: 0.2 };
        let at = |place: Vec3| Capsule { a: capsule.a + place, b: capsule.b + place, ..capsule };
        let capsules = vec![at(Vec3::X * 10.0), at(Vec3::X * -30.0), at(Vec3::X * 12.0)];
        let bodies = capsules.iter().enumerate().map(|(index, capsule)| Body {
            whole: Whole::of(&[*capsule]),
            capsules: index..index + 1,
            layers: if index == 2 { RenderLayers::layer(5) } else { RenderLayers::default() },
            strength: 1.0,
        });
        let posed = Posed { bodies: bodies.collect(), capsules };
        let eye = Transform::from_xyz(0.0, 0.0, 1.0).looking_at(Vec3::new(10.0, 0.0, 1.0), crate::axes::UP);
        let clip_from_world = PerspectiveProjection::default().get_clip_from_view() * eye.to_matrix().inverse();
        let frustum = Frustum(ViewFrustum::from_clip_from_world(&clip_from_world));
        // Not the one behind, nor that of another camera.
        let (count, bytes) = bodies_of_view(&posed, &RenderLayers::default(), &frustum).unwrap();
        assert_eq!((count, bytes.len()), (1, MOST_BODIES * 64 + 32));
        assert_eq!(bodies_of_view(&posed, &RenderLayers::layer(5), &frustum).unwrap().0, 1);
        assert!(bodies_of_view(&posed, &RenderLayers::layer(7), &frustum).is_none());
    }

    /// A post with two joints, one above the other, and four floors.
    fn post(floor: f32) -> Mesh {
        let (mut positions, mut joints, mut indices) = (Vec::new(), Vec::new(), Vec::new());
        for level in 0..5u32 {
            for corner in [[-0.1, -0.1], [0.1, -0.1], [0.1, 0.1], [-0.1, 0.1f32]] {
                positions.push([corner[0], corner[1], floor * level as f32]);
                joints.push([u16::from(level > 2), 0, 0, 0]);
            }
        }
        for level in 0..4 {
            for side in 0..4 {
                let (a, b) = (4 * level + side, 4 * level + (side + 1) % 4);
                indices.extend([a, b, a + 4, a + 4, b, b + 4]);
            }
        }
        let weights = vec![[1.0f32, 0.0, 0.0, 0.0]; positions.len()];
        Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::default())
            .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
            .with_inserted_attribute(Mesh::ATTRIBUTE_JOINT_INDEX, VertexAttributeValues::Uint16x4(joints))
            .with_inserted_attribute(Mesh::ATTRIBUTE_JOINT_WEIGHT, weights)
            .with_inserted_indices(Indices::U32(indices))
    }

    /// The whole way in the main world, on what happens to the characters of a game.
    #[test]
    fn the_capsules_follow_the_joints() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<Mesh>()
            .init_asset::<StandardMaterial>()
            .init_asset::<SkinnedMeshInverseBindposes>()
            .init_resource::<PatinaSettings>()
            .init_resource::<BodyShadows>()
            .add_systems(PostUpdate, pose_bodies);
        let mesh = app.world_mut().resource_mut::<Assets<Mesh>>().add(post(0.4));
        let binds = vec![Mat4::IDENTITY, Mat4::from_translation(Vec3::Z * -1.0)];
        let binds = app.world_mut().resource_mut::<Assets<SkinnedMeshInverseBindposes>>().add(SkinnedMeshInverseBindposes::from(binds));
        let binds_id = binds.id();
        app.world_mut().spawn((Camera::default(), Patina::default(), GlobalTransform::IDENTITY));
        let lower = app.world_mut().spawn(GlobalTransform::from_xyz(5.0, 0.0, 0.0)).id();
        let upper = app.world_mut().spawn((GlobalTransform::from_xyz(5.0, 0.0, 1.0), ChildOf(lower))).id();
        let skin = SkinnedMesh { inverse_bindposes: binds, joints: vec![lower, upper] };
        let part = || (Mesh3d(mesh.clone()), skin.clone(), GlobalTransform::from_xyz(900.0, 0.0, 0.0), InheritedVisibility::VISIBLE);
        // Two meshes on the same joints are one body, wherever their own place is.
        let parts = [app.world_mut().spawn(part()).id(), app.world_mut().spawn(part()).id()];
        let seen = |app: &App| {
            let posed = &app.world().resource::<BodyShadows>().0;
            (posed.bodies.len(), posed.capsules.iter().map(|capsule| capsule.a.max(capsule.b)).reduce(Vec3::max).unwrap_or_default())
        };
        let mut tries = 0;
        while seen(&app).0 == 0 {
            app.update();
            std::thread::sleep(std::time::Duration::from_millis(5));
            tries += 1;
            assert!(tries < 4000, "the capsules were never fitted");
        }
        let (bodies, top) = seen(&app);
        assert_eq!(bodies, 1);
        assert!((top.x - 5.0).abs() < 0.1 && (1.3..1.6).contains(&top.z), "{top}");
        // The joints move, and so do they: the whole thing twice as large, three metres aside.
        for (joint, z) in [(lower, 0.0), (upper, 2.0)] {
            *app.world_mut().get_mut::<GlobalTransform>(joint).unwrap() = Transform::from_xyz(5.0, 3.0, z).with_scale(Vec3::splat(2.0)).into();
        }
        app.update();
        let (_, top) = seen(&app);
        assert!((top.y - 3.0).abs() < 0.2 && (2.6..3.2).contains(&top.z), "{top}");
        // Nobody to see it: hidden, without a shadow of its own, far away, turned off.
        let bodies = |app: &mut App| {
            app.update();
            seen(app).0
        };
        *app.world_mut().get_mut::<InheritedVisibility>(parts[0]).unwrap() = InheritedVisibility::HIDDEN;
        app.world_mut().entity_mut(parts[1]).insert(NotShadowCaster);
        assert_eq!(bodies(&mut app), 0);
        app.world_mut().entity_mut(parts[1]).remove::<NotShadowCaster>();
        *app.world_mut().get_mut::<InheritedVisibility>(parts[0]).unwrap() = InheritedVisibility::VISIBLE;
        assert_eq!(bodies(&mut app), 1, "the model is known already");
        app.world_mut().resource_mut::<PatinaSettings>().character_shadows = 0.0;
        assert_eq!(bodies(&mut app), 0);
        app.world_mut().resource_mut::<PatinaSettings>().character_shadows = 1.0;
        *app.world_mut().get_mut::<GlobalTransform>(lower).unwrap() = GlobalTransform::from_xyz(500.0, 0.0, 0.0);
        assert_eq!(bodies(&mut app), 0);

        // The model is imported again, under the same ids: first its mesh is twice as tall, then
        // its joints take hold of it a metre higher. It has a shadow all the time.
        *app.world_mut().get_mut::<GlobalTransform>(lower).unwrap() = GlobalTransform::from_xyz(5.0, 0.0, 0.0);
        *app.world_mut().get_mut::<GlobalTransform>(upper).unwrap() = GlobalTransform::from_xyz(5.0, 0.0, 1.0);
        let top_becomes = |app: &mut App, wanted: std::ops::Range<f32>| {
            for _ in 0..4000 {
                assert_eq!(bodies(app), 1);
                if wanted.contains(&seen(app).1.z) {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            panic!("the capsules are still those of the old model: {}", seen(app).1);
        };
        top_becomes(&mut app, 1.3..1.6);
        app.world_mut().resource_mut::<Assets<Mesh>>().insert(mesh.id(), post(0.8)).unwrap();
        top_becomes(&mut app, 2.8..3.2);
        let higher = vec![Mat4::from_translation(Vec3::Z * -1.0), Mat4::from_translation(Vec3::Z * -2.0)];
        app.world_mut().resource_mut::<Assets<SkinnedMeshInverseBindposes>>().insert(binds_id, higher.into()).unwrap();
        top_becomes(&mut app, 1.7..2.3);
    }
}
