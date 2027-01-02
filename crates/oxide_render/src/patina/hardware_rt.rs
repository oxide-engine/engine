//! Hardware ray tracing (F7, ch. 05 §5.6 and R01-04).
//!
//! Patina uses the Solari scene (`bevy_solari::scene::RaytracingScenePlugin`:
//! BLAS, TLAS, bindless buffers) and traverses it with ray queries instead of the
//! distance fields. The light of the hits stays that of the surface cache.
//!
//! - **One decision for the whole view** (R01-04): hardware if
//!   `PatinaSettings::hardware_ray_tracing` is on, the GPU has the ray query
//!   features and all the meshes of the scene have their ray tracing copy.
//! - **RT copies of the meshes**: Solari wants exactly position, normal, UV and
//!   tangent with 32-bit indices. Patina makes a copy of them (only the
//!   positions matter) and puts it in a child of the entity, with `RaytracingMesh3d` and a
//!   single neutral material: the light of the hits comes from the surface cache, so
//!   Solari needs neither the textures nor the emissive meshes as lights (with the 10k
//!   candles of Sponza the frame froze).
//! - A mesh with a skin has no copy, which would be in its pose at rest: see
//!   [`super::scene::KeepsItsShape`].
//! - Solari does not look at visibility: the child has the `RaytracingMesh3d` only
//!   while the entity is visible, as for the distance fields.
//! - `rt_compare` traces the left half with the distance fields and the right with
//!   the ray queries, in the same frame.
//! - No hit lighting: wgpu has no ray generation pipelines; the world cache
//!   (off by default in the specification) is not there.

use bevy::asset::RenderAssetUsages;
use bevy::mesh::skinning::SkinnedMesh;
use bevy::mesh::{Indices, PrimitiveTopology, VertexAttributeValues};
use bevy::platform::collections::HashMap;
use bevy::ecs::schedule::ScheduleConfigs;
use bevy::ecs::system::ScheduleSystem;
use bevy::prelude::*;
use bevy::render::extract_resource::{ExtractResource, ExtractResourcePlugin};
use bevy::render::renderer::RenderDevice;
use bevy::render::{RenderApp, init_gpu_resource};
use bevy::solari::scene::{RaytracingMesh3d, RaytracingSceneBindings, RaytracingScenePlugin};
use bevy::solari::SolariPlugins;
use oxide_protocol::visualization::Visualization;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

use super::facet_fallback::FacetFallbackMeshes;
use super::scene::KeepsItsShape;
use super::settings::PatinaSettings;
use super::surface_cache::{PatinaCardProxy, PatinaInternal};
use crate::facet::FacetMesh3d;
use crate::visualize::ActiveVisualization;

/// Vertices converted per frame: the copy is a memcpy, but Sponza has millions.
const VERTICES_PER_FRAME: usize = 4_000_000;
/// Bytes per vertex in a Solari RT copy: position (12) + normal (12) + UV (8) + tangent (16).
const RT_VERTEX_BYTES: u64 = 48;

/// The state of hardware ray tracing, from the main world to the render world.
#[derive(Resource, Clone, Default, Debug, ExtractResource)]
#[extract_app(RenderApp)]
pub struct HardwareRtStatus {
    /// The GPU has the Solari features (ray query and binding array).
    pub supported: bool,
    /// Someone asks for it: the setting, an Ultra camera or the `rt_compare` visualizer.
    pub wanted: bool,
    /// At least one Patina camera is Ultra.
    pub ultra: bool,
    /// Entities with an RT copy.
    pub meshes: u32,
    /// Entities still waiting for the copy (mesh not loaded or frame budget).
    pub pending: u32,
    /// Approximate GPU memory (bytes) held by the unique RT mesh copies (vertices + indices).
    pub vram_bytes: u64,
}

impl HardwareRtStatus {
    /// 0: distance fields; 1: hardware ray tracing; 2: right half (`rt_compare`).
    ///
    /// One missing or streaming mesh (`pending > 0`) must not send the whole view
    /// back to SDF as long as at least one mesh is already in the TLAS.
    pub fn mode(&self, settings: Option<&PatinaSettings>, active: Option<Visualization>) -> u32 {
        if !self.supported || self.meshes == 0 {
            return 0;
        }
        if active == Some(Visualization::RtCompare) {
            2
        } else if self.ultra || settings.is_some_and(|s| s.hardware_ray_tracing) {
            1
        } else {
            0
        }
    }
}

/// What the last view lit by Patina traced with, told by the render world.
#[derive(Resource, Clone, Default, ExtractResource)]
#[extract_app(RenderApp)]
pub struct HardwareRtInUse(Arc<AtomicU8>);

impl HardwareRtInUse {
    const DISTANCE_FIELDS: u8 = 1;
    const HARDWARE: u8 = 2;

    /// The render world drew a view: with hardware rays or with the distance fields.
    pub(super) fn drew(&self, hardware: bool) {
        self.0.store(if hardware { Self::HARDWARE } else { Self::DISTANCE_FIELDS }, Ordering::Relaxed);
    }

    /// A view was drawn with the distance fields.
    pub fn is_off(&self) -> bool {
        self.0.load(Ordering::Relaxed) == Self::DISTANCE_FIELDS
    }
}

/// Seconds that hardware rays may take to start (their shaders are compiled, the
/// meshes copied) before the log says that they did not.
const START_WITHIN: f32 = 20.0;

/// Orders a start-up system after the resources of the ray tracing scene. Bevy makes them
/// in `RenderStartup` too, in no order: who looks for them earlier does not find them, and
/// stays without hardware rays until the game is started again (#191).
pub(super) fn after_the_scene<M>(system: impl IntoScheduleConfigs<ScheduleSystem, M>) -> ScheduleConfigs<ScheduleSystem> {
    system.after(init_gpu_resource::<RaytracingSceneBindings>)
}

/// Hardware rays asked for and not in use: the log says it once, with the reason.
fn say_when_rays_stay_off(
    time: Res<Time<Real>>,
    settings: Res<PatinaSettings>,
    status: Res<HardwareRtStatus>,
    in_use: Res<HardwareRtInUse>,
    mut off_for: Local<f32>,
    mut said: Local<bool>,
) {
    let asked = status.ultra || settings.hardware_ray_tracing;
    if !asked || !in_use.is_off() {
        (*off_for, *said) = (0.0, false);
        return;
    }
    // Nothing to trace yet, on a graphics card that could: it is not late.
    if *said || (status.supported && status.meshes == 0) {
        return;
    }
    *off_for += time.delta_secs();
    if !status.supported {
        info!("hardware ray tracing: this graphics card does not support it, global illumination uses the distance fields");
        *said = true;
    } else if *off_for > START_WITHIN {
        warn!("hardware ray tracing is on but did not start: global illumination still uses the distance fields");
        *said = true;
    }
}

/// The child with the RT copy of an entity.
#[derive(Component)]
struct PatinaRtProxy;

/// On the source entity: its RT child and the source mesh id it was built from.
#[derive(Component)]
struct HasRtProxy {
    proxy: Entity,
    source: AssetId<Mesh>,
}

/// The neutral material of all the RT children.
#[derive(Resource)]
struct RtMaterial(Handle<StandardMaterial>);

struct RtMeshCopy {
    handle: Handle<Mesh>,
    bytes: u64,
}

/// RT copies per source mesh (`None`: mesh that cannot be converted).
#[derive(Resource, Default)]
struct RtMeshCopies(HashMap<AssetId<Mesh>, Option<RtMeshCopy>>);

impl RtMeshCopies {
    fn total_bytes(&self) -> u64 {
        self.0.values().flatten().map(|copy| copy.bytes).sum()
    }
}

pub(super) fn build(app: &mut App) {
    bevy::shader::load_shader_library!(app, "shaders/hardware_rt.wesl");
    // Without a renderer (a server) there are no rays, and the plugin would not start.
    if app.get_sub_app(RenderApp).is_some() && !app.is_plugin_added::<RaytracingScenePlugin>() {
        app.add_plugins(RaytracingScenePlugin);
    }
    app.init_resource::<HardwareRtStatus>()
        .init_resource::<RtMeshCopies>()
        .init_resource::<HardwareRtInUse>()
        .add_plugins((ExtractResourcePlugin::<HardwareRtStatus>::default(), ExtractResourcePlugin::<HardwareRtInUse>::default()))
        .add_systems(Startup, |mut commands: Commands, mut materials: ResMut<Assets<StandardMaterial>>| {
            commands.insert_resource(RtMaterial(materials.add(StandardMaterial::default())));
        })
        .add_systems(PostUpdate, (sync_raytracing_meshes.after(TransformSystems::Propagate), say_when_rays_stay_off));
}

/// The copy of a mesh in the Solari format, or `None` if it is not a list of
/// triangles with CPU-readable positions.
fn raytracing_copy(mesh: &Mesh) -> Option<(Mesh, u64)> {
    if !mesh.asset_usage.contains(RenderAssetUsages::MAIN_WORLD)
        || mesh.primitive_topology() != PrimitiveTopology::TriangleList
    {
        return None;
    }
    let Some(VertexAttributeValues::Float32x3(positions)) = mesh.attribute(Mesh::ATTRIBUTE_POSITION) else {
        return None;
    };
    let count = positions.len();
    let normals = match mesh.attribute(Mesh::ATTRIBUTE_NORMAL) {
        Some(VertexAttributeValues::Float32x3(normals)) if normals.len() == count => normals.clone(),
        _ => vec![[0.0, 1.0, 0.0]; count],
    };
    let indices: Vec<u32> = match mesh.indices() {
        Some(Indices::U32(indices)) => indices.clone(),
        Some(Indices::U16(indices)) => indices.iter().map(|&i| i as u32).collect(),
        None => (0..count as u32).collect(),
    };
    if indices.len() < 3 {
        return None;
    }
    let bytes = count as u64 * RT_VERTEX_BYTES + indices.len() as u64 * 4;
    let mut copy = Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::RENDER_WORLD);
    copy.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions.clone());
    copy.insert_attribute(Mesh::ATTRIBUTE_NORMAL, normals);
    copy.insert_attribute(Mesh::ATTRIBUTE_UV_0, vec![[0.0f32, 0.0]; count]);
    copy.insert_attribute(Mesh::ATTRIBUTE_TANGENT, vec![[1.0f32, 0.0, 0.0, 1.0]; count]);
    copy.insert_indices(Indices::U32(indices));
    Some((copy, bytes))
}

/// The copy of `entity` in the scene of the rays. It is made after the places of the frame have
/// been worked out, so it says itself where it is: with the place of a new entity, the origin, it
/// stood for a frame in the middle of the world. What is there went black in the reflections each
/// time a tree came into the scene of the rays (#233).
fn rt_proxy(entity: Entity, at: &GlobalTransform, copy: Handle<Mesh>, material: &Handle<StandardMaterial>) -> impl Bundle {
    (
        Name::new("Patina RT Proxy"),
        PatinaRtProxy,
        PatinaInternal,
        RaytracingMesh3d(copy),
        MeshMaterial3d(material.clone()),
        Transform::IDENTITY,
        *at,
        Visibility::Inherited,
        ChildOf(entity),
    )
}

/// The copy of the mesh of `entity`, made now if the budget of the frame allows it. A mesh
/// that is not there yet, or that must wait for the next frame, is `pending`.
fn copy_of(
    id: AssetId<Mesh>,
    entity: Entity,
    copies: &mut RtMeshCopies,
    meshes: &mut Assets<Mesh>,
    budget: &mut usize,
    pending: &mut u32,
) -> Option<Handle<Mesh>> {
    if let Some(copy) = copies.0.get(&id) {
        return copy.as_ref().map(|copy| copy.handle.clone());
    }
    let Some(mesh) = meshes.get(id).filter(|_| *budget > 0) else {
        *pending += 1;
        return None;
    };
    // The data of the others went to the graphics card: they cost nothing, `raytracing_copy`
    // turns them down, and counting their vertices would be a panic (#209).
    if mesh.asset_usage.contains(RenderAssetUsages::MAIN_WORLD) {
        *budget = budget.saturating_sub(mesh.count_vertices());
    } else {
        warn_once!(
            "hardware ray tracing: rays do not see the mesh of entity {entity} ({id}), which is only on the graphics card: make it with RenderAssetUsages::default() instead of RENDER_WORLD"
        );
    }
    let built = raytracing_copy(mesh).map(|(copy, bytes)| RtMeshCopy { handle: meshes.add(copy), bytes });
    let handle = built.as_ref().map(|copy| copy.handle.clone());
    copies.0.insert(id, built);
    handle
}

#[allow(clippy::type_complexity, clippy::too_many_arguments)]
fn sync_raytracing_meshes(
    mut commands: Commands,
    settings: Res<PatinaSettings>,
    active: Res<ActiveVisualization>,
    device: Option<Res<RenderDevice>>,
    material: Option<Res<RtMaterial>>,
    fallbacks: Res<FacetFallbackMeshes>,
    facet_use: crate::facet::FacetUse,
    mut mesh_events: MessageReader<AssetEvent<Mesh>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut copies: ResMut<RtMeshCopies>,
    mut status: ResMut<HardwareRtStatus>,
    sources: Query<
        (Entity, super::sdf::MeshOf, Option<&FacetMesh3d>, &InheritedVisibility, &GlobalTransform, Option<&HasRtProxy>),
        (
            Or<(With<Mesh3d>, With<FacetMesh3d>)>,
            KeepsItsShape,
            Without<PatinaRtProxy>,
            Without<PatinaCardProxy>,
            Without<crate::settings::RenderInternal>,
        ),
    >,
    stale_holders: Query<(Entity, &HasRtProxy), Or<(With<SkinnedMesh>, (Without<Mesh3d>, Without<FacetMesh3d>))>>,
    proxies: Query<(Entity, Has<RaytracingMesh3d>), With<PatinaRtProxy>>,
    cameras: Query<&super::settings::Patina>,
    scene_materials: super::sdf::SceneMaterials,
) {
    for event in mesh_events.read() {
        if let AssetEvent::Removed { id } = event {
            copies.0.remove(id);
        }
    }
    let supported = device.is_some_and(|d| d.features().contains(SolariPlugins::required_wgpu_features()));
    let ultra = cameras.iter().any(|p| p.quality == super::settings::PatinaQuality::Ultra);
    let wanted = settings.hardware_ray_tracing || ultra || active.0 == Some(Visualization::RtCompare);
    status.ultra = ultra;
    status.supported = supported;
    status.wanted = wanted;
    let Some(material) = material else { return };
    if !supported || !wanted {
        // Off: the children disappear, the TLAS is emptied.
        for (proxy, _) in &proxies {
            commands.entity(proxy).try_despawn();
        }
        for (entity, .., proxy) in &sources {
            if proxy.is_some() {
                commands.entity(entity).try_remove::<HasRtProxy>();
            }
        }
        for (entity, _) in &stale_holders {
            commands.entity(entity).try_remove::<HasRtProxy>();
        }
        status.meshes = 0;
        status.pending = 0;
        status.vram_bytes = copies.total_bytes();
        return;
    }
    for (entity, has_proxy) in &stale_holders {
        commands.entity(has_proxy.proxy).try_despawn();
        commands.entity(entity).try_remove::<HasRtProxy>();
    }
    let mut budget = VERTICES_PER_FRAME;
    let mut pending = 0;
    let mut active_proxies = 0;
    for (entity, mesh3d, facet, visibility, at, has_proxy) in &sources {
        let source_id = super::sdf::lit_mesh(mesh3d)
            .filter(|m| !facet_use.will_replace(m))
            .map(|m| m.id())
            .or_else(|| facet.and_then(|f| fallbacks.mesh_id(f.asset.id(), f.mesh)));
        // Translucents are not in the GI scene (see `SceneMaterials`).
        let visible = visibility.get() && !scene_materials.is_translucent(entity);
        let Some(id) = source_id else {
            if let Some(has_proxy) = has_proxy {
                commands.entity(has_proxy.proxy).try_remove::<RaytracingMesh3d>();
            }
            if visible {
                pending += 1;
            }
            continue;
        };

        if let Some(has_proxy) = has_proxy {
            let Ok((_, traced)) = proxies.get(has_proxy.proxy) else {
                commands.entity(entity).try_remove::<HasRtProxy>();
                continue;
            };
            if has_proxy.source != id {
                if visible {
                    if let Some(copy) = copy_of(id, entity, &mut copies, &mut meshes, &mut budget, &mut pending) {
                        commands.entity(has_proxy.proxy).try_insert(RaytracingMesh3d(copy));
                        commands.entity(entity).try_insert(HasRtProxy { proxy: has_proxy.proxy, source: id });
                        active_proxies += 1;
                    } else if traced {
                        commands.entity(has_proxy.proxy).try_remove::<RaytracingMesh3d>();
                    }
                } else {
                    if traced {
                        commands.entity(has_proxy.proxy).try_remove::<RaytracingMesh3d>();
                    }
                    commands.entity(entity).try_insert(HasRtProxy { proxy: has_proxy.proxy, source: id });
                }
                continue;
            }
            match (visible, traced) {
                (true, false) => {
                    if let Some(copy) = copy_of(id, entity, &mut copies, &mut meshes, &mut budget, &mut pending) {
                        commands.entity(has_proxy.proxy).try_insert(RaytracingMesh3d(copy));
                        active_proxies += 1;
                    }
                }
                (false, true) => {
                    commands.entity(has_proxy.proxy).try_remove::<RaytracingMesh3d>();
                }
                (true, true) => active_proxies += 1,
                (false, false) => {}
            }
            continue;
        }
        if !visible {
            continue;
        }
        let Some(copy) = copy_of(id, entity, &mut copies, &mut meshes, &mut budget, &mut pending) else { continue };
        let proxy = commands.spawn(rt_proxy(entity, at, copy, &material.0)).id();
        commands.entity(entity).try_insert(HasRtProxy { proxy, source: id });
        active_proxies += 1;
    }
    let total_bytes = copies.total_bytes();
    if status.vram_bytes != total_bytes || status.meshes != active_proxies {
        debug!(
            "patina hardware RT: {} active instances, {} pending, {:.2} MiB in {} unique RT copies",
            active_proxies,
            pending,
            total_bytes as f64 / (1024.0 * 1024.0),
            copies.0.values().flatten().count()
        );
    }
    status.pending = pending;
    status.meshes = active_proxies;
    status.vram_bytes = total_bytes;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_raytracing_meshes_has_no_access_conflicts() {
        IntoSystem::into_system(sync_raytracing_meshes).initialize(&mut World::new());
    }

    /// #233: in the frame it is made it is already where its object is.
    #[test]
    fn a_copy_for_the_rays_is_never_at_the_origin() {
        let mut world = World::new();
        let at = GlobalTransform::from(Transform::from_xyz(40.0, -7.0, 2.0).with_scale(Vec3::splat(3.0)));
        let tree = world.spawn((Transform::default(), at)).id();
        let copy = world.spawn(rt_proxy(tree, &at, Handle::default(), &Handle::default())).id();
        assert_eq!(world.get::<GlobalTransform>(copy), Some(&at));
    }

    /// #191: Patina's pipelines looked for the ray tracing scene before Bevy had made it.
    #[test]
    fn patina_starts_after_the_ray_tracing_scene() {
        use bevy::render::{GpuResourceAppExt, RenderStartup};
        let mut render_app = SubApp::new();
        render_app.init_schedule(RenderStartup);
        // Ours first, the order in which they lost.
        super::super::radiance_cache::add_start_up(&mut render_app);
        super::super::gather::add_start_up(&mut render_app);
        render_app.init_gpu_resource::<RaytracingSceneBindings>();
        let world = render_app.world_mut();
        world.schedule_scope(RenderStartup, |world, schedule| {
            schedule.initialize(world).unwrap();
            // By the set each system makes for itself: systems have no names without Bevy's
            // `debug` feature.
            use bevy::ecs::schedule::InternedSystemSet;
            use bevy::ecs::system::System;
            fn id_of<O: 'static, M>(system: impl IntoSystem<(), O, M>) -> Vec<InternedSystemSet> {
                IntoSystem::into_system(system).default_system_sets()
            }
            let order: Vec<Vec<InternedSystemSet>> = schedule.systems().unwrap().map(|(_, system)| system.default_system_sets()).collect();
            let place = |id: Vec<InternedSystemSet>, what: &str| order.iter().position(|known| *known == id).unwrap_or_else(|| panic!("{what} is not in the schedule"));
            let scene = place(id_of(init_gpu_resource::<RaytracingSceneBindings>), "the ray tracing scene");
            assert!(scene < place(id_of(super::super::radiance_cache::init_radiance_cache), "the radiance cache"));
            assert!(scene < place(id_of(super::super::gather::init_gather), "the gather"));
        });
    }

    #[test]
    fn the_log_says_when_rays_stay_off() {
        IntoSystem::into_system(say_when_rays_stay_off).initialize(&mut World::new());
        let in_use = HardwareRtInUse::default();
        // Nothing drawn yet: nothing to say.
        assert!(!in_use.is_off());
        in_use.drew(false);
        assert!(in_use.is_off());
        // The same value on both sides of the extraction.
        in_use.clone().drew(true);
        assert!(!in_use.is_off());
    }

    #[test]
    fn one_decision_for_the_whole_view() {
        let on = PatinaSettings { hardware_ray_tracing: true, ..default() };
        let off = PatinaSettings::default();
        let ready = HardwareRtStatus { supported: true, wanted: true, ultra: false, meshes: 10, pending: 0, vram_bytes: 0 };
        assert_eq!(ready.mode(Some(&on), None), 1);
        assert_eq!(ready.mode(Some(&off), None), 0);
        assert_eq!(ready.mode(Some(&off), Some(Visualization::RtCompare)), 2);
        // An Ultra camera turns it on even without the setting.
        let ultra = HardwareRtStatus { ultra: true, ..ready.clone() };
        assert_eq!(ultra.mode(Some(&off), None), 1);
        // Without a suitable GPU, or before any mesh is ready: distance fields.
        let unsupported = HardwareRtStatus { supported: false, ..ready.clone() };
        assert_eq!(unsupported.mode(Some(&on), None), 0);
        let empty = HardwareRtStatus { meshes: 0, pending: 3, ..ready.clone() };
        assert_eq!(empty.mode(Some(&on), None), 0);
        // One missing mesh must not kick the whole view back to SDF when other meshes are ready.
        let streaming = HardwareRtStatus { pending: 3, ..ready };
        assert_eq!(streaming.mode(Some(&on), None), 1);
        assert_eq!(streaming.mode(Some(&off), Some(Visualization::RtCompare)), 2);
    }

    /// A hit seen in a reflection has the light of the surface cache, sky included, for the
    /// hardware rays as for the others. The water's shader still has a term for the
    /// environment map next to it, which `patina_gather` gives an intensity of zero.
    #[test]
    fn every_hit_seen_in_a_reflection_has_the_light_of_the_cache() {
        for (name, source) in [
            ("reflections", include_str!("shaders/reflections.wesl")),
            ("water_reflections", include_str!("shaders/water_reflections.wesl")),
        ] {
            let samples = ["= hw_sample(", "= sample_mesh_hit(", "= sample_global_hit("];
            let mut hits = 0;
            let mut lines = source.lines();
            while let Some(line) = lines.next() {
                if samples.iter().any(|sample| line.contains(sample)) {
                    hits += 1;
                    let light = lines.next().unwrap_or_default();
                    assert!(light.contains("s.lighting"), "{name}: {light}");
                }
            }
            assert_eq!(hits, samples.len(), "{name}: hardware, mesh and global hits");
            assert!(!source.contains("hw_shade"), "{name}: only the light of the cache");
        }
    }

    /// #209: hardware rays turned on during play closed the game. A mesh made for the graphics
    /// card alone has no data left here after its first frame.
    #[test]
    fn a_mesh_that_is_only_on_the_graphics_card_is_left_out() {
        let triangle = |usage| {
            Mesh::new(PrimitiveTopology::TriangleList, usage)
                .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, vec![[0.0f32, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]])
        };
        let mut meshes = Assets::<Mesh>::default();
        let mut gone = triangle(RenderAssetUsages::RENDER_WORLD);
        gone.take_gpu_data().unwrap();
        let (gone, kept) = (meshes.add(gone), meshes.add(triangle(RenderAssetUsages::default())));
        let (mut copies, mut budget, mut pending) = (RtMeshCopies::default(), 10, 0);
        // Asked again in the frames after, as the system does: it is not waiting for anything.
        for _ in 0..2 {
            assert!(copy_of(gone.id(), Entity::PLACEHOLDER, &mut copies, &mut meshes, &mut budget, &mut pending).is_none());
        }
        assert_eq!((budget, pending), (10, 0));
        // The others have their copy, and the budget is theirs.
        assert!(copy_of(kept.id(), Entity::PLACEHOLDER, &mut copies, &mut meshes, &mut budget, &mut pending).is_some());
        assert_eq!((budget, pending), (7, 0));
    }

    #[test]
    fn raytracing_copy_matches_solari_requirements() {
        let mut mesh = Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::default());
        mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, vec![[0.0f32, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]);
        mesh.insert_attribute(Mesh::ATTRIBUTE_COLOR, vec![[1.0f32; 4]; 3]);
        mesh.insert_indices(Indices::U16(vec![0, 1, 2]));
        let (copy, bytes) = raytracing_copy(&mesh).expect("triangles with positions");
        assert_eq!(bytes, 3 * RT_VERTEX_BYTES + 3 * 4);
        // The same check as `bevy_solari::scene::blas::is_mesh_raytracing_compatible`.
        let attributes: Vec<_> = copy.attributes().map(|(attribute, _)| (attribute.id, attribute.format)).collect();
        assert_eq!(
            attributes,
            [
                (Mesh::ATTRIBUTE_POSITION.id, Mesh::ATTRIBUTE_POSITION.format),
                (Mesh::ATTRIBUTE_NORMAL.id, Mesh::ATTRIBUTE_NORMAL.format),
                (Mesh::ATTRIBUTE_UV_0.id, Mesh::ATTRIBUTE_UV_0.format),
                (Mesh::ATTRIBUTE_TANGENT.id, Mesh::ATTRIBUTE_TANGENT.format),
            ]
        );
        assert!(matches!(copy.indices(), Some(Indices::U32(indices)) if indices == &vec![0, 1, 2]));
        assert!(copy.enable_raytracing);
        let lines = Mesh::new(PrimitiveTopology::LineList, RenderAssetUsages::default());
        assert!(raytracing_copy(&lines).is_none());
        let gpu_only = Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::RENDER_WORLD);
        assert!(raytracing_copy(&gpu_only).is_none());
    }
}
