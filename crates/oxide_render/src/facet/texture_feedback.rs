//! Which mip of their textures the materials that Facet draws need
//! (`texture_streaming`): measured by the GPU on the visibility buffer.
//!
//! A pixel out of 8×8 works out how much of the texture is in it, as the material pass does,
//! and leaves the least for each material in a buffer; the pixel changes at every frame, so
//! in 64 frames they are all seen. The buffer comes back a few frames later. It is a pass
//! of its own because a write in the material pass would take away its early depth test.

use std::collections::VecDeque;

use bevy::prelude::*;
use bevy::render::render_resource::binding_types::*;
use bevy::render::render_resource::*;
use bevy::render::renderer::{RenderContext, RenderDevice};

use super::material::FacetMaterials;
use super::readback::ReadbackRing;
use crate::texture_streaming::{FEEDBACK_STEP, TextureStreamer};

/// Materials that are measured: the textures of the ones beyond keep all their mips.
/// `NEEDS` in `facet.wesl`.
const MATERIALS: usize = 4096;
/// The needs, and the number of the frame before them.
const BYTES: u64 = (1 + MATERIALS as u64) * 4;
/// The need as an integer, larger for a finer mip: 0 is a material that is not in view
/// (`texture_need` in `facet.wesl`).
const SCALE: f32 = 256.0;
const ORIGIN: f32 = 64.0;

/// `FeedbackMaterial` in `facet.wesl`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
struct GpuFeedbackMaterial {
    uv_x: [f32; 2],
    uv_y: [f32; 2],
    uv_offset: [f32; 2],
    /// The shape of its texture: a square of the UVs times this is a square of texels.
    aspect: f32,
    _pad: u32,
    /// The numbers of the textures that are virtual, packed.
    virtual_textures: [u32; 2],
}

/// The textures of each material of a frame.
type Asked = Vec<Vec<AssetId<Image>>>;

#[derive(Resource, Default)]
pub(crate) struct TextureFeedback {
    needs: Option<Buffer>,
    /// The number of this frame, as the readback finds it.
    stamp: Option<Buffer>,
    pub(super) bind_group: Option<BindGroup>,
    ring: Option<ReadbackRing>,
    asked: VecDeque<(u32, Asked)>,
    frame: u32,
    /// The needs of this frame were cleared, or already copied for the reading.
    cleared: bool,
    copied: bool,
}

pub(crate) fn layout() -> BindGroupLayoutDescriptor {
    BindGroupLayoutDescriptor::new(
        "facet_texture_feedback_layout",
        &BindGroupLayoutEntries::with_indices(
            ShaderStages::COMPUTE,
            ((40, storage_buffer_read_only_sized(false, None)), (41, storage_buffer_sized(false, None))),
        ),
    )
}

/// The materials of this frame whose textures stream.
pub(crate) fn prepare(
    mut feedback: ResMut<TextureFeedback>,
    materials: Res<FacetMaterials>,
    extracted: Res<super::material::ExtractedMaterials>,
    mut streamer: Option<ResMut<TextureStreamer>>,
    tiles: Option<Res<crate::virtual_texture::stream::TileStreamer>>,
    pipeline_cache: Res<PipelineCache>,
    device: Res<RenderDevice>,
) {
    let feedback = &mut *feedback;
    (feedback.cleared, feedback.copied, feedback.bind_group) = (false, false, None);
    let Some(streamer) = streamer.as_mut() else { return };
    let mut asked = Asked::new();
    let mut gpu = Vec::new();
    let mut any_tiles = false;
    for (transform, textures) in materials.standard_textures(&extracted) {
        let numbers = textures.map(|texture| texture.zip(tiles.as_ref()).map_or(0, |(id, tiles)| tiles.index(id)));
        any_tiles |= numbers != [0; 5];
        let textures: Vec<_> = textures.into_iter().flatten().filter(|id| streamer.streams(id)).collect();
        if gpu.len() == MATERIALS {
            textures.into_iter().for_each(|id| streamer.saw(id, f32::NEG_INFINITY));
            continue;
        }
        let aspect = textures.first().and_then(|id| streamer.aspect(id)).unwrap_or(1.0);
        gpu.push(GpuFeedbackMaterial {
            uv_x: transform.matrix2.x_axis.to_array(),
            uv_y: transform.matrix2.y_axis.to_array(),
            uv_offset: transform.translation.to_array(),
            aspect,
            _pad: 0,
            virtual_textures: crate::virtual_texture::stream::pack(numbers),
        });
        asked.push(textures);
    }
    if asked.iter().all(Vec::is_empty) && !any_tiles {
        return;
    }
    feedback.frame = feedback.frame.wrapping_add(1);
    let needs = feedback.needs.get_or_insert_with(|| {
        device.create_buffer(&BufferDescriptor {
            label: Some("facet_texture_needs"),
            size: MATERIALS as u64 * 4,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_SRC | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    });
    let buffer = |label, contents: &[u8], usage| device.create_buffer_with_data(&BufferInitDescriptor { label: Some(label), contents, usage });
    let slots = buffer("facet_texture_feedback_materials", bytemuck::cast_slice(&gpu), BufferUsages::STORAGE);
    feedback.stamp = Some(buffer("facet_texture_feedback_frame", &feedback.frame.to_le_bytes(), BufferUsages::COPY_SRC));
    feedback.bind_group = Some(device.create_bind_group(
        "facet_texture_feedback",
        &pipeline_cache.get_bind_group_layout(&layout()),
        &BindGroupEntries::with_indices(((40, slots.as_entire_binding()), (41, needs.as_entire_binding()))),
    ));
    feedback.ring.get_or_insert_with(|| ReadbackRing::new(&device, "facet_texture_feedback_readback", BYTES, 3));
    feedback.asked.push_back((feedback.frame, asked));
    // A frame whose copy found no free buffer never comes back.
    while feedback.asked.len() > 16 {
        feedback.asked.pop_front();
    }
}

impl TextureFeedback {
    /// The pixel of each square that is looked at in this frame.
    pub(super) fn pixel(&self) -> [u32; 2] {
        pixel_of(self.frame)
    }

    /// Before the first view of the frame that measures: forgets the frame before.
    pub(super) fn clear(&mut self, ctx: &mut RenderContext) {
        if !std::mem::replace(&mut self.cleared, true)
            && let Some(needs) = &self.needs
        {
            ctx.command_encoder().clear_buffer(needs, 0, None);
        }
    }

    /// After a view: only the first one of the frame is read back, the others add to the
    /// needs of the next frames.
    pub(super) fn copy(&mut self, ctx: &mut RenderContext) {
        let (Some(needs), Some(stamp), Some(ring)) = (&self.needs, &self.stamp, &mut self.ring) else { return };
        if self.bind_group.is_none() || !self.cleared || std::mem::replace(&mut self.copied, true) {
            return;
        }
        ring.copy(ctx, |ctx, destination| {
            let encoder = ctx.command_encoder();
            encoder.copy_buffer_to_buffer(stamp, 0, destination, 0, Some(4));
            encoder.copy_buffer_to_buffer(needs, 0, destination, 4, Some(MATERIALS as u64 * 4));
        });
    }
}

/// After the frame: tells the streaming what the readings that arrived say.
pub(crate) fn read(mut feedback: ResMut<TextureFeedback>, streamer: Option<ResMut<TextureStreamer>>, device: Res<RenderDevice>) {
    let feedback = &mut *feedback;
    let (Some(ring), Some(mut streamer)) = (feedback.ring.as_mut(), streamer) else { return };
    for bytes in ring.poll(&device) {
        let words: Vec<u32> = bytemuck::pod_collect_to_vec(&bytes);
        let Some(at) = feedback.asked.iter().position(|(frame, _)| *frame == words[0]) else { continue };
        let Some((_, asked)) = feedback.asked.remove(at) else { continue };
        for (textures, &need) in asked.iter().zip(&words[1..]) {
            if let Some(need) = need_of(need) {
                textures.iter().for_each(|&id| streamer.saw(id, need));
            }
        }
    }
}

fn need_of(word: u32) -> Option<f32> {
    (word != 0).then(|| ORIGIN - word as f32 / SCALE)
}

/// All the pixels of a square in as many frames, each far from the one before.
fn pixel_of(frame: u32) -> [u32; 2] {
    let k = frame.wrapping_mul(37) % (FEEDBACK_STEP * FEEDBACK_STEP);
    [k % FEEDBACK_STEP, k / FEEDBACK_STEP]
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// What the shaders of Facet take from Bevy, enough to check them without a GPU. What
    /// they take from the ground comes as it is.
    const FROM_BEVY: &str = "
        struct View {
            clip_from_world: mat4x4<f32>, unjittered_clip_from_world: mat4x4<f32>, world_from_clip: mat4x4<f32>,
            world_from_view: mat4x4<f32>, view_from_world: mat4x4<f32>, clip_from_view: mat4x4<f32>, world_position: vec3<f32>, viewport: vec4<f32>,
            frustum: array<vec4<f32>, 6>, frame_count: u32, mip_bias: f32,
        }
        struct FullscreenVertexOutput { @builtin(position) position: vec4<f32>, @location(0) uv: vec2<f32> }
        const DEFERRED_FLAGS_UNLIT_BIT: u32 = 1u;
        const DEFERRED_FLAGS_FOG_ENABLED_BIT: u32 = 2u;
        const DEFERRED_MESH_FLAGS_SHADOW_RECEIVER_BIT: u32 = 4u;
        fn pack_24bit_normal_and_flags(normal: vec2<f32>, flags: u32) -> u32 { return u32(normal.x) | flags; }
        fn pack_unorm4x8_(values: vec4<f32>) -> u32 { return pack4x8unorm(values); }
        fn vec3_to_rgb9e5_(rgb: vec3<f32>) -> u32 { return u32(rgb.x); }
        fn octahedral_encode(v: vec3<f32>) -> vec2<f32> { return v.xy; }
    ";

    #[test]
    fn the_shaders_of_facet_are_valid() {
        validate(include_str!("shaders/facet.wesl"));
        validate(include_str!("shaders/cull.wesl"));
    }

    /// Checks a module of Facet with what it imports, as it draws for the cameras and the
    /// shadow maps and as it draws into the pages of a virtual shadow map.
    pub(crate) fn validate(source: &str) {
        wgsl_parse::parse_str(source).unwrap_or_else(|error| panic!("{error}"));
        for virtual_shadows in [false, true] {
            let frame = if virtual_shadows { include_str!("../virtual_shadows/frame.wesl") } else { "" };
            let source = format!("{frame}\n{}", crate::virtual_texture::plain_for(source, false, virtual_shadows));
            let (mut enable, mut body, mut importing) = (String::new(), String::new(), false);
            for line in source.lines() {
                importing |= line.starts_with("import ");
                let to = if line.starts_with("enable ") { &mut enable } else { &mut body };
                if !importing {
                    to.push_str(line);
                }
                to.push('\n');
                importing &= !line.ends_with(';');
            }
            let ground = include_str!("../ground.wesl");
            let pages = crate::virtual_texture::plain(include_str!("../ground_pages.wesl"), false);
            let tiles = crate::virtual_texture::plain(include_str!("../virtual_texture/virtual_texture.wesl"), false);
            let source = format!("{enable}{FROM_BEVY}{ground}{pages}{tiles}{body}");
            let module = naga::front::wgsl::parse_str(&source).unwrap_or_else(|error| panic!("{}", error.emit_to_string(&source)));
            let mut validator = naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::all());
            validator.validate(&module).unwrap_or_else(|error| panic!("{}", error.emit_to_string(&source)));
        }
    }

    #[test]
    fn every_pixel_of_the_square_is_looked_at() {
        let seen: std::collections::HashSet<_> = (0..FEEDBACK_STEP * FEEDBACK_STEP).map(pixel_of).collect();
        assert_eq!(seen.len() as u32, FEEDBACK_STEP * FEEDBACK_STEP);
    }

    #[test]
    fn the_needs_come_back_as_they_were() {
        assert_eq!(need_of(0), None, "a material nobody sees");
        let word = |need: f32| ((ORIGIN - need) * SCALE) as u32;
        for need in [-14.0, -3.5, 0.0, 6.25] {
            assert!((need_of(word(need)).unwrap() - need).abs() < 1.0 / SCALE + 1e-6);
        }
    }

    #[test]
    fn the_systems_start() {
        IntoSystem::into_system(prepare).initialize(&mut World::new());
        IntoSystem::into_system(read).initialize(&mut World::new());
    }
}
