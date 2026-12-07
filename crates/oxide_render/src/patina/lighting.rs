//! Luce della surface cache (cap. 04): diretta con ombre tracciate sul global
//! SDF, radiosity a probe 4×4 con 16 raggi, composizione nella luce finale.
//!
//! Il lavoro è ammortizzato: ogni frame si aggiorna un lotto di tile 8×8 delle
//! card catturate, a rotazione (R01-16 con un solo budget; la specifica usa un
//! istogramma di priorità e budget separati per diretta e radiosity, vedi
//! `docs/patina.md`). I rimbalzi multipli nascono da soli: la radiosity legge la
//! luce finale del frame prima (R04-23).

use bevy::asset::{embedded_asset, load_embedded_asset};
use bevy::camera::Exposure;
use bevy::camera::visibility::RenderLayers;
use bevy::light::{DirectionalLight, GlobalAmbientLight, PointLight, SpotLight};
use bevy::prelude::*;
use bevy::render::diagnostic::{DiagnosticsRecorder, RecordDiagnostics};
use bevy::render::extract_resource::{ExtractResource, ExtractResourcePlugin};
use bevy::render::render_resource::binding_types::{
    storage_buffer_read_only_sized, storage_buffer_sized, texture_2d, texture_storage_2d, uniform_buffer_sized,
};
use bevy::render::render_resource::*;
use bevy::render::renderer::{RenderDevice, RenderQueue};
use bevy::render::{Render, RenderApp, RenderStartup, RenderSystems};
use bytemuck::{Pod, Zeroable};

use super::core::units;
use super::sdf_gpu::SdfGpu;
use super::settings::{Patina, PatinaSettings, PatinaQuality};
use super::surface_cache_gpu::{DIRECT_FORMAT, FINAL_FORMAT, INDIRECT_FORMAT, SurfaceCacheGpu};

/// Tile aggiornate per frame: 1/32 di un atlas 2048² (`gi.Scene.DirectLighting.UpdateFactor`).
pub const TILES_PER_FRAME: usize = 2048;
/// Frame di accumulo della radiosity (`gi.Scene.Radiosity.TemporalMaxFramesAccumulated`).
const RADIOSITY_FRAMES: u32 = 4;
/// Luci al massimo nella cache (la specifica: 8 per tile, scelte per contributo).
const MAX_LIGHTS: usize = 32;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, Default, Debug)]
pub struct GpuLight {
    position: [f32; 4],
    direction: [f32; 4],
    color: [f32; 4],
    spot: [f32; 4],
}

impl PatinaLights {
    /// Firma della luce globale per la radiance cache (R06-16): numero e colore
    /// delle luci, direzione delle direzionali, cielo. Le posizioni delle luci
    /// locali non contano: una luce che si muove non svuota tutta la cache.
    pub fn global_key(&self, hasher: &mut impl std::hash::Hasher) {
        use std::hash::Hash;
        self.lights.len().hash(hasher);
        for light in &self.lights {
            light.color.map(f32::to_bits).hash(hasher);
            if light.position[3] == 0.0 {
                light.position.map(f32::to_bits).hash(hasher);
            }
        }
        // Non `w`: il limite dei raggi segue l'esposizione, non la luce.
        self.sky[..3].iter().for_each(|v| v.to_bits().hash(hasher));
    }
}

/// Le luci della scena e il cielo, copiati nel render world.
#[derive(Resource, Default, Clone, ExtractResource)]
#[extract_app(RenderApp)]
pub struct PatinaLights {
    pub lights: Vec<GpuLight>,
    /// Radianza del cielo (lineare); `w` è la radianza massima di un raggio.
    pub sky: [f32; 4],
}

/// Radianza massima di un raggio della GI, contro le lucciole (R04-17, R07-09):
/// 40 volte il bianco della camera, ma mai meno di una superficie bianca in
/// pieno sole. Un limite fisso nelle unità della cache tagliava del 90% il
/// rimbalzo di una parete al sole, e le ombre di Sponza restavano quasi nere.
fn ray_radiance_limit(exposure: f32, sun_illuminance: f32) -> f32 {
    (40.0 / exposure.max(1e-9)).max(sun_illuminance / std::f32::consts::PI)
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuLightingParams {
    counts: [u32; 4],
    values: [f32; 4],
    sky: [f32; 4],
}

pub(super) fn build(app: &mut App) {
    embedded_asset!(app, "shaders/lighting.wesl");
    app.init_resource::<PatinaLights>()
        .add_plugins(ExtractResourcePlugin::<PatinaLights>::default())
        .add_systems(PostUpdate, gather_lights.after(TransformSystems::Propagate));
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
    render_app.add_systems(RenderStartup, init_lighting.after(super::sdf_gpu::init_sdf_gpu)).add_systems(
        Render,
        light_surface_cache.in_set(RenderSystems::PrepareBindGroups).after(super::sdf_gpu::compose_global_sdf),
    );
}

fn linear(color: Color) -> Vec3 {
    let c = color.to_linear();
    Vec3::new(c.red, c.green, c.blue)
}

#[allow(clippy::too_many_arguments)]
fn gather_lights(
    mut out: ResMut<PatinaLights>,
    ambient: Res<GlobalAmbientLight>,
    cameras: Query<Option<&Exposure>, With<Patina>>,
    settings: Query<(Entity, &crate::settings::RenderSettings), Without<Camera>>,
    directional: Query<(&DirectionalLight, &GlobalTransform, &InheritedVisibility, Option<&RenderLayers>)>,
    point: Query<(&PointLight, &GlobalTransform, &InheritedVisibility, Option<&RenderLayers>)>,
    spot: Query<(&SpotLight, &GlobalTransform, &InheritedVisibility, Option<&RenderLayers>)>,
    scalability: Option<Res<crate::scalability::RenderScalability>>,
    layer: Option<Res<crate::sky::SkyLayer>>,
) {
    if cameras.is_empty() {
        return;
    }
    // Le luci delle anteprime degli asset stanno su layer loro: non sono scena.
    let outside = |layers: Option<&RenderLayers>| layers.is_some_and(|layers| !layers.intersects(&RenderLayers::default()));
    let mut lights = Vec::new();
    let global = settings.iter().min_by_key(|(entity, _)| *entity).map(|(_, s)| s);
    // Con il cielo del livello le nuvole sono quelle del suo meteo.
    let global = match layer.as_deref() {
        Some(layer) => crate::sky::layered(global, layer),
        None => global.map(std::borrow::Cow::Borrowed),
    };
    let clouds = sun_cloud_factor(global.as_deref(), scalability.as_deref());
    for (light, transform, visible, layers) in &directional {
        if !visible.get() || outside(layers) {
            continue;
        }
        // Verso la luce: opposto alla direzione in cui la luce guarda.
        let to_light = -transform.forward().as_vec3();
        let color = linear(light.color) * light.illuminance * clouds;
        lights.push(GpuLight {
            position: [to_light.x, to_light.y, to_light.z, 0.0],
            direction: [0.0; 4],
            color: [color.x, color.y, color.z, 0.0],
            spot: [0.0; 4],
        });
    }
    for (light, transform, visible, layers) in &point {
        if !visible.get() || outside(layers) {
            continue;
        }
        let p = transform.translation();
        // Lumen → candela, come Bevy (sorgente isotropa).
        let color = linear(light.color) * light.intensity / (4.0 * std::f32::consts::PI);
        lights.push(GpuLight {
            position: [p.x, p.y, p.z, 1.0],
            direction: [0.0, 0.0, 0.0, light.range],
            color: [color.x, color.y, color.z, 0.0],
            spot: [0.0; 4],
        });
    }
    for (light, transform, visible, layers) in &spot {
        if !visible.get() || outside(layers) {
            continue;
        }
        let p = transform.translation();
        let d = transform.forward().as_vec3();
        let color = linear(light.color) * light.intensity / (4.0 * std::f32::consts::PI);
        let (cos_outer, cos_inner) = (light.outer_angle.cos(), light.inner_angle.cos());
        lights.push(GpuLight {
            position: [p.x, p.y, p.z, 2.0],
            direction: [d.x, d.y, d.z, light.range],
            color: [color.x, color.y, color.z, 0.0],
            spot: [cos_outer, 1.0 / (cos_inner - cos_outer).max(1e-4), 0.0, 0.0],
        });
    }
    // Prima le direzionali, poi le più intense.
    lights.sort_by(|a, b| {
        (a.position[3] > 0.5).cmp(&(b.position[3] > 0.5)).then(
            (b.color[0] + b.color[1] + b.color[2]).total_cmp(&(a.color[0] + a.color[1] + a.color[2])),
        )
    });
    lights.truncate(MAX_LIGHTS);
    let sky = linear(ambient.color) * ambient.brightness;
    let exposure = cameras.iter().map(|e| e.copied().unwrap_or_default().exposure()).fold(f32::MAX, f32::min);
    let sun = lights.iter().filter(|l| l.position[3] == 0.0).flat_map(|l| l.color[..3].to_vec()).fold(0.0, f32::max);
    out.lights = lights;
    out.sky = [sky.x, sky.y, sky.z, ray_radiance_limit(exposure, sun)];
}

#[derive(Resource)]
struct LightingGpu {
    layouts: [BindGroupLayoutDescriptor; 3],
    pipelines: [CachedComputePipelineId; 3],
    cursor: usize,
    frame: u32,
    tiles_revision: u64,
}

fn init_lighting(
    mut commands: Commands,
    asset_server: Res<AssetServer>,
    pipeline_cache: Res<PipelineCache>,
    sdf: Res<SdfGpu>,
) {
    let common = || {
        (
            uniform_buffer_sized(false, None),
            storage_buffer_read_only_sized(false, None),
            storage_buffer_read_only_sized(false, None),
        )
    };
    let direct = BindGroupLayoutDescriptor::new(
        "patina_lighting_direct",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE,
            (common().0, common().1, common().2, texture_storage_2d(DIRECT_FORMAT, StorageTextureAccess::WriteOnly)),
        ),
    );
    let radiosity = BindGroupLayoutDescriptor::new(
        "patina_lighting_radiosity",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE,
            (
                common().0,
                common().1,
                common().2,
                texture_storage_2d(INDIRECT_FORMAT, StorageTextureAccess::ReadWrite),
                storage_buffer_sized(false, None),
            ),
        ),
    );
    let combine = BindGroupLayoutDescriptor::new(
        "patina_lighting_combine",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE,
            (
                common().0,
                common().1,
                common().2,
                texture_2d(TextureSampleType::Float { filterable: false }),
                texture_2d(TextureSampleType::Uint),
                texture_storage_2d(FINAL_FORMAT, StorageTextureAccess::WriteOnly),
            ),
        ),
    );
    let shader = load_embedded_asset!(asset_server.as_ref(), "shaders/lighting.wesl");
    let pipeline = |layout: &BindGroupLayoutDescriptor, entry: &'static str, def: &'static str| {
        pipeline_cache.queue_compute_pipeline(ComputePipelineDescriptor {
            label: Some(format!("patina_lighting_{entry}").into()),
            layout: vec![layout.clone(), sdf.scene_layout.clone(), sdf.global_layout.clone()],
            shader: shader.clone(),
            shader_defs: vec![def.into()],
            entry_point: Some(entry.into()),
            ..default()
        })
    };
    let pipelines = [
        pipeline(&direct, "direct", "PASS_DIRECT"),
        pipeline(&radiosity, "radiosity", "PASS_RADIOSITY"),
        pipeline(&combine, "combine", "PASS_COMBINE"),
    ];
    commands.insert_resource(LightingGpu {
        layouts: [direct, radiosity, combine],
        pipelines,
        cursor: 0,
        frame: 0,
        tiles_revision: 0,
    });
}

#[allow(clippy::too_many_arguments)]
fn light_surface_cache(
    mut lighting: ResMut<LightingGpu>,
    sdf: Res<SdfGpu>,
    surface: Option<Res<SurfaceCacheGpu>>,
    lights: Option<Res<PatinaLights>>,
    settings: Option<Res<PatinaSettings>>,
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
    pipeline_cache: Res<PipelineCache>,
    views: Query<&Patina>,
    recorder: Option<Res<DiagnosticsRecorder>>,
) {
    let (Some(surface), Some(lights)) = (surface, lights) else { return };
    // La luce della cache è una sola per tutte le viste: conta la più alta.
    let tiles_per_frame = match views.iter().map(|p| p.quality).max() {
        Some(PatinaQuality::Low) => TILES_PER_FRAME / 2,
        _ => TILES_PER_FRAME,
    };
    let (Some([direct_view, indirect_view, final_view]), Some(frames)) = (surface.lighting_views(), surface.radiosity_frames.as_ref())
    else {
        return;
    };
    let (Some(scene_none), Some(scene_final), Some(global)) =
        (&sdf.scene_bind_group_no_lighting, &sdf.scene_bind_group_final_only, &sdf.global_bind_group)
    else {
        return;
    };
    let Some(pipelines) = lighting
        .pipelines
        .iter()
        .map(|id| pipeline_cache.get_compute_pipeline(*id))
        .collect::<Option<Vec<_>>>()
    else {
        return;
    };
    if sdf.tiles.is_empty() {
        return;
    }
    // Lotto a rotazione sulle tile delle card catturate.
    if lighting.tiles_revision != sdf.tiles_revision {
        lighting.tiles_revision = sdf.tiles_revision;
        lighting.cursor %= sdf.tiles.len();
    }
    let count = tiles_per_frame.min(sdf.tiles.len());
    let start = lighting.cursor;
    let batch: Vec<u32> = (0..count).map(|i| sdf.tiles[(start + i) % sdf.tiles.len()]).collect();
    lighting.cursor = (start + count) % sdf.tiles.len();
    lighting.frame = lighting.frame.wrapping_add(1);

    let pre_exposure = settings.as_ref().map(|s| s.cached_lighting_pre_exposure()).unwrap_or(1.0 / 16.0);
    let trace_scale = settings.as_ref().map(|s| s.trace_distance_scale).unwrap_or(1.0);
    let params = GpuLightingParams {
        counts: [lights.lights.len() as u32, count as u32, lighting.frame, RADIOSITY_FRAMES],
        // Bias delle ombre: un voxel della clipmap più fine del global SDF.
        values: [pre_exposure, 2.0 * units::GLOBAL_SDF_CLIPMAP_EXTENT / 192.0, 50.0 * trace_scale, 0.0],
        sky: lights.sky,
    };
    let params_buffer = device.create_buffer_with_data(&BufferInitDescriptor {
        label: Some("patina_lighting_params"),
        contents: bytemuck::bytes_of(&params),
        usage: BufferUsages::UNIFORM,
    });
    let light_data: Vec<GpuLight> = if lights.lights.is_empty() { vec![GpuLight::default()] } else { lights.lights.clone() };
    let lights_buffer = device.create_buffer_with_data(&BufferInitDescriptor {
        label: Some("patina_lighting_lights"),
        contents: bytemuck::cast_slice(&light_data),
        usage: BufferUsages::STORAGE,
    });
    let tiles_buffer = device.create_buffer_with_data(&BufferInitDescriptor {
        label: Some("patina_lighting_tiles"),
        contents: bytemuck::cast_slice(&batch),
        usage: BufferUsages::STORAGE,
    });
    let layout = |i: usize| pipeline_cache.get_bind_group_layout(&lighting.layouts[i]);
    let direct_group = device.create_bind_group(
        "patina_lighting_direct",
        &layout(0),
        &BindGroupEntries::sequential((
            params_buffer.as_entire_binding(),
            lights_buffer.as_entire_binding(),
            tiles_buffer.as_entire_binding(),
            direct_view,
        )),
    );
    let radiosity_group = device.create_bind_group(
        "patina_lighting_radiosity",
        &layout(1),
        &BindGroupEntries::sequential((
            params_buffer.as_entire_binding(),
            lights_buffer.as_entire_binding(),
            tiles_buffer.as_entire_binding(),
            indirect_view,
            frames.as_entire_binding(),
        )),
    );
    let combine_group = device.create_bind_group(
        "patina_lighting_combine",
        &layout(2),
        &BindGroupEntries::sequential((
            params_buffer.as_entire_binding(),
            lights_buffer.as_entire_binding(),
            tiles_buffer.as_entire_binding(),
            direct_view,
            indirect_view,
            final_view,
        )),
    );
    let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor { label: Some("patina_surface_cache_lighting") });
    let recorder = recorder.as_deref();
    let span = recorder.time_span(&mut encoder, "patina_surface_cache_lighting");
    for (i, (group, scene)) in [(&direct_group, scene_none), (&radiosity_group, scene_final), (&combine_group, scene_none)]
        .into_iter()
        .enumerate()
    {
        let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor { label: Some("patina_surface_cache_lighting"), timestamp_writes: None });
        pass.set_pipeline(pipelines[i]);
        pass.set_bind_group(0, group, &[]);
        pass.set_bind_group(1, scene, &[]);
        pass.set_bind_group(2, global, &[]);
        pass.dispatch_workgroups(count as u32, 1, 1);
    }
    span.end(&mut encoder);
    queue.submit([encoder.finish()]);
}

/// Le nuvole non hanno ombra nel GI: il sole cala della parte media che
/// fermano. Con le ombre delle nuvole spente (`r.clouds.shadows` = 0) non cala.
fn sun_cloud_factor(settings: Option<&crate::settings::RenderSettings>, scalability: Option<&crate::scalability::RenderScalability>) -> f32 {
    if scalability.is_some_and(|scalability| !scalability.clouds.shadows) {
        return 1.0;
    }
    settings.map_or(1.0, |s| s.clouds.average_sun_transmittance())
}

#[cfg(test)]
mod sun_cloud_tests {
    use super::*;
    use crate::scalability::RenderScalability;
    use crate::settings::RenderSettings;

    #[test]
    fn cloud_shadows_off_keep_the_whole_sun() {
        let mut settings = RenderSettings::default();
        settings.clouds.enabled = true;
        settings.clouds.coverage = 0.6;
        let covered = sun_cloud_factor(Some(&settings), Some(&RenderScalability::default()));
        assert!(covered < 1.0, "{covered}");
        assert_eq!(sun_cloud_factor(Some(&settings), None), covered);
        let mut off = RenderScalability::default();
        off.clouds.shadows = false;
        assert_eq!(sun_cloud_factor(Some(&settings), Some(&off)), 1.0);
        assert_eq!(sun_cloud_factor(None, None), 1.0);
    }

    #[test]
    fn gather_lights_initializes_without_conflicts() {
        let mut world = World::new();
        IntoSystem::into_system(gather_lights).initialize(&mut world);
    }
}

#[cfg(test)]
mod global_key_tests {
    use super::*;
    use std::hash::Hasher;

    fn key(lights: &PatinaLights) -> u64 {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        lights.global_key(&mut hasher);
        hasher.finish()
    }

    #[test]
    fn the_ray_limit_never_cuts_the_bounce_of_the_sun() {
        // Sole a 40.000 lux, esposizione di Bevy e quella di un interno buio.
        for ev100 in [9.7, 5.0, 15.0] {
            let limit = ray_radiance_limit(Exposure { ev100 }.exposure(), 40_000.0);
            assert!(limit >= 40_000.0 / std::f32::consts::PI, "{ev100}: {limit}");
        }
    }

    #[test]
    fn global_lighting_changes_reset_the_radiance_cache() {
        let sun = GpuLight { position: [0.0, 1.0, 0.0, 0.0], color: [1.0; 4], ..default() };
        let lamp = GpuLight { position: [2.0, 1.0, 0.0, 1.0], color: [5.0, 4.0, 3.0, 0.0], ..default() };
        let base = PatinaLights { lights: vec![sun, lamp], sky: [0.1, 0.2, 0.3, 0.0] };
        let reference = key(&base);
        // Una luce locale che si muove: la cache resta.
        let mut moved = base.clone();
        moved.lights[1].position[0] = 5.0;
        assert_eq!(key(&moved), reference);
        // Colore, sole, cielo, luci accese o spente: la cache riparte.
        let mut recolored = base.clone();
        recolored.lights[1].color[0] = 0.0;
        assert_ne!(key(&recolored), reference);
        let mut sunset = base.clone();
        sunset.lights[0].position = [0.0, 0.2, 1.0, 0.0];
        assert_ne!(key(&sunset), reference);
        let mut sky = base.clone();
        sky.sky[2] = 1.0;
        assert_ne!(key(&sky), reference);
        let mut off = base.clone();
        off.lights.pop();
        assert_ne!(key(&off), reference);
    }
}
