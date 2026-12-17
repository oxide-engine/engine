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
//! - Solari does not look at visibility: the child has the `RaytracingMesh3d` only
//!   while the entity is visible, as for the distance fields.
//! - `rt_compare` traces the left half with the distance fields and the right with
//!   the ray queries, in the same frame.
//! - No hit lighting: wgpu has no ray generation pipelines; the world cache
//!   (off by default in the specification) is not there.

use bevy::asset::RenderAssetUsages;
use bevy::mesh::{Indices, PrimitiveTopology, VertexAttributeValues};
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy::render::extract_resource::{ExtractResource, ExtractResourcePlugin};
use bevy::render::renderer::RenderDevice;
use bevy::render::RenderApp;
use bevy::solari::scene::{RaytracingMesh3d, RaytracingScenePlugin};
use bevy::solari::SolariPlugins;
use oxide_protocol::visualization::Visualization;

use super::settings::PatinaSettings;
use super::surface_cache::PatinaInternal;
use crate::visualize::ActiveVisualization;

/// Vertices converted per frame: the copy is a memcpy, but Sponza has millions.
const VERTICES_PER_FRAME: usize = 4_000_000;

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
}

impl HardwareRtStatus {
    /// 0: distance fields; 1: hardware ray tracing; 2: right half (`rt_compare`).
    pub fn mode(&self, settings: Option<&PatinaSettings>, active: Option<Visualization>) -> u32 {
        if !self.supported || self.pending > 0 || self.meshes == 0 {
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

/// The child with the RT copy of an entity.
#[derive(Component)]
struct PatinaRtProxy;

/// On the source entity: its RT child.
#[derive(Component)]
struct HasRtProxy(Entity);

/// The neutral material of all the RT children.
#[derive(Resource)]
struct RtMaterial(Handle<StandardMaterial>);

/// RT copies per source mesh (`None`: mesh that cannot be converted).
#[derive(Resource, Default)]
struct RtMeshCopies(HashMap<AssetId<Mesh>, Option<Handle<Mesh>>>);

pub(super) fn build(app: &mut App) {
    bevy::shader::load_shader_library!(app, "shaders/hardware_rt.wesl");
    if !app.is_plugin_added::<RaytracingScenePlugin>() {
        app.add_plugins(RaytracingScenePlugin);
    }
    app.init_resource::<HardwareRtStatus>()
        .init_resource::<RtMeshCopies>()
        .add_plugins(ExtractResourcePlugin::<HardwareRtStatus>::default())
        .add_systems(Startup, |mut commands: Commands, mut materials: ResMut<Assets<StandardMaterial>>| {
            commands.insert_resource(RtMaterial(materials.add(StandardMaterial::default())));
        })
        .add_systems(PostUpdate, sync_raytracing_meshes);
}

/// The copy of a mesh in the Solari format, or `None` if it is not a list of
/// triangles with positions.
fn raytracing_copy(mesh: &Mesh) -> Option<Mesh> {
    if mesh.primitive_topology() != PrimitiveTopology::TriangleList {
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
    let mut copy = Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::RENDER_WORLD);
    copy.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions.clone());
    copy.insert_attribute(Mesh::ATTRIBUTE_NORMAL, normals);
    copy.insert_attribute(Mesh::ATTRIBUTE_UV_0, vec![[0.0f32, 0.0]; count]);
    copy.insert_attribute(Mesh::ATTRIBUTE_TANGENT, vec![[1.0f32, 0.0, 0.0, 1.0]; count]);
    copy.insert_indices(Indices::U32(indices));
    Some(copy)
}

#[allow(clippy::type_complexity, clippy::too_many_arguments)]
fn sync_raytracing_meshes(
    mut commands: Commands,
    settings: Res<PatinaSettings>,
    active: Res<ActiveVisualization>,
    device: Option<Res<RenderDevice>>,
    material: Option<Res<RtMaterial>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut copies: ResMut<RtMeshCopies>,
    mut status: ResMut<HardwareRtStatus>,
    sources: Query<
        (Entity, &Mesh3d, &InheritedVisibility, Option<&HasRtProxy>),
        (With<MeshMaterial3d<StandardMaterial>>, Without<PatinaRtProxy>),
    >,
    proxies: Query<(Entity, Has<RaytracingMesh3d>), With<PatinaRtProxy>>,
    cameras: Query<&super::settings::Patina>,
    scene_materials: super::sdf::SceneMaterials,
) {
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
            commands.entity(proxy).despawn();
        }
        for (entity, _, _, proxy) in &sources {
            if proxy.is_some() {
                commands.entity(entity).remove::<HasRtProxy>();
            }
        }
        status.meshes = 0;
        status.pending = 0;
        return;
    }
    let mut budget = VERTICES_PER_FRAME;
    let mut pending = 0;
    let mut active_proxies = 0;
    for (entity, mesh3d, visibility, proxy) in &sources {
        // Translucents are not in the GI scene (see `SceneMaterials`).
        let visible = visibility.get() && !scene_materials.is_translucent(entity);
        if let Some(&HasRtProxy(proxy)) = proxy {
            let Ok((_, traced)) = proxies.get(proxy) else { continue };
            match (visible, traced) {
                (true, false) => {
                    if let Some(Some(copy)) = copies.0.get(&mesh3d.id()) {
                        commands.entity(proxy).insert(RaytracingMesh3d(copy.clone()));
                        active_proxies += 1;
                    }
                }
                (false, true) => {
                    commands.entity(proxy).remove::<RaytracingMesh3d>();
                }
                (true, true) => active_proxies += 1,
                (false, false) => {}
            }
            continue;
        }
        if !visible {
            continue;
        }
        let id = mesh3d.id();
        let copy = match copies.0.get(&id) {
            Some(copy) => copy.clone(),
            None => {
                let Some(mesh) = meshes.get(id) else {
                    pending += 1;
                    continue;
                };
                if budget == 0 {
                    pending += 1;
                    continue;
                }
                budget = budget.saturating_sub(mesh.count_vertices());
                let copy = raytracing_copy(mesh).map(|copy| meshes.add(copy));
                copies.0.insert(id, copy.clone());
                copy
            }
        };
        let Some(copy) = copy else { continue };
        let proxy = commands
            .spawn((
                Name::new("Patina RT Proxy"),
                PatinaRtProxy,
                PatinaInternal,
                RaytracingMesh3d(copy),
                MeshMaterial3d(material.0.clone()),
                Transform::IDENTITY,
                Visibility::Inherited,
                ChildOf(entity),
            ))
            .id();
        commands.entity(entity).insert(HasRtProxy(proxy));
        active_proxies += 1;
    }
    status.pending = pending;
    status.meshes = active_proxies;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_decision_for_the_whole_view() {
        let on = PatinaSettings { hardware_ray_tracing: true, ..default() };
        let off = PatinaSettings::default();
        let ready = HardwareRtStatus { supported: true, wanted: true, ultra: false, meshes: 10, pending: 0 };
        assert_eq!(ready.mode(Some(&on), None), 1);
        assert_eq!(ready.mode(Some(&off), None), 0);
        assert_eq!(ready.mode(Some(&off), Some(Visualization::RtCompare)), 2);
        // An Ultra camera turns it on even without the setting.
        let ultra = HardwareRtStatus { ultra: true, ..ready.clone() };
        assert_eq!(ultra.mode(Some(&off), None), 1);
        // Without a suitable GPU, or with meshes still to prepare: distance fields.
        let unsupported = HardwareRtStatus { supported: false, ..ready.clone() };
        assert_eq!(unsupported.mode(Some(&on), None), 0);
        let preparing = HardwareRtStatus { pending: 3, ..ready };
        assert_eq!(preparing.mode(Some(&on), None), 0);
    }

    #[test]
    fn raytracing_copy_matches_solari_requirements() {
        let mut mesh = Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::default());
        mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, vec![[0.0f32, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]);
        mesh.insert_attribute(Mesh::ATTRIBUTE_COLOR, vec![[1.0f32; 4]; 3]);
        mesh.insert_indices(Indices::U16(vec![0, 1, 2]));
        let copy = raytracing_copy(&mesh).expect("triangles with positions");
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
    }
}
