//! Pages drawn on the GPU: where they are drawn, and how they get to their atlas, compressed
//! or as they are.
//!
//! They are drawn side by side in three textures. A compute shader makes blocks of them in a
//! buffer (`compress.wesl`), and each page is copied from there to its slot.

use bevy::prelude::*;
use bevy::render::diagnostic::RecordDiagnostics;
use bevy::render::render_resource::binding_types::{storage_buffer_sized, texture_2d};
use bevy::render::render_resource::*;
use bevy::render::renderer::{RenderContext, RenderDevice};

use super::cache::SLOT;

/// Pages per side of the textures they are drawn in.
pub(crate) const SCRATCH_PAGES: u32 = 8;
/// Pages that can be drawn in a frame.
pub(crate) const MAX_PAGES: usize = (SCRATCH_PAGES * SCRATCH_PAGES) as usize;
/// Texels per side of those textures.
pub const SCRATCH_SIDE: u32 = SCRATCH_PAGES * SLOT;
/// `SIDE` in `compress.wesl`. A row of blocks is a multiple of the 256 bytes that copies want.
const SCRATCH_BLOCKS: u32 = SCRATCH_SIDE / 4;
const ROW_BYTES: u32 = SCRATCH_BLOCKS * 16;
const PART_BYTES: u64 = ROW_BYTES as u64 * SCRATCH_BLOCKS as u64;

/// Texels per side of a layer of an atlas.
pub(crate) const ATLAS_SIDE: u32 = 2048;
/// Slots per side of a layer.
pub(crate) const ATLAS_SLOTS: u32 = ATLAS_SIDE / SLOT;
pub(crate) const LAYER_SLOTS: u32 = ATLAS_SLOTS * ATLAS_SLOTS;

/// What the pages are drawn in: colour with metallic, normal, roughness with occlusion.
pub const DRAWN: [TextureFormat; 3] = [TextureFormat::Rgba8UnormSrgb, TextureFormat::Rg8Unorm, TextureFormat::Rg8Unorm];
const COMPRESSED: [TextureFormat; 3] = [TextureFormat::Bc7RgbaUnormSrgb, TextureFormat::Bc5RgUnorm, TextureFormat::Bc5RgUnorm];

/// The formats of the three textures of an atlas.
pub(crate) fn formats(compressed: bool) -> [TextureFormat; 3] {
    if compressed { COMPRESSED } else { DRAWN }
}

/// Bytes of a layer of the three textures of an atlas.
pub(crate) fn layer_bytes(compressed: bool) -> u64 {
    let texels = u64::from(ATLAS_SIDE) * u64::from(ATLAS_SIDE);
    // Three bytes per texel (BC7 and twice BC5), or four and twice two.
    texels * if compressed { 3 } else { 8 }
}

/// Where a slot is in its atlas.
pub(crate) fn slot_origin(slot: u32) -> Origin3d {
    let at = slot % LAYER_SLOTS;
    Origin3d { x: at % ATLAS_SLOTS * SLOT, y: at / ATLAS_SLOTS * SLOT, z: slot / LAYER_SLOTS }
}

/// The corner of a page of the textures the pages are drawn in.
pub(crate) fn scratch_origin(cell: u32) -> UVec2 {
    UVec2::new(cell % SCRATCH_PAGES, cell / SCRATCH_PAGES) * SLOT
}

fn layout() -> BindGroupLayoutDescriptor {
    let page = || texture_2d(TextureSampleType::Float { filterable: false });
    BindGroupLayoutDescriptor::new(
        "virtual_texture_compress",
        &BindGroupLayoutEntries::sequential(ShaderStages::COMPUTE, (page(), page(), page(), storage_buffer_sized(false, None))),
    )
}

pub(crate) struct PageDrawing {
    textures: [Texture; 3],
    /// To draw in.
    pub(crate) targets: [TextureView; 3],
    blocks: Buffer,
    group: BindGroup,
    pipeline: CachedComputePipelineId,
}

impl PageDrawing {
    pub(crate) fn new(device: &RenderDevice, cache: &PipelineCache, shader: Handle<Shader>) -> Self {
        let textures = DRAWN.map(|format| {
            device.create_texture(&TextureDescriptor {
                label: Some("virtual_texture_drawing"),
                size: Extent3d { width: SCRATCH_SIDE, height: SCRATCH_SIDE, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format,
                usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_SRC,
                // The compressor wants the colour as it is written.
                view_formats: &[TextureFormat::Rgba8Unorm][..usize::from(format == TextureFormat::Rgba8UnormSrgb)],
            })
        });
        let read = textures.each_ref().map(|texture| {
            texture.create_view(&TextureViewDescriptor { format: Some(texture.format().remove_srgb_suffix()), ..default() })
        });
        let blocks = device.create_buffer(&BufferDescriptor {
            label: Some("virtual_texture_blocks"),
            size: PART_BYTES * 3,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let group = device.create_bind_group(
            "virtual_texture_compress",
            &cache.get_bind_group_layout(&layout()),
            &BindGroupEntries::sequential((&read[0], &read[1], &read[2], blocks.as_entire_binding())),
        );
        let pipeline = cache.queue_compute_pipeline(ComputePipelineDescriptor {
            label: Some("virtual_texture_compress".into()),
            layout: vec![layout()],
            shader,
            entry_point: Some("compress".into()),
            ..default()
        });
        let targets = textures.each_ref().map(|texture| texture.create_view(&TextureViewDescriptor::default()));
        Self { textures, targets, blocks, group, pipeline }
    }

    /// Whether pages can be brought to an atlas of this kind.
    pub(crate) fn ready(&self, cache: &PipelineCache, compressed: bool) -> bool {
        !compressed || cache.get_compute_pipeline(self.pipeline).is_some()
    }

    /// Brings the pages drawn to their slots: `slots[i]` is the one of the page in cell `i`.
    pub(crate) fn store(&self, ctx: &mut RenderContext, cache: &PipelineCache, compressed: bool, atlas: [&Texture; 3], slots: &[u32]) {
        if slots.is_empty() {
            return;
        }
        let diagnostics = ctx.diagnostic_recorder();
        let diagnostics = diagnostics.as_deref();
        let span = diagnostics.time_span(ctx.command_encoder(), "virtual_texture_compress");
        if compressed {
            let Some(pipeline) = cache.get_compute_pipeline(self.pipeline) else {
                span.end(ctx.command_encoder());
                return;
            };
            let rows = (slots.len() as u32).div_ceil(SCRATCH_PAGES) * SLOT / 4;
            let columns = (slots.len() as u32).min(SCRATCH_PAGES) * SLOT / 4;
            let mut pass =
                ctx.command_encoder().begin_compute_pass(&ComputePassDescriptor { label: Some("virtual_texture_compress"), timestamp_writes: None });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &self.group, &[]);
            pass.dispatch_workgroups(columns.div_ceil(8), rows.div_ceil(8), 1);
        }
        let size = Extent3d { width: SLOT, height: SLOT, depth_or_array_layers: 1 };
        for (part, texture) in atlas.into_iter().enumerate() {
            for (cell, &slot) in slots.iter().enumerate() {
                let from = scratch_origin(cell as u32);
                let to = TexelCopyTextureInfo { texture, mip_level: 0, origin: slot_origin(slot), aspect: TextureAspect::All };
                if compressed {
                    let offset = part as u64 * PART_BYTES + u64::from(from.y / 4 * ROW_BYTES + from.x / 4 * 16);
                    let layout = TexelCopyBufferLayout { offset, bytes_per_row: Some(ROW_BYTES), rows_per_image: None };
                    ctx.command_encoder().copy_buffer_to_texture(TexelCopyBufferInfo { buffer: &self.blocks, layout }, to, size);
                } else {
                    let origin = Origin3d { x: from.x, y: from.y, z: 0 };
                    let from = TexelCopyTextureInfo { texture: &self.textures[part], mip_level: 0, origin, aspect: TextureAspect::All };
                    ctx.command_encoder().copy_texture_to_texture(from, to, size);
                }
            }
        }
        span.end(ctx.command_encoder());
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) const SHADER: &str = include_str!("compress.wesl");

    #[test]
    fn the_slots_are_side_by_side_and_inside() {
        assert_eq!((ATLAS_SLOTS, LAYER_SLOTS), (15, 225));
        assert_eq!(slot_origin(0), Origin3d { x: 0, y: 0, z: 0 });
        assert_eq!(slot_origin(16), Origin3d { x: 136, y: 136, z: 0 });
        assert_eq!(slot_origin(224 + 226), Origin3d { x: 0, y: 0, z: 2 });
        assert!((0..450).all(|slot| slot_origin(slot).x + SLOT <= ATLAS_SIDE && slot_origin(slot).y + SLOT <= ATLAS_SIDE));
        assert_eq!(ROW_BYTES % wgpu::COPY_BYTES_PER_ROW_ALIGNMENT, 0);
        assert_eq!(SCRATCH_BLOCKS, 272, "`SIDE` in the shader");
    }

    #[test]
    fn the_shader_is_valid() {
        let module = naga::front::wgsl::parse_str(SHADER).unwrap_or_else(|error| panic!("{}", error.emit_to_string(SHADER)));
        naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::all())
            .validate(&module)
            .unwrap_or_else(|error| panic!("{}", error.emit_to_string(SHADER)));
    }
}
