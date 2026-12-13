//! Ray tracing hardware (F7, cap. 05 §5.6 e R01-04).
//!
//! Patina usa la scena di Solari (`bevy_solari::scene::RaytracingScenePlugin`:
//! BLAS, TLAS, buffer bindless) e la attraversa con le ray query al posto delle
//! distance field. La luce degli hit resta quella della surface cache.
//!
//! - **Una decisione per tutta la vista** (R01-04): hardware se
//!   `PatinaSettings::hardware_ray_tracing` è acceso, la GPU ha le feature delle
//!   ray query e tutte le mesh della scena hanno la loro copia per il ray tracing.
//! - **Copie RT delle mesh**: Solari vuole esattamente posizione, normale, UV e
//!   tangente con indici a 32 bit. Patina ne crea una copia (contano solo le
//!   posizioni) e la mette in un figlio dell'entità, con `RaytracingMesh3d` e un
//!   unico materiale neutro: la luce degli hit viene dalla surface cache, quindi a
//!   Solari non servono né le texture né le mesh emissive come luci (con le 10k
//!   candele di Sponza il frame si bloccava).
//! - Solari non guarda la visibilità: il figlio ha la `RaytracingMesh3d` solo
//!   finché l'entità è visibile, come per le distance field.
//! - `rt_compare` traccia la metà sinistra con le distance field e la destra con
//!   le ray query, nello stesso frame.
//! - Niente hit lighting: wgpu non ha pipeline di ray generation; la world cache
//!   (spenta di default nella specifica) non c'è.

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

/// Vertici convertiti per frame: la copia è una memcpy, ma Sponza ne ha milioni.
const VERTICES_PER_FRAME: usize = 4_000_000;

/// Lo stato del ray tracing hardware, dal main world al render world.
#[derive(Resource, Clone, Default, Debug, ExtractResource)]
#[extract_app(RenderApp)]
pub struct HardwareRtStatus {
    /// La GPU ha le feature di Solari (ray query e binding array).
    pub supported: bool,
    /// Qualcuno lo chiede: l'impostazione, una camera Epic o il visualizer `rt_compare`.
    pub wanted: bool,
    /// Almeno una camera Patina è Epic.
    pub epic: bool,
    /// Entità con una copia RT.
    pub meshes: u32,
    /// Entità che aspettano ancora la copia (mesh non caricata o budget del frame).
    pub pending: u32,
}

impl HardwareRtStatus {
    /// 0: distance field; 1: ray tracing hardware; 2: metà destra (`rt_compare`).
    pub fn mode(&self, settings: Option<&PatinaSettings>, active: Option<Visualization>) -> u32 {
        if !self.supported || self.pending > 0 || self.meshes == 0 {
            return 0;
        }
        if active == Some(Visualization::RtCompare) {
            2
        } else if self.epic || settings.is_some_and(|s| s.hardware_ray_tracing) {
            1
        } else {
            0
        }
    }
}

/// Il figlio con la copia RT di un'entità.
#[derive(Component)]
struct PatinaRtProxy;

/// Sull'entità sorgente: il suo figlio RT.
#[derive(Component)]
struct HasRtProxy(Entity);

/// Il materiale neutro di tutti i figli RT.
#[derive(Resource)]
struct RtMaterial(Handle<StandardMaterial>);

/// Copie RT per mesh sorgente (`None`: mesh non convertibile).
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

/// La copia di una mesh nel formato di Solari, o `None` se non è una lista di
/// triangoli con posizioni.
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
    let epic = cameras.iter().any(|p| p.quality == super::settings::PatinaQuality::Epic);
    let wanted = settings.hardware_ray_tracing || epic || active.0 == Some(Visualization::RtCompare);
    status.epic = epic;
    status.supported = supported;
    status.wanted = wanted;
    let Some(material) = material else { return };
    if !supported || !wanted {
        // Spento: i figli spariscono, la TLAS si svuota.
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
        // I traslucidi non stanno nella scena della GI (vedi `SceneMaterials`).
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
        let ready = HardwareRtStatus { supported: true, wanted: true, epic: false, meshes: 10, pending: 0 };
        assert_eq!(ready.mode(Some(&on), None), 1);
        assert_eq!(ready.mode(Some(&off), None), 0);
        assert_eq!(ready.mode(Some(&off), Some(Visualization::RtCompare)), 2);
        // Una camera Epic lo accende anche senza l'impostazione.
        let epic = HardwareRtStatus { epic: true, ..ready.clone() };
        assert_eq!(epic.mode(Some(&off), None), 1);
        // Senza GPU adatta, o con mesh ancora da preparare: distance field.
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
        // La stessa verifica di `bevy_solari::scene::blas::is_mesh_raytracing_compatible`.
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
