//! Surface cache light (ch. 04): direct with shadows traced on the global
//! SDF, radiosity with 4×4 probes and 16 rays, composition into the final light.
//!
//! The work is amortized: every frame a batch of 8×8 tiles of the captured
//! cards is updated, in rotation (R01-16 with a single budget, of which the coarse cards have a
//! small part; the specification uses a
//! priority histogram and separate budgets for direct and radiosity, see
//! `docs/patina.md`). Multiple bounces arise on their own: the radiosity reads the
//! final light of the previous frame (R04-23).

use bevy::asset::{embedded_asset, load_embedded_asset};
use bevy::camera::Exposure;
use bevy::camera::visibility::RenderLayers;
use bevy::light::atmosphere::ScatteringMedium;
use bevy::light::{Atmosphere, DirectionalLight, GlobalAmbientLight, PointLight, SpotLight, SpotLightTexture, SunDisk};
use bevy::pbr::AtmosphereSettings;
use bevy::prelude::*;
use bevy::core_pipeline::schedule::camera_driver;
use bevy::render::diagnostic::RecordDiagnostics;
use bevy::render::extract_resource::{ExtractResource, ExtractResourcePlugin};
use bevy::render::render_asset::RenderAssets;
use bevy::render::render_resource::binding_types::{
    sampler, storage_buffer_read_only_sized, storage_buffer_sized, texture_2d, texture_2d_array, texture_storage_2d, uniform_buffer_sized,
};
use bevy::render::render_resource::*;
use bevy::render::renderer::{RenderAdapter, RenderContext, RenderDevice, RenderGraph, RenderGraphSystems, RenderQueue};
use bevy::render::texture::GpuImage;
use bevy::render::{RenderApp, RenderStartup};
use bytemuck::{Pod, Zeroable};
use std::collections::HashSet;

use super::atmosphere::Air;
use super::core::units;
use super::light_pictures::LightPictures;
use super::sdf_gpu::SdfGpu;
use super::settings::{Patina, PatinaSettings, PatinaQuality};
use super::surface_cache_gpu::{DIRECT_FORMAT, FINAL_FORMAT, INDIRECT_FORMAT, SurfaceCacheGpu, TILES_PER_SIDE};

/// Tiles updated per frame: 1/32 of a 2048² atlas (`gi.Scene.DirectLighting.UpdateFactor`).
pub const TILES_PER_FRAME: usize = 2048;
/// Updates of a tile that the radiosity averages over while the lights change
/// (`gi.Scene.Radiosity.TemporalMaxFramesAccumulated`).
const RADIOSITY_UPDATES: u32 = 4;
/// Frames that the average covers once the lights stand still: what those updates take when
/// the atlas is full, so a small level is not slower to answer than a full one. With few
/// tiles it is many more updates: 4 of 16 rays each made whole blocks of the cache light up
/// when one ray met a small bright object, squares that came and went in the reflections (#192).
const RADIOSITY_WINDOW: u32 = 128;
/// Most updates in the average: beyond, the picture gains nothing.
pub(super) const RADIOSITY_MOST_UPDATES: u32 = 64;
/// In the list of tiles of a frame: the tile holds the light of another card, to forget.
const FRESH_TILE: u32 = 1 << 31;
/// Of the tiles that are lit in turn, one in this many is of a coarse card, when they do not all
/// fit in a frame: near the camera a lamp that moves is seen to be late, 200 m away it is not.
const COARSE_TURN: usize = 8;
/// Maximum lights in the cache (the specification: 8 per tile, chosen by contribution).
pub(super) const MAX_LIGHTS: usize = 32;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, Default, Debug)]
pub struct GpuLight {
    position: [f32; 4],
    direction: [f32; 4],
    /// `w`, of a directional light: its brightest channel above the air, which says how much a
    /// change of its colour counts (`same_light_color`). The shader does not read it.
    color: [f32; 4],
    spot: [f32; 4],
    /// The top of its picture, and the layer of the small copy plus one: written while drawing.
    picture: [f32; 4],
}

impl GpuLight {
    /// A directional light of colour `above` the air, which lets `through` a share of it.
    fn directional(to_light: Vec3, above: Vec3, through: Vec3) -> Self {
        Self {
            position: to_light.extend(0.0).to_array(),
            color: (above * through).extend(above.max_element()).to_array(),
            ..default()
        }
    }

    fn is_dark(&self) -> bool {
        self.color[..3].iter().all(|channel| *channel <= 0.0)
    }
}

impl PatinaLights {
    /// Whether the global light is clearly the one of `before`, for the radiance cache
    /// (R06-16): number and colour of the lights, the pictures they project (which take light
    /// away as a darker colour does), direction of the directional ones, sky. The positions of
    /// the local lights do not matter: a light that moves does not empty the whole cache. Nor
    /// does a sun that crosses the sky, at every frame: its probes follow it as they are traced
    /// again, and the cache restarts about once a degree, a few times more while it sets, never
    /// once it is down (`same_light`).
    pub fn same_global_light(&self, before: &PatinaLights) -> bool {
        // Not `w` of the sky: the ray limit follows the exposure, not the light.
        self.lights.len() == before.lights.len()
            && same_color(&self.sky, &before.sky, 0.0)
            && self.pictures == before.pictures
            && self.lights.iter().zip(&before.lights).all(|(a, b)| match (a.position[3], b.position[3]) {
                (0.0, 0.0) => same_light(a, b),
                (a_kind, b_kind) => a_kind == b_kind && same_light_color(a, b),
            })
    }
}

/// The lights since they last changed enough to see it.
#[derive(Default)]
struct SteadyLights {
    lights: Vec<GpuLight>,
    pictures: Vec<Option<AssetId<Image>>>,
    sky: [f32; 4],
    frames: u32,
}

impl SteadyLights {
    /// Frames since the lights were clearly different. A sun that crosses the sky counts as
    /// still for a degree at a time: the average is short enough to follow it.
    fn follow(&mut self, now: &PatinaLights) -> u32 {
        let same = self.lights.len() == now.lights.len()
            && same_color(&self.sky, &now.sky, 0.0)
            && self.pictures == now.pictures
            && self.lights.iter().zip(&now.lights).all(|(before, now)| same_light(before, now));
        if same {
            self.frames = self.frames.saturating_add(1);
        } else {
            *self = Self { lights: now.lights.clone(), pictures: now.pictures.clone(), sky: now.sky, frames: 0 };
        }
        self.frames
    }
}

/// Within 5% of the brightest channel of the two, or of `whole` where that is more.
fn same_color(a: &[f32; 4], b: &[f32; 4], whole: f32) -> bool {
    let peak = a[..3].iter().chain(&b[..3]).fold(whole, |peak, v| peak.max(*v));
    (0..3).all(|i| (a[i] - b[i]).abs() <= 0.05 * peak)
}

/// A directional light is measured against all it has above the air. Near the horizon the air
/// takes away 5% of what is left every few hundredths of a degree: against that, a sun that
/// sets would be a new light every few frames, when it has least to give.
fn same_light_color(a: &GpuLight, b: &GpuLight) -> bool {
    let whole = if a.position[3] == 0.0 { a.color[3].max(b.color[3]) } else { 0.0 };
    same_color(&a.color, &b.color, whole)
}

fn same_light(a: &GpuLight, b: &GpuLight) -> bool {
    // Where a light without light is, or where it looks, nobody sees: the sun at night.
    if a.position[3] == b.position[3] && a.is_dark() && b.is_dark() {
        return true;
    }
    let xyz = |v: &[f32; 4]| Vec3::new(v[0], v[1], v[2]);
    // One degree, for directions; ten centimetres, for places.
    let one_degree = 0.99985;
    let place = match a.position[3] {
        0.0 => xyz(&a.position).dot(xyz(&b.position)) >= one_degree,
        _ => xyz(&a.position).distance(xyz(&b.position)) <= 0.1,
    };
    let aim = a.position[3] != 2.0 || xyz(&a.direction).dot(xyz(&b.direction)) >= one_degree;
    // A cone is the same however it turns around its axis, a picture is not.
    let (top, other_top) = (xyz(&a.picture), xyz(&b.picture));
    let turn = top == other_top || top.dot(other_top) >= one_degree;
    a.position[3] == b.position[3] && place && aim && turn && same_light_color(a, b)
}

/// Updates of a tile that the radiosity averages over: `tiles` in the list, `per_frame` of them
/// updated each frame, the lights still for `still` frames. Growing with half of that time it
/// forgets what came before the change.
fn radiosity_updates(tiles: usize, per_frame: usize, still: u32) -> u32 {
    let frames_per_update = tiles.div_ceil(per_frame.max(1)).max(1) as u32;
    let most = (RADIOSITY_WINDOW / frames_per_update).clamp(RADIOSITY_UPDATES, RADIOSITY_MOST_UPDATES);
    (still / (2 * frames_per_update)).clamp(RADIOSITY_UPDATES, most)
}

/// Marks in `fresh` the tiles whose place in the atlas belonged to another card (or to
/// nobody). `owners` is whose every place is, 0 where it is free. Not the number of the card: the
/// same card has another one when the lists are made again, and would forget its light.
fn note_fresh_tiles(tiles: &[u32], place: impl Fn(u32) -> [u32; 2], owner: impl Fn(u32) -> u32, owners: &mut Vec<u32>, fresh: &mut [bool]) {
    let before = std::mem::replace(owners, vec![0; fresh.len()]);
    for &tile in tiles {
        let [x, y] = place(tile);
        let at = (y * TILES_PER_SIDE + x) as usize;
        owners[at] = owner(tile);
        if before.get(at) != Some(&owners[at]) {
            fresh[at] = true;
        }
    }
}

/// How many of `most` tiles go to the near cards and how many to the coarse ones, when there are
/// `tiles` of each.
fn turns(tiles: [usize; 2], most: usize) -> [usize; 2] {
    let [near, coarse] = tiles;
    let of_coarse = (most / COARSE_TURN).max(most.saturating_sub(near)).min(coarse);
    [near.min(most - of_coarse), of_coarse]
}

/// The tiles to light in this frame, `most` at most, each once: first those of `waiting`, whose
/// place still has the light of another card or none at all, and then those of the near cards and
/// of the coarse ones (`tiles`), each after its cursor in turn ([`turns`]). The turn of a new card
/// would come up to 32 frames late, and until then rays found it black. One tile in four is for
/// the turn whatever waits, so that the rest of the level goes on.
fn tiles_of_the_frame(tiles: [&[u32]; 2], most: usize, cursors: &mut [usize; 2], waiting: &mut Vec<u32>, mut is_fresh: impl FnMut(u32) -> bool) -> Vec<u32> {
    let all = tiles[0].len() + tiles[1].len();
    let count = most.min(all);
    let first = waiting.len().min(if count == all { count } else { count - count / 4 });
    let mut batch: Vec<u32> = waiting.drain(..first).collect();
    let taken: HashSet<u32> = batch.iter().copied().collect();
    let [near, _] = turns(tiles.map(<[u32]>::len), count - first);
    // Each tile once: two updates of the same texels would race. What one kind leaves is for the
    // other.
    let mut looked = [0; 2];
    for (kind, until) in [(0, first + near), (1, count), (0, count)] {
        let (tiles, cursor) = (tiles[kind], &mut cursors[kind]);
        while batch.len() < until && looked[kind] < tiles.len() {
            let tile = tiles[*cursor % tiles.len()];
            *cursor = (*cursor + 1) % tiles.len();
            looked[kind] += 1;
            if !taken.contains(&tile) {
                batch.push(tile);
            }
        }
    }
    for tile in &mut batch {
        if is_fresh(*tile) {
            *tile |= FRESH_TILE;
        }
    }
    batch
}

/// The lights of the scene and the sky, copied into the render world. The directional ones are
/// as the ground gets them: under the clouds and, in a view with the atmosphere, through the air.
#[derive(Resource, Default, Clone, ExtractResource)]
#[extract_app(RenderApp)]
pub struct PatinaLights {
    pub lights: Vec<GpuLight>,
    /// The picture each light projects (`crate::light_patterns`), in the order of `lights`.
    pub pictures: Vec<Option<AssetId<Image>>>,
    /// Radiance of the sky (linear); `w` is the maximum radiance of a ray.
    pub sky: [f32; 4],
    /// The exposure of the view Patina lights (the active camera with Patina,
    /// the brightest if several). Emissive colours are in its units: Bevy
    /// shows them as they are, without the exposure (`emissive_exposure_weight`
    /// 0), so the card capture divides them by it to get the radiance.
    pub exposure: f32,
}

impl PatinaLights {
    /// From the emissive of the G-buffer (what the screen shows) to the
    /// cache, which keeps radiance times `pre_exposure`.
    pub fn emissive_to_cache(&self, pre_exposure: f32) -> f32 {
        let exposure = if self.exposure > 0.0 && self.exposure.is_finite() { self.exposure } else { Exposure::default().exposure() };
        pre_exposure / exposure
    }
}

/// Maximum radiance of a GI ray, against fireflies (R04-17, R07-09):
/// 40 times the camera white, but never less than a white surface in
/// full sun. A fixed limit in cache units cut the bounce of a wall in the sun
/// by 90%, and the shadows of Sponza stayed almost black.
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
        .add_systems(PostUpdate, gather_lights.after(TransformSystems::Propagate).in_set(super::PatinaPrepares));
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
    render_app.add_systems(RenderStartup, init_lighting.after(super::sdf_gpu::init_sdf_gpu)).add_systems(
        RenderGraph,
        light_surface_cache.in_set(RenderGraphSystems::Render).after(super::sdf_gpu::compose_global_sdf).before(camera_driver),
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
    cameras: Query<(&Camera, Option<&Exposure>, Option<&AtmosphereSettings>, &GlobalTransform), With<Patina>>,
    planets: Query<(&Atmosphere, &GlobalTransform)>,
    media: Option<Res<Assets<ScatteringMedium>>>,
    directional: Query<(&DirectionalLight, &GlobalTransform, &InheritedVisibility, Option<&RenderLayers>, Option<&SunDisk>)>,
    point: Query<(&PointLight, &GlobalTransform, &InheritedVisibility, Option<&RenderLayers>)>,
    spot: Query<(&SpotLight, Option<&SpotLightTexture>, &GlobalTransform, &InheritedVisibility, Option<&RenderLayers>)>,
    scalability: Option<Res<crate::scalability::RenderScalability>>,
    level: Option<Res<crate::resolved::LevelRenderSettings>>,
) {
    if cameras.is_empty() {
        return;
    }
    // The lights of the asset previews are on their own layer: they are not scene.
    let outside = |layers: Option<&RenderLayers>| layers.is_some_and(|layers| !layers.intersects(&RenderLayers::default()));
    let mut lights: Vec<(GpuLight, Option<AssetId<Image>>)> = Vec::new();
    // The level's settings: with the level sky the clouds are those of its weather.
    let level = level.as_deref().and_then(|level| level.0.as_ref());
    let clouds = sun_cloud_factor(level, scalability.as_deref());
    // The cameras that draw (in the editor, the game camera with Patina is
    // inactive while the viewport camera shows the level).
    let active = cameras.iter().any(|(camera, ..)| camera.is_active);
    let drawing = || cameras.iter().filter(move |(camera, ..)| camera.is_active || !active);
    // The air between the sun and the ground, where a view has the atmosphere: there Bevy's
    // direct light goes through it, and the cache must bounce the same sun. Of more planets
    // the nearest, as for Bevy (`extract_atmosphere`).
    let air = drawing().find_map(|(_, _, settings, at)| {
        let (viewer, samples) = (at.translation(), settings?.transmittance_lut_samples);
        let far = |planet: &GlobalTransform| planet.translation().distance(viewer);
        let (planet, center) = planets.iter().min_by(|a, b| far(a.1).total_cmp(&far(b.1)))?;
        let medium = media.as_ref()?.get(&planet.medium)?;
        Some(Air::over(viewer, center.translation(), planet, medium, samples))
    });
    for (light, transform, visible, layers, disc) in &directional {
        if !visible.get() || outside(layers) {
            continue;
        }
        // Towards the light: opposite to the direction the light looks in.
        let to_light = -transform.forward().as_vec3();
        let through = air.as_ref().map_or(Vec3::ONE, |air| air.reaches_the_ground(to_light, disc.unwrap_or_default().angular_size));
        lights.push((GpuLight::directional(to_light, linear(light.color) * light.illuminance * clouds, through), None));
    }
    for (light, transform, visible, layers) in &point {
        if !visible.get() || outside(layers) {
            continue;
        }
        let p = transform.translation();
        // Lumen → candela, like Bevy (isotropic source).
        let color = linear(light.color) * light.intensity / (4.0 * std::f32::consts::PI);
        let light = GpuLight {
            position: [p.x, p.y, p.z, 1.0],
            direction: [0.0, 0.0, 0.0, light.range],
            color: [color.x, color.y, color.z, 0.0],
            ..default()
        };
        lights.push((light, None));
    }
    for (light, picture, transform, visible, layers) in &spot {
        if !visible.get() || outside(layers) {
            continue;
        }
        let p = transform.translation();
        let d = transform.forward().as_vec3();
        let color = linear(light.color) * light.intensity / (4.0 * std::f32::consts::PI);
        let (cos_outer, cos_inner) = (light.outer_angle.cos(), light.inner_angle.cos());
        let top = if picture.is_some() { transform.up().as_vec3() } else { Vec3::ZERO };
        let light = GpuLight {
            position: [p.x, p.y, p.z, 2.0],
            direction: [d.x, d.y, d.z, light.range],
            color: [color.x, color.y, color.z, 0.0],
            spot: [cos_outer, 1.0 / (cos_inner - cos_outer).max(1e-4), light.outer_angle.min(1.57).tan(), 0.0],
            picture: [top.x, top.y, top.z, 0.0],
        };
        lights.push((light, picture.map(|picture| picture.image.id())));
    }
    // Directional ones first, then the most intense.
    lights.sort_by(|(a, _), (b, _)| {
        (a.position[3] > 0.5).cmp(&(b.position[3] > 0.5)).then(
            (b.color[0] + b.color[1] + b.color[2]).total_cmp(&(a.color[0] + a.color[1] + a.color[2])),
        )
    });
    lights.truncate(MAX_LIGHTS);
    let (lights, pictures): (Vec<_>, Vec<_>) = lights.into_iter().unzip();
    let sky = linear(ambient.color) * ambient.brightness;
    let exposure = drawing()
        .map(|(_, e, ..)| e.copied().unwrap_or_default().exposure())
        .fold(f32::MAX, f32::min);
    let sun = lights.iter().filter(|l| l.position[3] == 0.0).flat_map(|l| l.color[..3].to_vec()).fold(0.0, f32::max);
    out.lights = lights;
    out.pictures = pictures;
    out.sky = [sky.x, sky.y, sky.z, ray_radiance_limit(exposure, sun)];
    out.exposure = exposure;
}

#[derive(Resource)]
struct LightingGpu {
    layouts: [BindGroupLayoutDescriptor; 3],
    pipelines: [CachedComputePipelineId; 3],
    /// Whose turn it is, of the near cards and of the coarse ones.
    cursors: [usize; 2],
    frame: u32,
    tiles_revision: u64,
    steady: SteadyLights,
    /// Per place of the atlas, in tiles: whose light it holds ([`SdfGpu::tile_owner`]), and
    /// whether it is to forget.
    owners: Vec<u32>,
    fresh: Vec<bool>,
    /// The tiles to forget that have not been lit yet: the first of the next frames.
    waiting: Vec<u32>,
    /// Parameters, lights and tiles of the frame.
    buffers: [Option<Buffer>; 3],
}

/// Writes `data` in a buffer that is kept from one frame to the next, a larger one when it is needed.
fn write(device: &RenderDevice, queue: &RenderQueue, buffer: &mut Option<Buffer>, label: &'static str, usage: BufferUsages, data: &[u8]) {
    let size = data.len() as u64;
    let buffer = match buffer {
        Some(buffer) if buffer.size() >= size => buffer,
        _ => buffer.insert(device.create_buffer(&BufferDescriptor {
            label: Some(label),
            size: if usage == BufferUsages::UNIFORM { size } else { size.next_power_of_two() },
            usage: usage | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })),
    };
    queue.write_buffer(buffer, 0, data);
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
            (
                common().0,
                common().1,
                common().2,
                texture_storage_2d(DIRECT_FORMAT, StorageTextureAccess::WriteOnly),
                texture_2d_array(TextureSampleType::Float { filterable: true }),
                sampler(SamplerBindingType::Filtering),
            ),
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
        cursors: [0; 2],
        frame: 0,
        tiles_revision: 0,
        steady: SteadyLights::default(),
        owners: Vec::new(),
        fresh: vec![false; (TILES_PER_SIDE * TILES_PER_SIDE) as usize],
        waiting: Vec::new(),
        buffers: Default::default(),
    });
}

#[allow(clippy::too_many_arguments)]
fn light_surface_cache(
    mut lighting: ResMut<LightingGpu>,
    mut light_pictures: ResMut<LightPictures>,
    images: Res<RenderAssets<GpuImage>>,
    sdf: Res<SdfGpu>,
    surface: Option<Res<SurfaceCacheGpu>>,
    lights: Option<Res<PatinaLights>>,
    settings: Option<Res<PatinaSettings>>,
    (device, adapter): (Res<RenderDevice>, Res<RenderAdapter>),
    queue: Res<RenderQueue>,
    pipeline_cache: Res<PipelineCache>,
    views: Query<&Patina>,
    mut ctx: RenderContext,
) {
    // Nobody sees it.
    if views.is_empty() {
        return;
    }
    let (Some(surface), Some(lights)) = (surface, lights) else { return };
    // The cache light is one for all views: the highest counts.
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
    let tiles = sdf.tiles();
    if tiles.is_empty() {
        return;
    }
    let (near, coarse) = tiles.split_at(sdf.near_tiles());
    let lighting = &mut *lighting;
    // The pictures of the lights. Where the surfaces do not get them the bounce does not either.
    let mut light_data = lights.lights.clone();
    if lights.pictures.iter().any(Option::is_some) && crate::light_patterns::are_drawn(&device, &adapter) {
        let (layers, new) = light_pictures.update(&lights.pictures, &images, &pipeline_cache, &mut ctx);
        for (light, layer) in light_data.iter_mut().zip(layers) {
            light.picture[3] = layer;
        }
        if new {
            // It was a plain light until now, or it had another picture: what bounced is to forget.
            lighting.steady = SteadyLights::default();
        }
    }
    let still = lighting.steady.follow(&lights);
    let place = |tile: u32| {
        let [x, y] = sdf.atlas_tile(tile);
        (y * TILES_PER_SIDE + x) as usize
    };
    if lighting.tiles_revision != sdf.tiles_revision() {
        lighting.tiles_revision = sdf.tiles_revision();
        note_fresh_tiles(tiles, |tile| sdf.atlas_tile(tile), |tile| sdf.tile_owner(tile), &mut lighting.owners, &mut lighting.fresh);
        // (Made again and not added to: the cards may have other numbers.)
        let fresh = &lighting.fresh;
        lighting.waiting.clear();
        lighting.waiting.extend(tiles.iter().copied().filter(|&tile| fresh[place(tile)]));
    }
    let fresh = &mut lighting.fresh;
    let batch = tiles_of_the_frame([near, coarse], tiles_per_frame, &mut lighting.cursors, &mut lighting.waiting, |tile| std::mem::take(&mut fresh[place(tile)]));
    let count = batch.len();
    lighting.frame = lighting.frame.wrapping_add(1);

    let pre_exposure = settings.as_ref().map(|s| s.cached_lighting_pre_exposure()).unwrap_or(1.0 / 16.0);
    let trace_scale = settings.as_ref().map(|s| s.trace_distance_scale).unwrap_or(1.0);
    let turns = turns([near.len(), coarse.len()], tiles_per_frame);
    let params = GpuLightingParams {
        counts: [lights.lights.len() as u32, count as u32, lighting.frame, radiosity_updates(near.len(), turns[0], still)],
        // Shadow bias: one voxel of the finest clipmap of the global SDF. The shader takes a larger
        // one where the voxels are larger.
        values: [pre_exposure, 2.0 * units::GLOBAL_SDF_CLIPMAP_EXTENT / 192.0, 50.0 * trace_scale, radiosity_updates(coarse.len(), turns[1], still) as f32],
        sky: lights.sky,
    };
    let [params_buffer, lights_buffer, tiles_buffer] = &mut lighting.buffers;
    if light_data.is_empty() {
        light_data.push(GpuLight::default());
    }
    write(&device, &queue, params_buffer, "patina_lighting_params", BufferUsages::UNIFORM, bytemuck::bytes_of(&params));
    write(&device, &queue, lights_buffer, "patina_lighting_lights", BufferUsages::STORAGE, bytemuck::cast_slice(&light_data));
    write(&device, &queue, tiles_buffer, "patina_lighting_tiles", BufferUsages::STORAGE, bytemuck::cast_slice(&batch));
    let [Some(params_buffer), Some(lights_buffer), Some(tiles_buffer)] = &lighting.buffers else { return };
    let layout = |i: usize| pipeline_cache.get_bind_group_layout(&lighting.layouts[i]);
    let direct_group = device.create_bind_group(
        "patina_lighting_direct",
        &layout(0),
        &BindGroupEntries::sequential((
            params_buffer.as_entire_binding(),
            lights_buffer.as_entire_binding(),
            tiles_buffer.as_entire_binding(),
            direct_view,
            &light_pictures.view,
            &light_pictures.sampler,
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
    let recorder = ctx.diagnostic_recorder();
    let recorder = recorder.as_deref();
    let encoder = ctx.command_encoder();
    let span = recorder.time_span(encoder, "patina_surface_cache_lighting");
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
    span.end(encoder);
}

/// Clouds have no shadow in the GI: the sun is dimmed by the average part that
/// they stop. With cloud shadows off (`r.clouds.shadows` = 0) it is not dimmed.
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
        IntoSystem::into_system(light_surface_cache).initialize(&mut World::new());
    }

    /// The uv of a picture in the cache (`light_picture`) are those of the surfaces on screen
    /// (`spot_light_picture` in `bevy_pbr`), which has the matrix of the light and not its axes.
    #[test]
    fn the_cache_sees_the_picture_where_the_surfaces_do() {
        let light = GlobalTransform::from(Transform::from_xyz(1.0, -2.0, 3.0).looking_to(Vec3::new(0.8, 0.3, -0.5), crate::axes::UP));
        let tangent = 0.6f32.tan();
        let on_screen = |point: Vec3| {
            let local = light.affine().inverse().transform_point3(point);
            local.truncate() / (local.z * tangent) * 0.5 + 0.5
        };
        let in_cache = |point: Vec3| {
            let (from_light, forward, top) = (point - light.translation(), light.forward().as_vec3(), light.up().as_vec3());
            0.5 - 0.5 * Vec2::new(from_light.dot(forward.cross(top)), from_light.dot(top)) / (from_light.dot(forward) * tangent)
        };
        let ahead = light.translation() + 5.0 * light.forward().as_vec3();
        for point in [ahead, ahead + Vec3::new(0.2, 1.0, 0.4), ahead + Vec3::new(-0.7, -1.3, 0.1)] {
            assert!(on_screen(point).abs_diff_eq(in_cache(point), 1e-5), "{} {}", on_screen(point), in_cache(point));
        }
        assert!(on_screen(ahead).abs_diff_eq(Vec2::splat(0.5), 1e-5), "the axis of the cone is the middle of the picture");
        // As who stands at the light sees it: what is on their right is on the right of the picture.
        let right = ahead + crate::axes::look_right(light.rotation());
        assert!(on_screen(right).x > 0.6 && (on_screen(right).y - 0.5).abs() < 1e-5);
        assert!(on_screen(ahead + light.up().as_vec3()).y < 0.4, "the first row of a picture is its top");
        // The sides of the picture touch the edge of the cone.
        let edge = ahead + 5.0 * tangent * crate::axes::look_right(light.rotation());
        assert!((on_screen(edge).x - 1.0).abs() < 1e-5);
    }

    /// The lights of a level with a sun at `degrees` over the horizon, and a camera with or
    /// without the atmosphere.
    fn lights_under(degrees: f32, sky: bool) -> PatinaLights {
        let mut world = World::new();
        world.init_resource::<PatinaLights>();
        world.insert_resource(GlobalAmbientLight { brightness: 0.0, ..default() });
        let mut media = Assets::<ScatteringMedium>::default();
        let planet = Atmosphere::earth(media.add(ScatteringMedium::default()));
        world.insert_resource(media);
        world.spawn((GlobalTransform::from_translation(crate::axes::DOWN * planet.inner_radius), planet));
        let (sin, cos) = degrees.to_radians().sin_cos();
        let sun = Transform::from_rotation(crate::axes::look(-Vec3::new(cos, 0.0, sin)));
        let light = DirectionalLight { illuminance: 100_000.0, ..default() };
        world.spawn((light, GlobalTransform::from(sun), InheritedVisibility::VISIBLE));
        let camera = world.spawn((Patina::default(), Camera::default(), GlobalTransform::from_xyz(300.0, 0.0, 50.0))).id();
        if sky {
            world.entity_mut(camera).insert(AtmosphereSettings::default());
        }
        world.run_system_cached(gather_lights).unwrap();
        world.resource::<PatinaLights>().clone()
    }

    #[test]
    fn the_sun_of_the_cache_comes_through_the_air_of_the_view() {
        let color = |lights: &PatinaLights| Vec3::from_slice(&lights.lights[0].color[..3]);
        // Without an atmosphere all of it, to the bit, however low.
        for degrees in [90.0, 3.0, -20.0] {
            assert_eq!(color(&lights_under(degrees, false)), Vec3::splat(100_000.0), "{degrees}");
        }
        let (noon, evening, night) = (lights_under(90.0, true), lights_under(3.0, true), lights_under(-20.0, true));
        assert!(color(&noon).distance(Vec3::new(91_800.0, 82_000.0, 66_500.0)) < 500.0, "{}", color(&noon));
        assert!(color(&evening).x < 35_000.0 && color(&evening).z < 1000.0, "{}", color(&evening));
        assert_eq!(color(&night), Vec3::ZERO);
        // The limit of the rays is that of the sun the cache has: a white surface in it fits.
        for lights in [noon, evening, night] {
            assert!(lights.sky[3] >= color(&lights).max_element() / std::f32::consts::PI);
        }
    }
}

#[cfg(test)]
mod radiosity_tests {
    use super::*;

    #[test]
    fn the_average_is_long_only_while_the_lights_stand_still() {
        // A small level: every tile at every frame.
        assert_eq!(radiosity_updates(1500, TILES_PER_FRAME, 0), RADIOSITY_UPDATES);
        assert_eq!(radiosity_updates(1500, TILES_PER_FRAME, 40), 20);
        assert_eq!(radiosity_updates(1500, TILES_PER_FRAME, 10_000), RADIOSITY_MOST_UPDATES);
        // A full atlas: a tile every 32 frames, no slower to answer than it was.
        let full = (TILES_PER_SIDE * TILES_PER_SIDE) as usize;
        assert_eq!(radiosity_updates(full, TILES_PER_FRAME, 10_000), RADIOSITY_UPDATES);
        // Whatever the level, the average never covers more than the window.
        for tiles in [1, 2048, 2049, 9000, 30_000, full] {
            let frames_per_update = tiles.div_ceil(TILES_PER_FRAME) as u32;
            assert!(radiosity_updates(tiles, TILES_PER_FRAME, u32::MAX) * frames_per_update <= RADIOSITY_WINDOW, "{tiles}");
        }
        assert_eq!(radiosity_updates(0, 0, 0), RADIOSITY_UPDATES);
    }

    #[test]
    fn only_a_change_that_is_seen_starts_the_average_again() {
        let sun = |degrees: f32| GpuLight {
            position: [degrees.to_radians().cos(), 0.0, degrees.to_radians().sin(), 0.0],
            color: [100_000.0, 90_000.0, 80_000.0, 0.0],
            ..default()
        };
        let lamp = GpuLight { position: [2.0, 1.0, 0.0, 1.0], color: [5.0, 4.0, 3.0, 0.0], ..default() };
        let scene = |lights| PatinaLights { lights, sky: [0.1, 0.2, 0.3, 7.0], exposure: 1.0, ..default() };
        let mut steady = SteadyLights::default();
        let still = scene(vec![sun(40.0), lamp]);
        assert_eq!(steady.follow(&still), 0);
        assert_eq!((steady.follow(&still), steady.follow(&still)), (1, 2));
        // The limit of the rays follows the exposure: it is not the light.
        assert_eq!(steady.follow(&PatinaLights { sky: [0.1, 0.2, 0.3, 90.0], ..still.clone() }), 3);
        // The sun of a day that goes by, a hundredth of a degree a frame, then a degree away.
        assert_eq!(steady.follow(&scene(vec![sun(40.01), lamp])), 4);
        assert_eq!(steady.follow(&scene(vec![sun(41.5), lamp])), 0);
        // A lamp that goes off, that moves, that dims.
        for changed in [
            scene(vec![sun(41.5)]),
            scene(vec![sun(41.5), GpuLight { position: [2.5, 1.0, 0.0, 1.0], ..lamp }]),
            scene(vec![sun(41.5), GpuLight { color: [2.0, 1.5, 1.0, 0.0], ..lamp }]),
            // And one that gets a picture, or turns it.
            PatinaLights { pictures: vec![None, Some(AssetId::default())], ..scene(vec![sun(41.5), lamp]) },
            scene(vec![sun(41.5), GpuLight { picture: [0.0, 0.6, 0.8, 0.0], ..lamp }]),
            scene(vec![sun(41.5), GpuLight { picture: [0.0, 0.8, 0.6, 0.0], ..lamp }]),
        ] {
            assert_eq!(steady.follow(&changed), 0);
            assert_eq!(steady.follow(&changed), 1);
        }
    }

    /// The parser of WESL is stricter than the one of naga.
    #[test]
    fn the_shader_is_wesl() {
        if let Err(error) = wgsl_parse::parse_str(include_str!("shaders/lighting.wesl")) {
            panic!("{error}");
        }
    }

    #[test]
    fn a_place_that_changes_card_forgets_its_light() {
        let mut owners = Vec::new();
        let mut fresh = vec![false; (TILES_PER_SIDE * TILES_PER_SIDE) as usize];
        // Card 0 at column 0, card 1 at column 4; one tile each.
        let place = |tile: u32| [(tile >> 8) * 4 + (tile & 15), (tile >> 4) & 15];
        let owner = |tile: u32| 70 + (tile >> 8);
        note_fresh_tiles(&[0, 1 << 8], place, owner, &mut owners, &mut fresh);
        assert!(fresh[0] && fresh[4] && !fresh[1]);
        // The same cards: nothing to forget, also under other numbers.
        fresh.fill(false);
        note_fresh_tiles(&[0, 1 << 8], place, owner, &mut owners, &mut fresh);
        note_fresh_tiles(&[6 << 8, 5 << 8], |tile| [if tile >> 8 == 5 { 4 } else { 0 }, 0], |tile| if tile >> 8 == 5 { 71 } else { 70 }, &mut owners, &mut fresh);
        assert!(!fresh.contains(&true));
        // Card 1 goes to the place of card 0.
        note_fresh_tiles(&[1 << 8], |_| [0, 0], owner, &mut owners, &mut fresh);
        assert_eq!(fresh.iter().filter(|fresh| **fresh).count(), 1);
        assert!(fresh[0]);
    }

    #[test]
    fn what_has_just_come_is_lit_first_and_every_tile_once() {
        let tiles: Vec<u32> = (0..1000).map(|card| card << 8).collect();
        let mut fresh = vec![false; 1000];
        let mut waiting: Vec<u32> = (500..600).map(|card| card << 8).collect();
        for &tile in &waiting {
            fresh[(tile >> 8) as usize] = true;
        }
        let mut cursor = [0; 2];
        let mut frame = |waiting: &mut Vec<u32>, cursor: &mut [usize; 2], most: usize| tiles_of_the_frame([&tiles, &[]], most, cursor, waiting, |tile| std::mem::take(&mut fresh[(tile >> 8) as usize]));
        // 64 a frame: 48 of those that wait, 16 in turn.
        let batch = frame(&mut waiting, &mut cursor, 64);
        assert_eq!((batch.len(), waiting.len(), cursor), (64, 52, [16, 0]));
        assert!(batch[..48].iter().enumerate().all(|(at, tile)| *tile == ((500 + at as u32) << 8) | FRESH_TILE));
        assert!(batch[48..].iter().all(|tile| tile & FRESH_TILE == 0));
        frame(&mut waiting, &mut cursor, 64);
        frame(&mut waiting, &mut cursor, 64);
        assert!(waiting.is_empty());
        // The turn meets a tile lit first in the same frame: once all the same.
        let mut waiting = vec![10 << 8, 11 << 8];
        let mut cursor = [9, 0];
        let batch = frame(&mut waiting, &mut cursor, 8);
        let once: HashSet<u32> = batch.iter().map(|tile| tile & !FRESH_TILE).collect();
        assert_eq!((batch.len(), once.len(), cursor), (8, 8, [17, 0]));
        // A small level: everything at every frame, in whatever order.
        let mut waiting: Vec<u32> = tiles.clone();
        assert_eq!(frame(&mut waiting, &mut cursor, 2048).len(), 1000);
        assert!(waiting.is_empty());
    }

    /// The ground of a kilometre has thousands of coarse tiles: what is near is lit as often as
    /// without them, or almost.
    #[test]
    fn coarse_cards_have_a_small_part_of_the_turn() {
        use crate::patina::lists::COARSE_TILE;
        let near: Vec<u32> = (0..2000).map(|card| card << 8).collect();
        let coarse: Vec<u32> = (2000..6352).map(|card| card << 8 | COARSE_TILE).collect();
        let mut cursors = [0; 2];
        let mut frame = |near: &[u32], coarse: &[u32], waiting: &mut Vec<u32>| {
            let batch = tiles_of_the_frame([near, coarse], TILES_PER_FRAME, &mut cursors, waiting, |_| false);
            let once: HashSet<u32> = batch.iter().copied().collect();
            assert_eq!(once.len(), batch.len(), "each once");
            let of_coarse = batch.iter().filter(|tile| **tile & COARSE_TILE != 0).count();
            [batch.len() - of_coarse, of_coarse]
        };
        let none = &mut Vec::new();
        assert_eq!(frame(&near, &coarse, none), [1792, 256]);
        assert_eq!(turns([2000, 4352], TILES_PER_FRAME), [1792, 256]);
        // Few near ones: all of them, and the rest is for the others.
        assert_eq!(frame(&near[..500], &coarse, none), [500, 1548]);
        // All fit, whatever waits: all of them, each once.
        assert_eq!(frame(&near[..500], &coarse[..700], none), [500, 700]);
        assert_eq!(frame(&near[..500], &coarse[..700], &mut near[..400].to_vec()), [500, 700]);
        assert_eq!(frame(&near[..500], &coarse[..700], &mut coarse[..650].to_vec()), [500, 700]);
        assert_eq!(frame(&[], &coarse, none), [0, TILES_PER_FRAME]);
        assert_eq!(frame(&near, &[], none), [2000, 0]);
        // What waits comes first, of either kind, and leaves a quarter for the turn.
        assert_eq!(frame(&near, &coarse, &mut coarse.clone()), [448, 1600]);
        // The average of each goes with how often it is lit: near the lights it is as quick as ever.
        assert_eq!(radiosity_updates(2000, 1792, 10_000), RADIOSITY_MOST_UPDATES);
        assert_eq!(radiosity_updates(4352, 256, 10_000), RADIOSITY_WINDOW / 17);
    }
}

#[cfg(test)]
mod global_key_tests {
    use super::*;

    #[test]
    fn emissive_reaches_the_cache_as_radiance() {
        // Bevy's default exposure (EV 9.7): an emissive of 1, white on screen, is
        // about a thousand nits; in the cache, times its pre-exposure.
        let exposure = Exposure::default().exposure();
        let lights = PatinaLights { exposure, ..default() };
        let scale = lights.emissive_to_cache(1.0 / 16.0);
        assert!((scale - 1.0 / 16.0 / exposure).abs() < 1e-3, "{scale}");
        assert!(scale > 50.0, "{scale}");
        // Without a Patina camera seen yet: Bevy's default exposure.
        assert_eq!(PatinaLights::default().emissive_to_cache(1.0), 1.0 / exposure);
        // An emissive of 1 at the exposure of the view is not cut by the ray limit.
        assert!(lights.emissive_to_cache(1.0) <= ray_radiance_limit(exposure, 0.0));
    }

    #[test]
    fn the_ray_limit_never_cuts_the_bounce_of_the_sun() {
        // Sun at 40,000 lux, Bevy's exposure and that of a dark interior.
        for ev100 in [9.7, 5.0, 15.0] {
            let limit = ray_radiance_limit(Exposure { ev100 }.exposure(), 40_000.0);
            assert!(limit >= 40_000.0 / std::f32::consts::PI, "{ev100}: {limit}");
        }
    }

    #[test]
    fn global_lighting_changes_reset_the_radiance_cache() {
        let sun = GpuLight { position: [0.0, 1.0, 0.0, 0.0], color: [1.0; 4], ..default() };
        let lamp = GpuLight { position: [2.0, 1.0, 0.0, 1.0], color: [5.0, 4.0, 3.0, 0.0], ..default() };
        let base = PatinaLights { lights: vec![sun, lamp], sky: [0.1, 0.2, 0.3, 0.0], exposure: 1.0, ..default() };
        // A local light that moves: the cache stays.
        let mut moved = base.clone();
        moved.lights[1].position[0] = 5.0;
        assert!(moved.same_global_light(&base));
        // And when the exposure changes, which the limit of the rays follows.
        let mut opened = base.clone();
        opened.sky[3] = 9.0;
        assert!(opened.same_global_light(&base));
        // Colour, sun, sky, lights on or off: the cache restarts.
        let mut recolored = base.clone();
        recolored.lights[1].color[0] = 0.0;
        assert!(!recolored.same_global_light(&base));
        let mut sunset = base.clone();
        sunset.lights[0].position = [0.0, 0.2, 1.0, 0.0];
        assert!(!sunset.same_global_light(&base));
        let mut pattern = base.clone();
        pattern.pictures = vec![None, Some(AssetId::default())];
        assert!(!pattern.same_global_light(&base));
        let mut sky = base.clone();
        sky.sky[2] = 1.0;
        assert!(!sky.same_global_light(&base));
        let mut off = base.clone();
        off.lights.pop();
        assert!(!off.same_global_light(&base));
        // A lamp in the place of the sun, with its colour.
        let mut lamps = base.clone();
        lamps.lights[0].position[3] = 1.0;
        assert!(!lamps.same_global_light(&base));
    }

    #[test]
    fn a_light_without_light_is_the_same_wherever_it_is() {
        let scene = |light: GpuLight| PatinaLights { lights: vec![light], exposure: 1.0, ..default() };
        let sun = |to_light: Vec3, through: f32| scene(GpuLight::directional(to_light, Vec3::splat(100_000.0), Vec3::splat(through)));
        let same = |a: &PatinaLights, b: &PatinaLights| {
            let mut steady = SteadyLights::default();
            steady.follow(a);
            let still = steady.follow(b) > 0;
            assert_eq!(still, b.same_global_light(a));
            still
        };
        // Night, and the sun goes on under the level.
        assert!(same(&sun(Vec3::NEG_Z, 0.0), &sun(Vec3::NEG_X, 0.0)));
        // A sun that comes on or goes off, low as it is, is a change (from 5% of the whole up).
        assert!(!same(&sun(Vec3::X, 0.0), &sun(Vec3::X, 0.1)));
        assert!(!same(&sun(Vec3::X, 0.1), &scene(GpuLight::directional(Vec3::X, Vec3::ZERO, Vec3::splat(0.1)))));
        // And so is one that has light, and is elsewhere.
        assert!(!same(&sun(Vec3::X, 0.1), &sun(Vec3::Y, 0.1)));
        // A dark lamp is not a dark sun.
        let lamp = GpuLight { position: [0.0, 0.0, 1.0, 1.0], ..default() };
        assert!(!same(&sun(Vec3::Z, 0.0), &scene(lamp)));
    }

    /// A day that goes by in the air of the engine's sky, down to the night.
    #[test]
    fn a_sun_that_crosses_the_sky_does_not_restart_the_light_at_every_frame() {
        let (atmosphere, medium) = (Atmosphere::earth(Handle::default()), ScatteringMedium::default());
        let air = Air::over(Vec3::ZERO, crate::axes::DOWN * atmosphere.inner_radius, &atmosphere, &medium, 40);
        // The Sky of a level also turns its sun off around the horizon; a light alone does not.
        let at = |degrees: f32, of_the_sky: bool| {
            let to_sun = Vec3::new(degrees.to_radians().cos(), 0.0, degrees.to_radians().sin());
            let above = if of_the_sky { crate::sky::sun_visibility(to_sun) } else { 1.0 } * 100_000.0;
            let sun = GpuLight::directional(to_sun, Vec3::splat(above), air.reaches_the_ground(to_sun, SunDisk::EARTH.angular_size));
            PatinaLights { lights: vec![sun], exposure: 1.0, ..default() }
        };
        // Restarts of the radiance cache and of the average of the radiosity, which are as many.
        let restarts = |from: f32, to: f32, frames_per_degree: f32, of_the_sky: bool| {
            let mut before = at(from, of_the_sky);
            let mut steady = SteadyLights::default();
            steady.follow(&before);
            let (mut cache, mut average) = (0, 0);
            for frame in 1..=((from - to) * frames_per_degree).round() as u32 {
                let now = at(from - frame as f32 / frames_per_degree, of_the_sky);
                if !now.same_global_light(&before) {
                    before = now.clone();
                    cache += 1;
                }
                average += u32::from(steady.follow(&now) == 0);
            }
            assert_eq!(cache, average);
            cache
        };
        for of_the_sky in [true, false] {
            // A day of ten minutes, and one ten times slower: as many, for the same way.
            for frames_per_degree in [100.0, 1000.0] {
                let times = |from, to| restarts(from, to, frames_per_degree, of_the_sky);
                let (high, low, setting, night) = (times(60.0, 10.0), times(10.0, 2.0), times(2.0, -1.5), times(-1.5, -10.0));
                let all = format!("{of_the_sky} {frames_per_degree}: {high} {low} {setting} {night}");
                // Once a degree, a few more while it sets, and at night none.
                assert!((45..=55).contains(&high) && low <= 12 && setting <= 10 && night == 0, "{all}");
            }
        }
    }
}
