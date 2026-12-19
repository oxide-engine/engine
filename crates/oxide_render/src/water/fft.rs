//! The waves of a surface on the GPU: an inverse FFT per cascade, every frame
//! (`fft.wesl`).
//!
//! The game world gives a [`GpuWaves`] per surface: the initial amplitudes
//! (made on the CPU by `oxide_water_core`, the same numbers the CPU query
//! uses), the time and the outputs to fill. The render world keeps the work
//! textures and runs the five passes once per frame, before the views draw.

use bevy::asset::{embedded_asset, load_embedded_asset};
use bevy::image::{ImageAddressMode, ImageFilterMode, ImageSampler, ImageSamplerDescriptor};
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy::render::render_asset::RenderAssets;
use bevy::render::render_resource::binding_types::{texture_2d_array, texture_storage_2d_array, uniform_buffer_sized};
use bevy::render::render_resource::*;
use bevy::render::renderer::{RenderDevice, RenderQueue};
use bevy::render::texture::GpuImage;
use bevy::render::{Extract, ExtractSchedule, Render, RenderApp, RenderStartup, RenderSystems};
use bevy::asset::RenderAssetUsages;
use bytemuck::{Pod, Zeroable};

/// The largest side of a cascade (the workgroup of the FFT).
pub const MAX_SIZE: u32 = 256;
/// At most this many cascades.
pub const MAX_CASCADES: u32 = 4;

/// The waves of one surface, for the GPU.
#[derive(Component, Clone, Debug)]
pub struct GpuWaves {
    /// `h0(k)` and `conj(h0(-k))` per sample: `Rgba32Float`, `size × size`,
    /// one layer per cascade.
    pub h0: Handle<Image>,
    /// Output: sideways x, sideways y, height (metres), turbulence (the
    /// Jacobian of the sideways motion with a memory, for the foam),
    /// `Rgba16Float` array.
    pub displacement: Handle<Image>,
    /// Output: slope x, slope y, dDx/dx, dDy/dy (to sharpen the slopes where
    /// the choppiness squeezes the water), `Rgba16Float` array.
    pub normals: Handle<Image>,
    pub size: u32,
    pub cascades: u32,
    /// Side of each cascade's tile, metres.
    pub lengths: [f32; 4],
    /// Seconds of the level's water clock.
    pub time: f32,
    /// Depth of the water for the speed of the waves, metres.
    pub depth: f32,
    pub choppiness: f32,
    /// Multiplies the height of every wave.
    pub scale: f32,
    /// How fast the turbulence climbs back to the Jacobian after the water
    /// folded, per second: lower, longer foam trails.
    pub foam_recovery: f32,
    /// Seconds of water time since the last frame (0 while paused).
    pub delta: f32,
}

impl GpuWaves {
    /// The textures of a surface with `cascades` cascades of `size²` samples,
    /// and the initial amplitudes `h0` (row by row, layer after layer).
    pub fn images(images: &mut Assets<Image>, size: u32, cascades: u32, h0: &[[f32; 4]]) -> (Handle<Image>, Handle<Image>, Handle<Image>) {
        let size = size.clamp(2, MAX_SIZE);
        let cascades = cascades.clamp(1, MAX_CASCADES);
        let extent = Extent3d { width: size, height: size, depth_or_array_layers: cascades };
        let mut bytes = Vec::with_capacity((size * size * cascades) as usize * 16);
        for value in h0.iter().take((size * size * cascades) as usize) {
            bytes.extend_from_slice(bytemuck::cast_slice(value));
        }
        bytes.resize((size * size * cascades) as usize * 16, 0);
        let mut h0 = Image::new(extent, TextureDimension::D2, bytes, TextureFormat::Rgba32Float, RenderAssetUsages::RENDER_WORLD);
        h0.texture_view_descriptor = Some(array_view());
        h0.sampler = ImageSampler::nearest();
        let output = || {
            let mut image = Image::new_fill(extent, TextureDimension::D2, &[0; 8], TextureFormat::Rgba16Float, RenderAssetUsages::RENDER_WORLD);
            image.texture_descriptor.usage = TextureUsages::TEXTURE_BINDING | TextureUsages::STORAGE_BINDING | TextureUsages::COPY_DST;
            image.texture_view_descriptor = Some(array_view());
            image.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
                address_mode_u: ImageAddressMode::Repeat,
                address_mode_v: ImageAddressMode::Repeat,
                mag_filter: ImageFilterMode::Linear,
                min_filter: ImageFilterMode::Linear,
                mipmap_filter: ImageFilterMode::Linear,
                anisotropy_clamp: 1,
                ..default()
            });
            image
        };
        (images.add(h0), images.add(output()), images.add(output()))
    }

    fn params(&self) -> GpuFftParams {
        let size = self.size.clamp(2, MAX_SIZE).next_power_of_two().min(MAX_SIZE);
        GpuFftParams {
            size: [size, size.trailing_zeros(), self.cascades.clamp(1, MAX_CASCADES), 0],
            lengths: self.lengths,
            wave: [self.time, self.depth.max(0.5), self.choppiness, self.scale],
            foam: [0.0, 0.0, self.foam_recovery.max(0.0), self.delta.clamp(0.0, 0.25)],
        }
    }
}

fn array_view() -> TextureViewDescriptor<'static> {
    TextureViewDescriptor { dimension: Some(TextureViewDimension::D2Array), ..default() }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, PartialEq, Debug)]
struct GpuFftParams {
    size: [u32; 4],
    lengths: [f32; 4],
    wave: [f32; 4],
    foam: [f32; 4],
}

pub(super) fn build(app: &mut App) {
    embedded_asset!(app, "fft.wesl");
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
    render_app
        .init_resource::<ExtractedWaves>()
        .init_resource::<FftWork>()
        .add_systems(RenderStartup, init_fft)
        .add_systems(ExtractSchedule, extract_waves)
        .add_systems(Render, run_fft.in_set(RenderSystems::PrepareBindGroups));
}

/// The surfaces of this frame.
#[derive(Resource, Default)]
struct ExtractedWaves(Vec<(Entity, GpuWaves)>);

fn extract_waves(mut extracted: ResMut<ExtractedWaves>, waves: Extract<Query<(Entity, &GpuWaves, &InheritedVisibility)>>) {
    extracted.0.clear();
    extracted.0.extend(waves.iter().filter(|(_, _, visible)| visible.get()).map(|(entity, waves, _)| (entity, waves.clone())));
}

#[derive(Resource)]
struct FftPipelines {
    spectrum_layout: BindGroupLayoutDescriptor,
    fft_layout: BindGroupLayoutDescriptor,
    assemble_layout: BindGroupLayoutDescriptor,
    keep_layout: BindGroupLayoutDescriptor,
    spectrum: CachedComputePipelineId,
    rows: CachedComputePipelineId,
    columns: CachedComputePipelineId,
    assemble: CachedComputePipelineId,
    keep: CachedComputePipelineId,
}

fn init_fft(mut commands: Commands, pipeline_cache: Res<PipelineCache>, asset_server: Res<AssetServer>) {
    let shader: Handle<Shader> = load_embedded_asset!(asset_server.as_ref(), "fft.wesl");
    let read = texture_2d_array(TextureSampleType::Float { filterable: false });
    let spectrum_layout = BindGroupLayoutDescriptor::new(
        "water_fft_spectrum",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE,
            (uniform_buffer_sized(false, None), read, texture_storage_2d_array(TextureFormat::Rgba32Float, StorageTextureAccess::WriteOnly)),
        ),
    );
    let fft_layout = BindGroupLayoutDescriptor::new(
        "water_fft_lines",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE,
            (uniform_buffer_sized(false, None), read, texture_storage_2d_array(TextureFormat::Rgba32Float, StorageTextureAccess::WriteOnly)),
        ),
    );
    let assemble_layout = BindGroupLayoutDescriptor::new(
        "water_fft_assemble",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE,
            (
                uniform_buffer_sized(false, None),
                read,
                read,
                texture_storage_2d_array(TextureFormat::Rgba16Float, StorageTextureAccess::WriteOnly),
                texture_storage_2d_array(TextureFormat::Rgba16Float, StorageTextureAccess::WriteOnly),
            ),
        ),
    );
    let keep_layout = BindGroupLayoutDescriptor::new(
        "water_fft_keep_foam",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE,
            (uniform_buffer_sized(false, None), read, texture_storage_2d_array(TextureFormat::R32Float, StorageTextureAccess::WriteOnly)),
        ),
    );
    let queue = |label: &'static str, layout: &BindGroupLayoutDescriptor, entry: &'static str, defs: &[&'static str]| {
        pipeline_cache.queue_compute_pipeline(ComputePipelineDescriptor {
            label: Some(label.into()),
            layout: vec![layout.clone()],
            shader: shader.clone(),
            shader_defs: defs.iter().map(|d| (*d).into()).collect(),
            entry_point: Some(entry.into()),
            ..default()
        })
    };
    let pipelines = FftPipelines {
        spectrum: queue("water_fft_spectrum", &spectrum_layout, "spectrum", &["SPECTRUM"]),
        rows: queue("water_fft_rows", &fft_layout, "rows", &["FFT", "ROWS"]),
        columns: queue("water_fft_columns", &fft_layout, "columns", &["FFT"]),
        assemble: queue("water_fft_assemble", &assemble_layout, "assemble", &["ASSEMBLE"]),
        keep: queue("water_fft_keep_foam", &keep_layout, "keep_foam", &["KEEP_FOAM"]),
        spectrum_layout,
        fft_layout,
        assemble_layout,
        keep_layout,
    };
    commands.insert_resource(pipelines);
}

/// The work textures of a surface: the fields (twice, to ping-pong) and the
/// foam of the last frame.
struct Work {
    size: u32,
    cascades: u32,
    a: TextureView,
    b: TextureView,
    a_storage: TextureView,
    b_storage: TextureView,
    history: TextureView,
    history_storage: TextureView,
}

#[derive(Resource, Default)]
struct FftWork(HashMap<Entity, Work>);

fn work(device: &RenderDevice, size: u32, cascades: u32) -> Work {
    let texture = |label: &'static str, layers: u32, format: TextureFormat| {
        device.create_texture(&TextureDescriptor {
            label: Some(label),
            size: Extent3d { width: size, height: size, depth_or_array_layers: layers },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::STORAGE_BINDING,
            view_formats: &[],
        })
    };
    let view = |texture: &Texture| texture.create_view(&TextureViewDescriptor { dimension: Some(TextureViewDimension::D2Array), ..default() });
    let a = texture("water_fft_a", cascades * 2, TextureFormat::Rgba32Float);
    let b = texture("water_fft_b", cascades * 2, TextureFormat::Rgba32Float);
    let history = texture("water_fft_foam", cascades, TextureFormat::R32Float);
    Work {
        size,
        cascades,
        a: view(&a),
        b: view(&b),
        a_storage: view(&a),
        b_storage: view(&b),
        history: view(&history),
        history_storage: view(&history),
    }
}

#[allow(clippy::too_many_arguments)]
fn run_fft(
    extracted: Res<ExtractedWaves>,
    pipelines: Option<Res<FftPipelines>>,
    pipeline_cache: Res<PipelineCache>,
    images: Res<RenderAssets<GpuImage>>,
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
    mut work_textures: ResMut<FftWork>,
) {
    let Some(pipelines) = pipelines else { return };
    work_textures.0.retain(|entity, _| extracted.0.iter().any(|(e, _)| e == entity));
    if extracted.0.is_empty() {
        return;
    }
    let (Some(spectrum), Some(rows), Some(columns), Some(assemble), Some(keep)) = (
        pipeline_cache.get_compute_pipeline(pipelines.spectrum),
        pipeline_cache.get_compute_pipeline(pipelines.rows),
        pipeline_cache.get_compute_pipeline(pipelines.columns),
        pipeline_cache.get_compute_pipeline(pipelines.assemble),
        pipeline_cache.get_compute_pipeline(pipelines.keep),
    ) else {
        return;
    };
    let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor { label: Some("water_fft") });
    for (entity, waves) in &extracted.0 {
        let (Some(h0), Some(displacement), Some(normals)) = (images.get(&waves.h0), images.get(&waves.displacement), images.get(&waves.normals)) else {
            continue;
        };
        let params = waves.params();
        let [size, _, cascades, _] = params.size;
        // The images must have the size the parameters say.
        if displacement.texture.width() != size || displacement.texture.depth_or_array_layers() != cascades {
            continue;
        }
        let work = work_textures.0.entry(*entity).or_insert_with(|| work(&device, size, cascades));
        if work.size != size || work.cascades != cascades {
            *work = self::work(&device, size, cascades);
        }
        let buffer = device.create_buffer_with_data(&BufferInitDescriptor {
            label: Some("water_fft_params"),
            contents: bytemuck::bytes_of(&params),
            usage: BufferUsages::UNIFORM,
        });
        let layout = |l: &BindGroupLayoutDescriptor| pipeline_cache.get_bind_group_layout(l);
        let spectrum_group = device.create_bind_group(
            "water_fft_spectrum",
            &layout(&pipelines.spectrum_layout),
            &BindGroupEntries::sequential((buffer.as_entire_binding(), &h0.texture_view, &work.a_storage)),
        );
        let rows_group = device.create_bind_group(
            "water_fft_rows",
            &layout(&pipelines.fft_layout),
            &BindGroupEntries::sequential((buffer.as_entire_binding(), &work.a, &work.b_storage)),
        );
        let columns_group = device.create_bind_group(
            "water_fft_columns",
            &layout(&pipelines.fft_layout),
            &BindGroupEntries::sequential((buffer.as_entire_binding(), &work.b, &work.a_storage)),
        );
        let assemble_group = device.create_bind_group(
            "water_fft_assemble",
            &layout(&pipelines.assemble_layout),
            &BindGroupEntries::sequential((buffer.as_entire_binding(), &work.a, &work.history, &displacement.texture_view, &normals.texture_view)),
        );
        let keep_group = device.create_bind_group(
            "water_fft_keep_foam",
            &layout(&pipelines.keep_layout),
            &BindGroupEntries::sequential((buffer.as_entire_binding(), &displacement.texture_view, &work.history_storage)),
        );
        let groups = size.div_ceil(8);
        // Separate passes: each reads what the previous one wrote.
        let mut pass = |label: &'static str, pipeline: &ComputePipeline, group: &BindGroup, dispatch: (u32, u32, u32)| {
            let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor { label: Some(label), timestamp_writes: None });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, group, &[]);
            pass.dispatch_workgroups(dispatch.0, dispatch.1, dispatch.2);
        };
        pass("water_fft_spectrum", spectrum, &spectrum_group, (groups, groups, cascades));
        pass("water_fft_rows", rows, &rows_group, (1, size, cascades * 2));
        pass("water_fft_columns", columns, &columns_group, (1, size, cascades * 2));
        pass("water_fft_assemble", assemble, &assemble_group, (groups, groups, cascades));
        pass("water_fft_keep_foam", keep, &keep_group, (groups, groups, cascades));
    }
    queue.submit([encoder.finish()]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn params_round_the_size_and_clamp() {
        let waves = GpuWaves {
            h0: Handle::default(),
            displacement: Handle::default(),
            normals: Handle::default(),
            size: 200,
            cascades: 9,
            lengths: [1.0; 4],
            time: 0.0,
            depth: 0.0,
            choppiness: 1.0,
            scale: 1.0,
            foam_recovery: 0.5,
            delta: 3.0,
        };
        let params = waves.params();
        assert_eq!(params.size, [256, 8, 4, 0]);
        assert_eq!(params.wave[1], 0.5);
        // A long hitch does not erase the foam in one frame.
        assert_eq!(params.foam[3], 0.25);
        assert_eq!(std::mem::size_of::<GpuFftParams>(), 64);
    }

    #[test]
    fn systems_have_compatible_access() {
        let mut world = World::new();
        world.insert_resource(bevy::render::MainWorld::default());
        IntoSystem::into_system(extract_waves).initialize(&mut world);
        IntoSystem::into_system(run_fft).initialize(&mut World::new());
        IntoSystem::into_system(init_fft).initialize(&mut World::new());
    }
}
