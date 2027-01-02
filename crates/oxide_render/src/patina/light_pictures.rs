//! Small copies of the pictures that spot lights project ([`crate::light_patterns`]), for the
//! light of the surface cache.
//!
//! The cache asks for the light of a texel of a card, a few centimetres to half a metre wide:
//! 64 texels across the cone are enough, and a small copy is an average, so the energy that
//! bounces is that of the picture whatever the size of the card. One texture with a layer for
//! each picture needs no array of bindings in the pass of the cache.
//!
//! A layer is drawn when its picture is new or has another texture. One that the game draws in
//! (a video, a camera) is copied at every frame.

use bevy::asset::{embedded_asset, load_embedded_asset};
use bevy::core_pipeline::FullscreenShader;
use bevy::prelude::*;
use bevy::render::render_asset::RenderAssets;
use bevy::render::render_resource::binding_types::{sampler, texture_2d};
use bevy::render::render_resource::*;
use bevy::render::renderer::{RenderContext, RenderDevice};
use bevy::render::texture::GpuImage;
use bevy::render::{RenderApp, RenderStartup};

/// Side of a copy, in texels.
const SIDE: u32 = 64;
const FORMAT: TextureFormat = TextureFormat::R8Unorm;

/// What a layer has: the picture, and the texture it was copied from.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Layer {
    image: AssetId<Image>,
    from: Option<TextureViewId>,
}

#[derive(Resource)]
pub(super) struct LightPictures {
    layout: BindGroupLayoutDescriptor,
    pipeline: CachedRenderPipelineId,
    pub view: TextureView,
    pub sampler: Sampler,
    targets: Vec<TextureView>,
    layers: Vec<Option<Layer>>,
}

pub(super) fn build(app: &mut App) {
    embedded_asset!(app, "shaders/light_pictures.wesl");
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
    render_app.add_systems(RenderStartup, init_light_pictures);
}

fn init_light_pictures(
    mut commands: Commands,
    device: Res<RenderDevice>,
    pipeline_cache: Res<PipelineCache>,
    fullscreen: Res<FullscreenShader>,
    asset_server: Res<AssetServer>,
) {
    let layout = BindGroupLayoutDescriptor::new(
        "patina_light_picture",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::FRAGMENT,
            (texture_2d(TextureSampleType::Float { filterable: true }), sampler(SamplerBindingType::Filtering)),
        ),
    );
    let pipeline = pipeline_cache.queue_render_pipeline(RenderPipelineDescriptor {
        label: Some("patina_light_picture".into()),
        layout: vec![layout.clone()],
        vertex: fullscreen.to_vertex_state(),
        fragment: Some(FragmentState {
            shader: load_embedded_asset!(asset_server.as_ref(), "shaders/light_pictures.wesl"),
            targets: vec![Some(ColorTargetState { format: FORMAT, blend: None, write_mask: ColorWrites::ALL })],
            ..default()
        }),
        ..default()
    });
    let count = super::lighting::MAX_LIGHTS as u32;
    let texture = device.create_texture(&TextureDescriptor {
        label: Some("patina_light_pictures"),
        size: Extent3d { width: SIDE, height: SIDE, depth_or_array_layers: count },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: FORMAT,
        usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let view = |dimension, base_array_layer, layers| {
        texture.create_view(&TextureViewDescriptor {
            label: Some("patina_light_pictures"),
            dimension: Some(dimension),
            base_array_layer,
            array_layer_count: Some(layers),
            ..default()
        })
    };
    commands.insert_resource(LightPictures {
        layout,
        pipeline,
        view: view(TextureViewDimension::D2Array, 0, count),
        sampler: device.create_sampler(&SamplerDescriptor {
            label: Some("patina_light_pictures"),
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..default()
        }),
        targets: (0..count).map(|layer| view(TextureViewDimension::D2, layer, 1)).collect(),
        layers: vec![None; count as usize],
    });
}

/// The layer of each picture that is wanted: the one it has, or a free one. Those that nobody
/// wants any more are free.
fn places(layers: &mut [Option<Layer>], wanted: &[Option<AssetId<Image>>]) -> Vec<Option<usize>> {
    for layer in layers.iter_mut() {
        if layer.is_some_and(|layer| !wanted.contains(&Some(layer.image))) {
            *layer = None;
        }
    }
    wanted
        .iter()
        .map(|image| {
            let image = (*image)?;
            let has = layers.iter().position(|layer| layer.is_some_and(|layer| layer.image == image));
            let place = has.or_else(|| layers.iter().position(Option::is_none))?;
            layers[place].get_or_insert(Layer { image, from: None });
            Some(place)
        })
        .collect()
}

impl LightPictures {
    /// Copies what is new of the pictures of the lights, and gives for each light its layer
    /// plus one (0: no picture, or not ready yet), and whether a picture came in this frame.
    pub fn update(
        &mut self,
        wanted: &[Option<AssetId<Image>>],
        images: &RenderAssets<GpuImage>,
        pipeline_cache: &PipelineCache,
        ctx: &mut RenderContext,
    ) -> (Vec<f32>, bool) {
        let places = places(&mut self.layers, wanted);
        let mut new = false;
        let Some(pipeline) = pipeline_cache.get_render_pipeline(self.pipeline) else { return (vec![0.0; wanted.len()], false) };
        let device = ctx.render_device().clone();
        let mut drawn = vec![false; self.layers.len()];
        let layers = places
            .into_iter()
            .map(|place| {
                let Some((place, layer)) = place.and_then(|place| Some((place, self.layers[place].as_mut()?))) else { return 0.0 };
                let Some(image) = images.get(layer.image).filter(|image| is_picture(image, &device)) else { return 0.0 };
                let from = Some(image.texture_view.id());
                let moves = image.texture_descriptor.usage.intersects(TextureUsages::RENDER_ATTACHMENT | TextureUsages::STORAGE_BINDING);
                if (moves || layer.from != from) && !drawn[place] {
                    new |= layer.from != from;
                    layer.from = from;
                    drawn[place] = true;
                    let group = device.create_bind_group(
                        "patina_light_picture",
                        &pipeline_cache.get_bind_group_layout(&self.layout),
                        &BindGroupEntries::sequential((&image.texture_view, &image.sampler)),
                    );
                    let mut pass = ctx.command_encoder().begin_render_pass(&RenderPassDescriptor {
                        label: Some("patina_light_picture"),
                        color_attachments: &[Some(RenderPassColorAttachment {
                            view: &self.targets[place],
                            depth_slice: None,
                            resolve_target: None,
                            ops: Operations { load: LoadOp::Clear(Default::default()), store: StoreOp::Store },
                        })],
                        depth_stencil_attachment: None,
                        timestamp_writes: None,
                        occlusion_query_set: None,
                        multiview_mask: None,
                    });
                    pass.set_pipeline(pipeline);
                    pass.set_bind_group(0, &group, &[]);
                    pass.draw(0..3, 0..1);
                }
                (place + 1) as f32
            })
            .collect();
        (layers, new)
    }
}

/// Whether the texture can be read as a picture: flat, in a format that filters.
fn is_picture(image: &GpuImage, device: &RenderDevice) -> bool {
    let texture = &image.texture_descriptor;
    texture.dimension == TextureDimension::D2
        && texture.size.depth_or_array_layers == 1
        && texture.sample_count == 1
        && matches!(texture.format.sample_type(None, Some(device.features())), Some(TextureSampleType::Float { filterable: true }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::asset::uuid::Uuid;

    #[test]
    fn the_systems_have_no_conflicts() {
        IntoSystem::into_system(init_light_pictures).initialize(&mut World::new());
    }

    #[test]
    fn a_picture_keeps_its_layer() {
        let image = |n: u128| AssetId::<Image>::Uuid { uuid: Uuid::from_u128(n) };
        let mut layers = vec![None; 3];
        // Two lights with the same picture share it, one without has none.
        assert_eq!(places(&mut layers, &[Some(image(1)), None, Some(image(2)), Some(image(1))]), [Some(0), None, Some(1), Some(0)]);
        layers[1].as_mut().unwrap().from = None;
        // The order of the lights changes, and the first picture goes: the second stays where it was.
        assert_eq!(places(&mut layers, &[Some(image(3)), Some(image(2))]), [Some(0), Some(1)]);
        assert_eq!(layers[0], Some(Layer { image: image(3), from: None }), "to be drawn again");
        // More pictures than layers: the last ones are plain lights.
        assert_eq!(places(&mut layers, &[Some(image(2)), Some(image(4)), Some(image(5)), Some(image(6))]), [Some(1), Some(0), Some(2), None]);
        assert_eq!(places(&mut layers, &[]), []);
        assert!(layers.iter().all(Option::is_none));
    }

    #[test]
    fn the_shader_is_valid() {
        let source = include_str!("shaders/light_pictures.wesl").replace("\r\n", "\n");
        assert!(source.contains(&format!("const SIDE: f32 = {SIDE}.0;")));
        if let Err(error) = wgsl_parse::parse_str(&source) {
            panic!("{error}");
        }
        let source: String = source.lines().filter(|line| !line.starts_with("import ")).map(|line| format!("{line}\n")).collect();
        let source = format!("struct FullscreenVertexOutput {{ @builtin(position) position: vec4<f32>, @location(0) uv: vec2<f32> }}\n{source}");
        let module = naga::front::wgsl::parse_str(&source).unwrap_or_else(|error| panic!("{}", error.emit_to_string(&source)));
        naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::all()).validate(&module).unwrap();
    }
}
