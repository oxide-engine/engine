//! Small copies of the pictures that spot lights project ([`crate::light_patterns`]), for the
//! light of the surface cache.
//!
//! The cache asks for the light of a texel of a card, a few centimetres to half a metre wide:
//! 64 texels across the cone are enough, and a small copy is an average, so the energy that
//! bounces is that of the picture whatever the size of the card. One texture with a layer for
//! each picture needs no array of bindings in the pass of the cache.
//!
//! A layer is drawn when its picture is new, has another texture or was written again: a file
//! imported a second time, or a video whose frames come from the processor ([`note_written`]).
//! One that the graphics card draws in (a camera) is copied at every frame.

use bevy::asset::{embedded_asset, load_embedded_asset};
use bevy::core_pipeline::FullscreenShader;
use bevy::pbr::decal::clustered::is_flat_picture;
use bevy::prelude::*;
use bevy::render::render_asset::{ExtractedAssets, RenderAssets};
use bevy::render::render_resource::binding_types::{sampler, texture_2d};
use bevy::render::render_resource::*;
use bevy::render::renderer::{RenderContext, RenderDevice};
use bevy::render::texture::GpuImage;
use bevy::render::{Render, RenderApp, RenderStartup, RenderSystems};

/// Side of a copy, in texels.
const SIDE: u32 = 64;
const FORMAT: TextureFormat = TextureFormat::R8Unorm;
/// Frames that a picture stays the same before a change of it is an event, and not one more frame
/// of a video: as many as the longest average of the radiosity.
const STILL: u32 = super::lighting::RADIOSITY_MOST_UPDATES;

/// What a layer has: the picture, and the texture it was copied from.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Layer {
    image: AssetId<Image>,
    from: Option<TextureViewId>,
    /// The texture is the same, and what is in it is not.
    written: bool,
    /// Frames since the picture changed.
    still: u32,
}

impl Layer {
    fn new(image: AssetId<Image>) -> Self {
        Self { image, from: None, written: false, still: u32::MAX }
    }

    /// The texture of the picture in this frame, `None` while there is none that can be read:
    /// whether to copy it, and whether the light that bounced until now is to forget. A video
    /// that plays would never let the average of that light begin.
    fn follow(&mut self, texture: Option<TextureViewId>, drawn_in: bool) -> (bool, bool) {
        let changed = self.from != texture || (self.written && texture.is_some());
        let forget = changed && self.still >= STILL;
        self.still = if changed { 0 } else { self.still.saturating_add(1) };
        self.from = texture;
        // A texture that is not there yet was not copied.
        self.written &= texture.is_none();
        (texture.is_some() && (changed || drawn_in), forget)
    }
}

#[derive(Resource)]
pub(super) struct LightPictures {
    layout: BindGroupLayoutDescriptor,
    pipeline: CachedRenderPipelineId,
    pub view: TextureView,
    pub sampler: Sampler,
    targets: Vec<TextureView>,
    layers: Vec<Option<Layer>>,
    /// Goes up when the light that bounced until now is to forget.
    pub revision: u32,
}

pub(super) fn build(app: &mut App) {
    embedded_asset!(app, "shaders/light_pictures.wesl");
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
    render_app
        .add_systems(RenderStartup, init_light_pictures)
        .add_systems(Render, note_written.in_set(RenderSystems::PrepareResources));
}

/// The pictures that came again from the main world. The list is that of a frame, and the light of
/// the cache is not drawn in all of them.
fn note_written(mut pictures: ResMut<LightPictures>, extracted: Res<ExtractedAssets<GpuImage>>) {
    if !extracted.added.is_empty() && pictures.layers.iter().any(Option::is_some) {
        mark_written(&mut pictures.layers, |image| extracted.added.contains(&image));
    }
}

fn mark_written(layers: &mut [Option<Layer>], written: impl Fn(AssetId<Image>) -> bool) {
    for layer in layers.iter_mut().flatten() {
        layer.written |= written(layer.image);
    }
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
        revision: 0,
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
            layers[place].get_or_insert(Layer::new(image));
            Some(place)
        })
        .collect()
}

impl LightPictures {
    /// Copies what is new of the pictures of the lights, and gives for each light its layer
    /// plus one (0: no picture, or not ready yet), and whether what bounced is to forget.
    pub fn update(
        &mut self,
        wanted: &[Option<AssetId<Image>>],
        images: &RenderAssets<GpuImage>,
        pipeline_cache: &PipelineCache,
        ctx: &mut RenderContext,
    ) -> (Vec<f32>, bool) {
        let places = places(&mut self.layers, wanted);
        let Some(pipeline) = pipeline_cache.get_render_pipeline(self.pipeline) else { return (vec![0.0; wanted.len()], false) };
        let device = ctx.render_device().clone();
        let mut new = false;
        for (layer, target) in self.layers.iter_mut().zip(&self.targets) {
            let Some(layer) = layer else { continue };
            // The same pictures that the surfaces on screen get.
            let image = images.get(layer.image).filter(|image| is_flat_picture(image, &device));
            let drawn_in = image.is_some_and(|image| {
                image.texture_descriptor.usage.intersects(TextureUsages::RENDER_ATTACHMENT | TextureUsages::STORAGE_BINDING)
            });
            let (copy, forget) = layer.follow(image.map(|image| image.texture_view.id()), drawn_in);
            new |= forget;
            let Some(image) = image.filter(|_| copy) else { continue };
            let group = device.create_bind_group(
                "patina_light_picture",
                &pipeline_cache.get_bind_group_layout(&self.layout),
                &BindGroupEntries::sequential((&image.texture_view, &image.sampler)),
            );
            let mut pass = ctx.command_encoder().begin_render_pass(&RenderPassDescriptor {
                label: Some("patina_light_picture"),
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: target,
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
        if new {
            self.revision = self.revision.wrapping_add(1);
        }
        let ready = |place: usize| self.layers[place].is_some_and(|layer| layer.from.is_some());
        (places.into_iter().map(|place| place.filter(|place| ready(*place)).map_or(0.0, |place| (place + 1) as f32)).collect(), new)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::asset::uuid::Uuid;

    #[test]
    fn the_systems_have_no_conflicts() {
        IntoSystem::into_system(init_light_pictures).initialize(&mut World::new());
        IntoSystem::into_system(note_written).initialize(&mut World::new());
    }

    #[test]
    fn a_picture_keeps_its_layer() {
        let image = |n: u128| AssetId::<Image>::Uuid { uuid: Uuid::from_u128(n) };
        let mut layers = vec![None; 3];
        // Two lights with the same picture share it, one without has none.
        assert_eq!(places(&mut layers, &[Some(image(1)), None, Some(image(2)), Some(image(1))]), [Some(0), None, Some(1), Some(0)]);
        // The order of the lights changes, and the first picture goes: the second stays where it was.
        assert_eq!(places(&mut layers, &[Some(image(3)), Some(image(2))]), [Some(0), Some(1)]);
        assert_eq!(layers[0], Some(Layer::new(image(3))), "to be drawn again");
        // More pictures than layers: the last ones are plain lights.
        assert_eq!(places(&mut layers, &[Some(image(2)), Some(image(4)), Some(image(5)), Some(image(6))]), [Some(1), Some(0), Some(2), None]);
        assert_eq!(places(&mut layers, &[]), []);
        assert!(layers.iter().all(Option::is_none));
    }

    /// The texture stays the same when a file of the same size is imported again, and when a video
    /// writes its frames in it.
    #[test]
    fn a_picture_written_again_is_copied_again() {
        let image = |n: u128| AssetId::<Image>::Uuid { uuid: Uuid::from_u128(n) };
        let mut layers = [Some(Layer::new(image(1))), None, Some(Layer::new(image(2)))];
        let texture = Some(TextureViewId::new());
        let first = |layers: &mut [Option<Layer>; 3], texture| layers[0].as_mut().unwrap().follow(texture, false);
        assert_eq!(first(&mut layers, None), (false, false), "it is loading");
        assert_eq!(first(&mut layers, texture), (true, true), "it was a plain light until now");
        for _ in 0..STILL {
            assert_eq!(first(&mut layers, texture), (false, false));
        }
        // The file changes. The texture may take some frames to be ready.
        mark_written(&mut layers, |written| written == image(1));
        assert!(!layers[2].unwrap().written, "the others stay");
        let mut waits = layers;
        assert_eq!(first(&mut layers, texture), (true, true));
        assert_eq!(first(&mut layers, texture), (false, false), "once");
        assert_eq!(first(&mut waits, None), (false, true), "a plain light in the meantime");
        assert_eq!(first(&mut waits, texture), (true, false));
        assert_eq!(first(&mut waits, texture), (false, false));
        // A video, with a frame of its own every third of ours: all are copied, and the average of
        // the light goes on.
        for _ in 0..STILL {
            mark_written(&mut layers, |_| true);
            assert_eq!(first(&mut layers, texture), (true, false));
            assert_eq!(first(&mut layers, texture), (false, false));
            assert_eq!(first(&mut layers, texture), (false, false));
        }
        // One that the graphics card draws in is copied always.
        assert_eq!(layers[0].as_mut().unwrap().follow(texture, true), (true, false));
        // And another texture is another picture.
        assert!(first(&mut layers, Some(TextureViewId::new())).0);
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
