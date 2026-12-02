//! Plugin Bevy di Facet.

use bevy::prelude::*;
use bevy::render::renderer::{RenderAdapterInfo, RenderDevice};
use bevy::render::settings::WgpuFeatures;
use bevy::render::view::prepare_view_targets;
use bevy::render::{ExtractSchedule, Render, RenderApp, RenderStartup, RenderSystems};
use bevy::core_pipeline::core_3d::{main_opaque_pass_3d, main_transparent_pass_3d};
use bevy::core_pipeline::deferred::node::late_deferred_prepass;
use bevy::core_pipeline::prepass::{DeferredPrepass, DepthPrepass};
use bevy::core_pipeline::schedule::{Core3d, Core3dSystems};

use super::asset::{FacetAsset, FacetLoader, PendingReplacements, replace_gltf_meshes};
use super::{material, render};

/// Geometria virtualizzata. Se la GPU non ha le feature richieste Facet si
/// disattiva con un errore nel log e le mesh restano normali.
#[derive(Default)]
pub struct FacetPlugin;

impl FacetPlugin {
    /// Feature wgpu richieste: atomici a 64 bit sul visibility buffer,
    /// subgroup, immediates (push constant) e depth clip control.
    pub fn required_features() -> WgpuFeatures {
        WgpuFeatures::TEXTURE_INT64_ATOMIC
            | WgpuFeatures::TEXTURE_ATOMIC
            | WgpuFeatures::SHADER_INT64
            | WgpuFeatures::SUBGROUP
            | WgpuFeatures::DEPTH_CLIP_CONTROL
            | WgpuFeatures::IMMEDIATES
    }
}

/// Cosa offre la GPU, deciso all'avvio del renderer.
#[derive(Resource, Clone, Debug)]
pub struct FacetSupport {
    pub adapter: String,
    pub missing: WgpuFeatures,
    pub max_buffer_size: u64,
    pub max_storage_buffer_binding_size: u64,
    pub max_compute_workgroups_per_dimension: u32,
}

impl FacetSupport {
    pub fn supported(&self) -> bool {
        self.missing.is_empty()
    }
}

/// Vista di debug di Facet (stile "virtual geometry Visualization").
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, Eq, Reflect)]
#[reflect(Resource)]
pub enum FacetDebugView {
    /// Ombreggiatura normale.
    #[default]
    Shaded,
    Triangles,
    Clusters,
    Instances,
    VisBuffer,
    Groups,
    LodLevel,
    /// Verde: cluster del raster software, rosso: hardware.
    RasterMode,
    /// Scritture per pixel nel visibility buffer.
    Overdraw,
    /// Blu: cluster disegnati dalla seconda passata di occlusione.
    OcclusionPass,
    /// Una tinta per pagina (streaming).
    Pages,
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

    /// Nome negli id delle visualizzazioni: `facet.<nome>`.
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
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.name() == name)
    }
}

/// Numeri dell'ultimo frame (render world).
#[derive(Resource, Clone, Copy, Debug, Default)]
pub struct FacetStats {
    pub views: u32,
    pub clusters: u64,
    pub triangles: u64,
}

impl Plugin for FacetPlugin {
    fn finish(&self, app: &mut App) {
        // In `finish`: il lettore a intervalli lo registra il runtime (o nessuno),
        // in un plugin che può venire dopo questo.
        let reader = app.world().get_resource::<super::FacetPageSource>().map(|s| s.0.clone());
        app.register_asset_loader(FacetLoader { reader });
    }

    fn build(&self, app: &mut App) {
        render::register_shaders(app);
        app.init_asset::<FacetAsset>()
            .register_type::<FacetDebugView>()
            .init_resource::<FacetDebugView>()
            .init_resource::<PendingReplacements>()
            .add_systems(Update, (replace_gltf_meshes, render::depth_texture_binding));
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
            .init_resource::<render::FacetViewBufferCache>()
            .init_resource::<render::FacetReadbacks>()
            .init_resource::<render::StreamingFeedback>()
            .insert_resource(render::PoolSize(
                arg_value("--facet-pool-mib").and_then(|v| v.parse().ok()).unwrap_or(256),
            ))
            .init_resource::<render::FacetCounters>()
            .insert_resource(LogCounters(std::env::args().any(|a| a == "--facet-stats")))
            .insert_resource(render::CpuCut(std::env::args().any(|a| a == "--facet-cpu-cut")))
            .insert_resource(render::NoOcclusion(std::env::args().any(|a| a == "--facet-no-occlusion")))
            .insert_resource(render::RasterChoice(match arg_value("--facet-raster").as_deref() {
                Some("sw") => 1,
                Some("hw") => 2,
                _ => 0,
            }))
            .init_resource::<FacetStats>()
            .init_resource::<FacetDebugView>()
            .add_systems(RenderStartup, (probe_support, render::init_pipelines).chain())
            .init_resource::<material::ExtractedMaterials>()
            .init_resource::<material::FacetMaterials>()
            .add_systems(
                ExtractSchedule,
                (render::extract_assets, render::extract_instances, material::extract_materials),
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
                    render::prepare_readbacks.in_set(RenderSystems::PrepareResources),
                    render::read_counters.in_set(RenderSystems::Cleanup),
                ),
            )
            .add_systems(
                Core3d,
                (
                    // Ombre: nelle shadow map dopo quelle di Bevy, prima delle luci.
                    render::shadow_pass
                        .after(bevy::pbr::per_view_shadow_pass::<{ bevy::pbr::EARLY_SHADOW_PASS }>)
                        .before(Core3dSystems::MainPass),
                    // Viste deferred: G-buffer nel prepass, prima della luce.
                    render::main_pass::<true>.after(late_deferred_prepass).in_set(Core3dSystems::Prepass),
                    // Viste forward e viste di debug: dopo la passata opaca.
                    render::main_pass::<false>
                        .after(main_opaque_pass_3d)
                        .before(main_transparent_pass_3d)
                        .in_set(Core3dSystems::MainPass),
                ),
            );
    }
}

fn probe_support(mut commands: Commands, device: Res<RenderDevice>, adapter: Res<RenderAdapterInfo>) {
    let limits = device.limits();
    let support = FacetSupport {
        adapter: format!("{} ({:?}, {})", adapter.name, adapter.backend, adapter.driver_info),
        missing: FacetPlugin::required_features().difference(device.features()),
        max_buffer_size: limits.max_buffer_size,
        max_storage_buffer_binding_size: limits.max_storage_buffer_binding_size as u64,
        max_compute_workgroups_per_dimension: limits.max_compute_workgroups_per_dimension,
    };
    if support.supported() {
        info!(
            "Facet: {} — buffer max {} MiB, binding storage max {} MiB, workgroup per dimensione {}",
            support.adapter,
            support.max_buffer_size >> 20,
            support.max_storage_buffer_binding_size >> 20,
            support.max_compute_workgroups_per_dimension
        );
    } else {
        error!("Facet disattivato su {}: mancano le feature {:?}", support.adapter, support.missing);
    }
    commands.insert_resource(support);
}

fn arg_value(name: &str) -> Option<String> {
    std::env::args().skip_while(|a| a != name).nth(1)
}

/// Strumento di verifica: `--facet-screenshot <file.png>` salva la finestra
/// dopo `--facet-screenshot-delay` secondi (default 10) e chiude l'app.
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

/// `--facet-stats`: scrive nel log i contatori GPU ogni due secondi.
#[derive(Resource, Clone, Copy, Default)]
pub(crate) struct LogCounters(pub bool);

/// `--facet-deferred`: rende deferred le camere 3D (G-buffer di Facet e
/// illuminazione deferred di Bevy). Con Patina lo saranno tutte di default.
fn deferred_cameras(mut commands: Commands, cameras: Query<Entity, (With<Camera3d>, Without<DeferredPrepass>)>) {
    for camera in &cameras {
        commands.entity(camera).insert((DepthPrepass, DeferredPrepass, Msaa::Off));
    }
}
