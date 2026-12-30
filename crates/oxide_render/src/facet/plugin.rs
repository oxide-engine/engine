//! Facet Bevy plugin.

use bevy::light::SimulationLightSystems;
use bevy::prelude::*;
use bevy::render::extract_resource::ExtractResourcePlugin;
use bevy::render::renderer::{RenderAdapterInfo, RenderDevice};
use bevy::render::settings::WgpuFeatures;
use bevy::render::view::prepare_view_targets;
use bevy::render::{ExtractSchedule, Render, RenderApp, RenderStartup, RenderSystems};
use bevy::core_pipeline::core_3d::{main_opaque_pass_3d, main_transparent_pass_3d};
use bevy::core_pipeline::deferred::node::late_deferred_prepass;
use bevy::core_pipeline::prepass::node::early_prepass;
use bevy::core_pipeline::prepass::{DeferredPrepass, DepthPrepass};
use bevy::core_pipeline::schedule::{Core3d, Core3dSystems};

use super::asset::{FacetAsset, FacetLoader, PendingReplacements, replace_gltf_meshes};
use super::{material, render};

/// Virtualized geometry. If the GPU lacks the required features Facet
/// turns itself off with an error in the log and the meshes stay normal.
#[derive(Default)]
pub struct FacetPlugin;

impl FacetPlugin {
    /// Required wgpu features: 64-bit atomics on the visibility buffer,
    /// subgroups, immediates (push constants), depth clip control and texture binding
    /// arrays with non-uniform indexing (alpha mask in the raster).
    pub fn required_features() -> WgpuFeatures {
        WgpuFeatures::TEXTURE_INT64_ATOMIC
            | WgpuFeatures::TEXTURE_ATOMIC
            | WgpuFeatures::SHADER_INT64
            | WgpuFeatures::SUBGROUP
            | WgpuFeatures::DEPTH_CLIP_CONTROL
            | WgpuFeatures::IMMEDIATES
            | WgpuFeatures::TEXTURE_BINDING_ARRAY
            | WgpuFeatures::SAMPLED_TEXTURE_AND_STORAGE_BUFFER_ARRAY_NON_UNIFORM_INDEXING
    }
}

/// What the GPU offers, decided before the first frame, in the main world and in the one
/// that draws.
#[derive(Resource, Clone, Debug)]
pub struct FacetSupport {
    pub adapter: String,
    pub missing: WgpuFeatures,
    pub max_buffer_size: u64,
    pub max_storage_buffer_binding_size: u64,
    pub max_compute_workgroups_per_dimension: u32,
    /// Elements of the binding arrays per stage (the alpha mask textures need them).
    pub max_binding_array_elements: u32,
}

impl FacetSupport {
    fn of(device: &RenderDevice, adapter: &RenderAdapterInfo) -> Self {
        let limits = device.limits();
        Self {
            adapter: format!("{} ({:?}, {})", adapter.name, adapter.backend, adapter.driver_info),
            missing: FacetPlugin::required_features().difference(device.features()),
            max_buffer_size: limits.max_buffer_size,
            max_storage_buffer_binding_size: limits.max_storage_buffer_binding_size as u64,
            max_compute_workgroups_per_dimension: limits.max_compute_workgroups_per_dimension,
            max_binding_array_elements: limits.max_binding_array_elements_per_shader_stage,
        }
    }

    /// A card that lacks some features, for the tests.
    #[cfg(test)]
    pub(crate) fn lacking(missing: WgpuFeatures) -> Self {
        Self {
            adapter: String::new(),
            missing,
            max_buffer_size: 0,
            max_storage_buffer_binding_size: 0,
            max_compute_workgroups_per_dimension: 0,
            max_binding_array_elements: material::MAX_ALPHA_TEXTURES,
        }
    }

    fn tell(&self) {
        if self.supported() {
            info!(
                "Facet: {} — buffer max {} MiB, max storage binding {} MiB, workgroups per dimension {}",
                self.adapter,
                self.max_buffer_size >> 20,
                self.max_storage_buffer_binding_size >> 20,
                self.max_compute_workgroups_per_dimension
            );
        } else {
            warn!(
                "This graphics card cannot draw virtual geometry: models are shown as normal meshes ({}: missing features {:?}, binding array elements {})",
                self.adapter, self.missing, self.max_binding_array_elements
            );
        }
    }

    pub fn supported(&self) -> bool {
        self.missing.is_empty() && self.max_binding_array_elements >= material::MAX_ALPHA_TEXTURES
    }
}

/// Facet debug view ("virtual geometry Visualization" style).
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, Eq, Reflect)]
#[reflect(Resource)]
pub enum FacetDebugView {
    /// Normal shading.
    #[default]
    Shaded,
    Triangles,
    Clusters,
    Instances,
    VisBuffer,
    Groups,
    LodLevel,
    /// Green: software raster clusters, red: hardware.
    RasterMode,
    /// Writes per pixel in the visibility buffer.
    Overdraw,
    /// Blue: clusters drawn by the second occlusion pass.
    OcclusionPass,
    /// One tint per page (streaming).
    Pages,
    /// The estimated cost of the material of each pixel, for the Shader
    /// Complexity view (`crate::shader_complexity`): not a Facet mode of its
    /// own, so not in [`Self::ALL`]. 11 is the Wireframe style (`MODE_WIREFRAME`).
    ShaderComplexity = 12,
}

impl FacetDebugView {
    pub const ALL: [FacetDebugView; 11] = [
        Self::Shaded,
        Self::Triangles,
        Self::Clusters,
        Self::Instances,
        Self::VisBuffer,
        Self::Groups,
        Self::LodLevel,
        Self::RasterMode,
        Self::Overdraw,
        Self::OcclusionPass,
        Self::Pages,
    ];

    pub(crate) fn mode(self) -> u32 {
        self as u32
    }

    /// Name in the visualization ids: `facet.<name>`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Shaded => "shaded",
            Self::Triangles => "triangles",
            Self::Clusters => "clusters",
            Self::Instances => "instances",
            Self::VisBuffer => "vis_buffer",
            Self::Groups => "groups",
            Self::LodLevel => "lod_level",
            Self::RasterMode => "raster_mode",
            Self::Overdraw => "overdraw",
            Self::OcclusionPass => "occlusion_pass",
            Self::Pages => "pages",
            Self::ShaderComplexity => "shader_complexity",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.name() == name)
    }
}

/// Numbers of the last frame (render world).
#[derive(Resource, Clone, Copy, Debug, Default)]
pub struct FacetStats {
    pub views: u32,
    pub clusters: u64,
    pub triangles: u64,
    /// Instances the first view examines, and the blocks they come in.
    pub instances: u32,
    pub blocks: u32,
}

impl Plugin for FacetPlugin {
    fn finish(&self, app: &mut App) {
        // In `finish`: the range reader is registered by the runtime (or by nobody),
        // in a plugin that may come after this one.
        let reader = app.world().get_resource::<super::FacetPageSource>().map(|s| s.0.clone());
        app.register_asset_loader(FacetLoader { reader });
        // Both worlds: the one that draws, and the one that chooses which meshes Facet takes.
        // A dedicated server has no graphics card to ask.
        let world = app.world();
        let (Some(device), Some(adapter)) = (world.get_resource::<RenderDevice>(), world.get_resource::<RenderAdapterInfo>()) else { return };
        let support = FacetSupport::of(device, adapter);
        support.tell();
        if let Some(render_app) = app.get_sub_app_mut(RenderApp) {
            render_app.insert_resource(support.clone());
        }
        app.insert_resource(support);
    }

    fn build(&self, app: &mut App) {
        render::register_shaders(app);
        app.init_asset::<FacetAsset>()
            .register_type::<FacetDebugView>()
            .init_resource::<FacetDebugView>()
            .init_resource::<PendingReplacements>()
            .init_resource::<super::far_shadows::FarCascades>()
            .insert_resource(super::far_shadows::HoldFarCascades(
                !std::env::args().any(|a| a == "--facet-shadow-every-frame"),
            ))
            .add_plugins(ExtractResourcePlugin::<super::far_shadows::FarCascades>::default())
            .add_systems(
                PostUpdate,
                super::far_shadows::hold_far_cascades
                    .after(SimulationLightSystems::UpdateDirectionalLightCascades)
                    .before(crate::sun_shadows::raise_cascades)
                    .before(SimulationLightSystems::UpdateLightFrusta),
            )
            .add_observer(render::depth_texture_binding)
            .add_systems(Update, (replace_gltf_meshes, follow_visualization, update_labels));
        crate::vertex_paint::build(app);
        register_visualizations(app);
        if std::env::args().any(|a| a == "--facet-deferred") {
            app.add_systems(Update, deferred_cameras);
        }
        if let Some(view) = arg_value("--facet-view").and_then(|name| FacetDebugView::from_name(&name)) {
            app.insert_resource(view);
        }
        if let Some(path) = arg_value("--facet-screenshot") {
            let delay = arg_value("--facet-screenshot-delay").and_then(|s| s.parse().ok()).unwrap_or(10.0);
            app.add_systems(Update, screenshot_and_exit(path, delay));
        }

        let Some(render_app) = app.get_sub_app_mut(RenderApp) else {
            return;
        };
        render_app
            .init_resource::<render::FacetGpuMeshes>()
            .init_resource::<render::ExtractedInstances>()
            .init_resource::<super::bulk::BulkInstances>()
            .init_resource::<super::paint::PaintBuffers>()
            .init_resource::<super::bulk::ExtractedFacetWind>()
            .init_resource::<render::FacetViewBufferCache>()
            .init_resource::<render::PixelError>()
            .init_resource::<super::far_shadows::FarShadowMaps>()
            // Of `virtual_shadows`, which Facet asks and tells: off where its plugin is not.
            .init_resource::<crate::virtual_shadows::VirtualShadowSettings>()
            .init_resource::<crate::virtual_shadows::VirtualShadows>()
            .init_resource::<crate::virtual_shadows::ShadowChanges>()
            .init_resource::<render::FacetReadbacks>()
            .init_resource::<render::StreamingFeedback>()
            .init_resource::<super::texture_feedback::TextureFeedback>()
            .insert_resource(render::PoolSize(
                arg_value("--facet-pool-mib").and_then(|v| v.parse().ok()).unwrap_or(768),
            ))
            .init_resource::<render::FacetCounters>()
            .init_resource::<render::FacetShadowCounters>()
            .insert_resource(render::ShadowOptions {
                camera_lod: std::env::args().any(|a| a == "--facet-shadow-camera-lod"),
                raster: match arg_value("--facet-shadow-raster").as_deref() {
                    Some("auto") => 0,
                    Some("sw") => 1,
                    Some("hw") => 2,
                    _ => render::SHADOW_RASTER_BY_CONTENT,
                },
                ..default()
            })
            .insert_resource(LogCounters(std::env::args().any(|a| a == "--facet-stats")))
            .insert_resource(render::CpuCut(std::env::args().any(|a| a == "--facet-cpu-cut")))
            .insert_resource(render::NoOcclusion(std::env::args().any(|a| a == "--facet-no-occlusion")))
            .insert_resource(render::Prefetch(!std::env::args().any(|a| a == "--facet-no-prefetch")))
            .insert_resource(render::SyncStreaming(std::env::args().any(|a| a == "--facet-sync-streaming")))
            .insert_resource(render::RasterChoice(match arg_value("--facet-raster").as_deref() {
                Some("sw") => 1,
                Some("hw") => 2,
                _ => 0,
            }))
            .init_resource::<FacetStats>()
            .init_resource::<FacetDebugView>()
            .add_systems(RenderStartup, render::init_pipelines)
            .init_resource::<material::ExtractedMaterials>()
            .init_resource::<material::FacetMaterials>()
            .add_systems(
                ExtractSchedule,
                (
                    render::extract_assets,
                    render::extract_instances,
                    render::extract_scalability,
                    super::bulk::extract_bulk,
                    super::bulk::extract_wind,
                    material::extract_materials.after(render::extract_instances).after(super::bulk::extract_bulk),
                ),
            )
            .add_systems(
                Render,
                (
                    render::prepare_meshes.in_set(RenderSystems::PrepareResources),
                    render::update_streaming
                        .in_set(RenderSystems::PrepareResources)
                        .after(render::prepare_meshes)
                        .before(render::prepare_views),
                    render::prepare_views
                        .in_set(RenderSystems::PrepareResources)
                        .after(render::prepare_meshes)
                        .after(prepare_view_targets),
                    render::prepare_bind_groups.in_set(RenderSystems::PrepareBindGroups),
                    material::prepare_material_bind_groups.in_set(RenderSystems::PrepareBindGroups),
                    render::prepare_shadow_bind_groups.in_set(RenderSystems::PrepareBindGroups),
                    render::prepare_virtual_shadow_groups.in_set(RenderSystems::PrepareBindGroups).after(render::prepare_shadow_bind_groups),
                    render::prepare_readbacks.in_set(RenderSystems::PrepareResources),
                    render::read_counters.in_set(RenderSystems::Cleanup),
                    super::texture_feedback::prepare.in_set(RenderSystems::PrepareBindGroups),
                    super::texture_feedback::read.in_set(RenderSystems::Cleanup),
                ),
            )
            .add_systems(
                Core3d,
                (
                    // Shadows: in the shadow maps after Bevy's, before the lights.
                    render::shadow_pass
                        .after(bevy::pbr::per_view_shadow_pass::<{ bevy::pbr::EARLY_SHADOW_PASS }>)
                        .before(Core3dSystems::MainPass),
                    // Point and spot lights: their shadow views are root views.
                    render::shared_shadow_pass
                        .after(bevy::pbr::shared_shadow_pass::<{ bevy::pbr::EARLY_SHADOW_PASS }>)
                        .before(Core3dSystems::MainPass),
                    // Deferred views: what is seen first, so that Bevy's prepass does not shade
                    // the terrain behind it…
                    render::early_pass.before(early_prepass).in_set(Core3dSystems::Prepass),
                    // …and the rest with the G-buffer after it, before the light.
                    render::main_pass::<true>.after(late_deferred_prepass).in_set(Core3dSystems::Prepass),
                    // Forward views and debug views: after the opaque pass, before transmissive glass.
                    render::main_pass::<false>
                        .after(main_opaque_pass_3d)
                        .before(bevy::pbr::main_transmissive_pass_3d)
                        .before(main_transparent_pass_3d)
                        .in_set(Core3dSystems::MainPass),
                    // Above the dark silhouette of the Wireframe views.
                    render::wireframe_pass
                        .after(crate::view_style::wireframe_base_pass)
                        .before(main_transparent_pass_3d)
                        .in_set(Core3dSystems::MainPass),
                ),
            );
    }
}

fn arg_value(name: &str) -> Option<String> {
    std::env::args().skip_while(|a| a != name).nth(1)
}

/// Verification tool: `--facet-screenshot <file.png>` saves the window
/// after `--facet-screenshot-delay` seconds (default 10) and closes the app.
fn screenshot_and_exit(
    path: String,
    delay: f32,
) -> impl FnMut(Commands, Res<Time>, Local<f32>, MessageWriter<AppExit>) {
    use bevy::render::view::screenshot::{Screenshot, save_to_disk};
    move |mut commands, time, mut elapsed, mut exit| {
        let before = *elapsed;
        *elapsed += time.delta_secs();
        if before < delay && *elapsed >= delay {
            commands.spawn(Screenshot::primary_window()).observe(save_to_disk(path.clone()));
        }
        if before < delay + 1.5 && *elapsed >= delay + 1.5 {
            exit.write(AppExit::Success);
        }
    }
}

/// `r.facet.stats` or `--facet-stats`: writes the GPU counters to the log every two seconds.
#[derive(Resource, Clone, Copy, Default)]
pub(crate) struct LogCounters(pub bool);

/// `--facet-deferred`: makes the 3D cameras deferred (Facet G-buffer and
/// Bevy deferred lighting). With Patina all of them will be by default.
fn deferred_cameras(mut commands: Commands, cameras: Query<Entity, (With<Camera3d>, Without<DeferredPrepass>)>) {
    for camera in &cameras {
        commands.entity(camera).insert((DepthPrepass, DeferredPrepass, Msaa::Off));
    }
}

// ---------------------------------------------------------------------------
// Viewport visualizer (editor menu, `viewport.view_mode`, `--oxide-view`).

use oxide_protocol::visualization::Visualization;

use super::asset::FacetMesh3d;
use super::bulk::FacetInstances;
use crate::settings::RenderInternal;
use crate::visualize::{ActiveVisualization, VisualizationRegistry, VisualizeLabel, spawn_labels};

const GROUP: &str = "Facet";

impl FacetDebugView {
    /// The corresponding protocol visualizer (`facet.<name>`).
    pub fn visualization(self) -> Option<Visualization> {
        Visualization::from_id(&format!("facet.{}", self.name()))
    }
}

fn register_visualizations(app: &mut App) {
    app.init_resource::<VisualizationRegistry>();
    let mut registry = app.world_mut().resource_mut::<VisualizationRegistry>();
    for (view, label, description) in [
        (FacetDebugView::Triangles, "Triangles", "One color per triangle of the selected cut"),
        (FacetDebugView::Clusters, "Clusters", "One color per cluster (up to 128 triangles)"),
        (FacetDebugView::Instances, "Instances", "One color per Facet instance"),
        (FacetDebugView::VisBuffer, "Visibility Buffer", "Raw visibility buffer: depth on a log scale, tinted by id"),
        (FacetDebugView::Groups, "Groups", "One color per DAG group (clusters simplified together)"),
        (FacetDebugView::LodLevel, "LOD Level", "DAG level of each cluster, blue (finest) to red (coarsest)"),
        (FacetDebugView::RasterMode, "Raster Mode", "Green: software raster (small clusters); red: hardware raster"),
        (FacetDebugView::Overdraw, "Overdraw", "Visibility buffer writes per pixel (heatmap, 0 to 12)"),
        (FacetDebugView::OcclusionPass, "Occlusion Pass", "Blue: clusters recovered by the second occlusion pass"),
        (FacetDebugView::Pages, "Pages", "One color per streaming page: pages arriving and leaving"),
    ] {
        if let Some(id) = view.visualization() {
            registry.register(id, GROUP, label, description);
        }
    }
}

/// What the Facet modes show when nothing in the level is drawn by Facet.
pub(crate) const NOTHING_IN_FACET: &str = "Nothing in this level is drawn by Facet: nothing to show here.\nTurn on Virtual Geometry in the Import Settings of a model (the foliage of terrains always uses it).";

/// The labels of the Facet modes: the name of the mode or, when nothing in
/// the level is drawn by Facet, a notice in place of the normal picture.
fn update_labels(
    mut commands: Commands,
    active: Option<Res<ActiveVisualization>>,
    registry: Res<VisualizationRegistry>,
    labels: Query<(Entity, &VisualizeLabel)>,
    drawn: Query<(), (Or<(With<FacetMesh3d>, With<FacetInstances>)>, Without<RenderInternal>)>,
    mut shown: Local<Option<(Visualization, bool)>>,
) {
    // Without VisualizePlugin (Facet alone) there are no labels.
    let Some(active) = active else { return };
    let current = active.0.filter(|id| FacetDebugView::ALL.into_iter().any(|view| view.visualization() == Some(*id)));
    let key = current.map(|mode| (mode, drawn.is_empty()));
    if *shown == key {
        return;
    }
    *shown = key;
    let title = current.and_then(|mode| registry.modes().iter().find(|info| info.id == mode)).map(|info| format!("{} / {}", info.group, info.label));
    let notice = key.is_some_and(|(_, empty)| empty).then_some(NOTHING_IN_FACET);
    spawn_labels(&mut commands, GROUP, &labels, title, &[], notice);
}

/// The visualizer chosen by the editor (or by `--oxide-view`) becomes the
/// debug view of Facet. Only when it changes: `--facet-view` stays valid.
fn follow_visualization(active: Option<Res<ActiveVisualization>>, mut view: ResMut<FacetDebugView>) {
    // Without VisualizePlugin (Facet alone) only `--facet-view` is used.
    let Some(active) = active else { return };
    if !active.is_changed() || active.is_added() && active.0.is_none() {
        return;
    }
    let wanted = match active.0 {
        Some(Visualization::ShaderComplexity) => FacetDebugView::ShaderComplexity,
        id => id.and_then(|id| FacetDebugView::ALL.into_iter().find(|v| v.visualization() == Some(id))).unwrap_or_default(),
    };
    if *view != wanted {
        *view = wanted;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systems_have_no_access_conflicts() {
        IntoSystem::into_system(update_labels).initialize(&mut World::new());
        IntoSystem::into_system(follow_visualization).initialize(&mut World::new());
    }
}
