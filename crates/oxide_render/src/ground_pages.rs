//! The look of the ground in pages: a runtime virtual texture as large as the terrain, of
//! which only what is seen is kept, at the resolution it is seen at.
//!
//! - **Pages.** Level 0 has the finest texels (`texel` of [`PagesView`]), each level after it
//!   texels twice as large, up to the one where the whole terrain is a few pages. Of each
//!   level the page table knows a window of [`WINDOW`]² pages around the camera.
//! - **Requests.** After a view has its depth, a compute pass works out which page each
//!   pixel would like (`ground_feedback.wesl`), on a pixel out of 8×8. They come back a few
//!   frames later.
//! - **Drawing.** At most so many pages a frame, the coarse ones first. Who draws them (the
//!   terrain) asks for the [`GroundPages::plan`] of the frame, draws in
//!   [`GroundPages::targets`] and gives them back with [`GroundPages::store`], which
//!   compresses them.
//! - **What changes** is drawn again in place ([`GroundPages::plan`] takes the rectangles):
//!   until then the old look stays, and pages that nobody looks at are thrown away.

use std::collections::BTreeSet;

use bevy::asset::{RenderAssetUsages, uuid_handle};
use bevy::core_pipeline::prepass::ViewPrepassTextures;
use bevy::core_pipeline::schedule::{Core3d, Core3dSystems};
use bevy::image::{ImageAddressMode, ImageFilterMode, ImageSampler, ImageSamplerDescriptor};
use bevy::prelude::*;
use bevy::render::diagnostic::RecordDiagnostics;
use bevy::render::render_resource::binding_types::{storage_buffer_read_only_sized, storage_buffer_sized, texture_2d_array, texture_depth_2d, uniform_buffer};
use bevy::render::render_resource::*;
use bevy::render::renderer::{RenderContext, RenderDevice, RenderQueue, ViewQuery};
use bevy::render::sync_world::MainEntity;
use bevy::render::view::{ViewUniform, ViewUniformOffset, ViewUniforms};
use bevy::render::{Render, RenderSystems};
use bytemuck::{Pod, Zeroable};

use crate::ground::{GpuGround, GroundBindings};
use crate::virtual_texture::cache::{COVERED, MAX_SLOTS, OLD, PAGE, Page, PageCache, PoolStats, Shape, SpaceId, Window};
use crate::virtual_texture::compress::{ATLAS_SIDE, ATLAS_SLOTS, LAYER_SLOTS, MAX_PAGES, PageDrawing, formats, layer_bytes, scratch_origin};
use crate::virtual_texture::requests::Requests;
use crate::virtual_texture::{VirtualTextureShared, stats_of};
use oxide_protocol::profiler::VirtualTextureStats;
use crate::virtual_texture::BORDER;
pub use crate::virtual_texture::SLOT;
/// What the pages are drawn in ([`GroundPages::targets`]).
pub use crate::virtual_texture::compress::{DRAWN as PAGE_FORMATS, SCRATCH_SIDE as PAGE_TARGET_SIDE};

/// Pages per side of the window of a level.
pub const WINDOW: u32 = 128;
/// Levels there can be (`page_origins` in `ground.wesl` has two in each vector).
pub const MAX_LEVELS: u32 = 16;
/// Words of the page table.
const TABLE: u32 = WINDOW * WINDOW * MAX_LEVELS;
/// Texels per side of the whole ground in its last level, or fewer.
const LAST_LEVEL: f32 = 2.0 * PAGE as f32;

const COMPRESS_SHADER: Handle<Shader> = uuid_handle!("2f2bb1de-6a0c-4d4e-9d50-7c0a3a1b7f01");
const FEEDBACK_SHADER: Handle<Shader> = uuid_handle!("2f2bb1de-6a0c-4d4e-9d50-7c0a3a1b7f02");
/// Side of the squares of which one pixel asks, `STEP` in the shader.
const FEEDBACK_STEP: u32 = 8;

/// The size of the atlas of the pages.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AtlasSize {
    /// 0: there are no pages.
    layers: u32,
    pub compressed: bool,
}

impl AtlasSize {
    pub const NONE: Self = Self { layers: 0, compressed: true };

    /// The largest one that takes `mib` MiB of video memory.
    pub fn new(mib: u32, compressed: bool) -> Self {
        let layers = (u64::from(mib) << 20) / layer_bytes(compressed);
        Self { layers: (layers as u32).clamp(1, MAX_SLOTS / LAYER_SLOTS), compressed }
    }

    pub fn slots(&self) -> u32 {
        self.layers * LAYER_SLOTS
    }

    /// Bytes of its textures.
    pub fn bytes(&self) -> u64 {
        u64::from(self.layers) * layer_bytes(self.compressed)
    }

    /// Colour with metallic, normal, roughness with occlusion.
    pub(crate) fn images(&self) -> [Image; 3] {
        let side = if self.layers == 0 { 4 } else { ATLAS_SIDE };
        let extent = Extent3d { width: side, height: side, depth_or_array_layers: self.layers.max(1) };
        formats(self.compressed).map(|format| {
            let mut image = Image::new_uninit(extent, TextureDimension::D2, format, RenderAssetUsages::RENDER_WORLD);
            image.texture_descriptor.label = Some("ground_pages");
            image.texture_descriptor.usage = TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST;
            image.texture_view_descriptor = Some(TextureViewDescriptor { dimension: Some(TextureViewDimension::D2Array), ..default() });
            image.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
                address_mode_u: ImageAddressMode::ClampToEdge,
                address_mode_v: ImageAddressMode::ClampToEdge,
                mag_filter: ImageFilterMode::Linear,
                min_filter: ImageFilterMode::Linear,
                mipmap_filter: ImageFilterMode::Linear,
                anisotropy_clamp: 4,
                ..default()
            });
            image
        })
    }

    /// A [`GpuGround`] without ground and an empty page table.
    pub(crate) fn empty_table(&self) -> Vec<u8> {
        let mut bytes = bytemuck::bytes_of(&GpuGround::NONE).to_vec();
        // Who has no pages still has a word to bind.
        let words = if self.layers == 0 { 4 } else { TABLE as usize };
        bytes.resize(bytes.len() + words * 4, 0);
        bytes
    }
}

/// The part of `Ground` in `ground.wesl` that says where the pages are.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct GpuGroundPages {
    area: Vec4,
    texel: f32,
    bias: f32,
    levels: u32,
    window: u32,
    atlas_slots: u32,
    atlas_side: f32,
    /// The terrain reads the pages in place of its layers.
    pub terrain_reads: u32,
    /// A view mode: `GROUND_VIEW_*` in `ground_pages.wesl`.
    pub view: u32,
    origins: [IVec4; MAX_LEVELS as usize / 2],
}

impl GpuGroundPages {
    pub const NONE: Self = Self {
        area: Vec4::ZERO,
        texel: 1.0,
        bias: 0.0,
        levels: 0,
        window: WINDOW,
        atlas_slots: ATLAS_SLOTS,
        atlas_side: ATLAS_SIDE as f32,
        terrain_reads: 0,
        view: 0,
        origins: [IVec4::ZERO; MAX_LEVELS as usize / 2],
    };
}

/// What the pages are of, in a frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PagesView {
    /// The ground they cover, in metres in the space of the terrain.
    pub area: Rect,
    /// Metres per texel of the finest level.
    pub texel: f32,
    /// The camera in the space of the terrain.
    pub eye: Vec2,
    /// Whose depth says which pages are needed.
    pub camera: Entity,
}

impl PagesView {
    /// Levels until the whole ground is in a few pages.
    fn levels(&self) -> u32 {
        let texels = self.area.size().max_element() / self.texel;
        ((texels / LAST_LEVEL).log2().ceil().max(0.0) as u32 + 1).min(MAX_LEVELS)
    }

    fn origins(&self, levels: u32) -> Vec<IVec2> {
        (0..levels).map(|level| (self.eye / page_side(self.texel, level)).floor().as_ivec2() - (WINDOW / 2) as i32).collect()
    }

    /// The pages of the last level: they are always there.
    fn last_pages(&self, level: u32) -> impl Iterator<Item = Page> + use<> {
        let side = page_side(self.texel, level);
        let (min, max) = ((self.area.min / side).floor().as_ivec2(), (self.area.max / side).ceil().as_ivec2());
        (min.y..max.y).flat_map(move |y| (min.x..max.x).map(move |x| Page { level, x, y }))
    }
}

/// Metres per side of a page of a level.
fn page_side(texel: f32, level: u32) -> f32 {
    texel * PAGE as f32 * (1u32 << level) as f32
}

/// The page of a request, which has only the last bits of its place: the one nearest to the
/// window.
fn request_of(word: u32, origins: &[IVec2]) -> Option<Page> {
    let level = word >> 28;
    let origin = *origins.get(level as usize)?;
    let low = IVec2::new((word & 0x3fff) as i32, (word >> 14 & 0x3fff) as i32);
    Some(Page::new(level, origin + (low - origin).map(|v| v.rem_euclid(1 << 14))))
}

/// What makes the pages out of date in a frame.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PagesChanged<'a> {
    /// The ground whose layers changed: until its pages are drawn again who can work out the
    /// layers does it (`old` in `ground_pages.wesl`).
    pub ground: &'a [Rect],
    /// The ground where only something drawn over the layers changed: decals, roads.
    pub over: &'a [Rect],
    /// The layers look different everywhere.
    pub everything: bool,
}

/// A page to draw.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PageDraw {
    /// The corner of its cell in the textures to draw in; it is [`SLOT`] texels wide.
    pub corner: UVec2,
    /// The place of the texel in the corner, counted from the origin of the terrain in
    /// texels of its level.
    pub first: IVec2,
    /// Metres per texel.
    pub texel: f32,
    pub level: u32,
    /// The ground it shows, border included.
    pub ground: Rect,
}

/// How the pages of the ground are doing, for the Profiler and for the editor.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GroundPagesState {
    pub pool: PoolStats,
    /// Bytes of the atlas.
    pub bytes: u64,
    pub levels: u32,
    /// Pages drawn in the last frame, and the ones still to be drawn again.
    pub drawn: u32,
    pub stale: u32,
    pub compressed: bool,
}

/// The pages of the ground, in the render world.
#[derive(Resource, Default)]
pub struct GroundPages {
    cache: PageCache,
    pool: Option<usize>,
    space: Option<SpaceId>,
    view: Option<PagesView>,
    atlas: Option<AtlasSize>,
    /// Pages whose ground changed, the first to change first.
    stale: Vec<Page>,
    /// What the shaders asked for since the last frame.
    asked: Vec<u32>,
    requests: Option<Requests>,
    drawing: Option<PageDrawing>,
    /// The pages of this frame, with their slots.
    pages: Vec<(Page, u32)>,
    slots: Vec<u32>,
    frame: u32,
    /// The whole table is to be written.
    whole: bool,
    pub state: GroundPagesState,
}

impl GroundPages {
    /// Forgets everything: another terrain.
    pub fn clear(&mut self) {
        *self = Self { requests: self.requests.take(), drawing: self.drawing.take(), frame: self.frame, whole: true, ..default() };
    }

    /// The pages to draw in this frame, at most `budget`.
    pub fn plan(&mut self, view: PagesView, atlas: AtlasSize, changed: PagesChanged, budget: usize) -> Vec<PageDraw> {
        let levels = view.levels();
        let same = self.view.is_some_and(|before| before.area == view.area && before.texel == view.texel) && self.atlas == Some(atlas);
        if !same {
            self.clear();
            let pool = self.cache.add_pool(atlas.slots());
            let window = Window { side: WINDOW, origins: view.origins(levels) };
            (self.pool, self.space) = (Some(pool), Some(self.cache.add_space(Shape::Window(window), pool)));
        }
        (self.view, self.atlas) = (Some(view), Some(atlas));
        let (Some(pool), Some(space)) = (self.pool, self.space) else { return Vec::new() };
        let origins = view.origins(levels);
        self.cache.follow(space, origins.clone());
        self.cache.begin_frame();
        for page in view.last_pages(levels - 1) {
            self.cache.ask_page(space, page);
        }
        for word in std::mem::take(&mut self.asked) {
            if let Some(page) = request_of(word, &origins) {
                self.cache.ask_page(space, page);
            }
        }

        // What changed: drawn again if somebody looks at it, thrown away otherwise.
        if changed != PagesChanged::default() {
            let known: BTreeSet<Page> = self.stale.iter().copied().collect();
            for (page, _, seen) in self.cache.residents(space) {
                let ground = ground_of(&view, page);
                let touched = |rects: &[Rect]| rects.iter().any(|rect| !rect.intersect(ground).is_empty());
                let layers = changed.everything || touched(changed.ground);
                if !layers && !touched(changed.over) {
                    continue;
                }
                if !seen {
                    self.cache.forget(space, page);
                    continue;
                }
                if layers {
                    self.cache.mark(space, page, OLD, true);
                }
                if !known.contains(&page) {
                    self.stale.push(page);
                }
            }
            // The coarse ones are what is seen from afar and behind the others.
            self.stale.sort_by_key(|page| std::cmp::Reverse(page.level));
        }

        let budget = budget.clamp(1, MAX_PAGES);
        let mut pages: Vec<(Page, u32)> = Vec::new();
        for (space, page) in self.cache.missing() {
            if pages.len() == budget {
                break;
            }
            if let Some(placed) = self.cache.place(space, page) {
                pages.push((page, placed.slot));
            }
        }
        let cache = &mut self.cache;
        self.stale.retain(|&page| {
            let Some(slot) = cache.slot(space, page) else { return false };
            if pages.iter().any(|&(new, _)| new == page) {
                return false;
            }
            if pages.len() == budget {
                return true;
            }
            pages.push((page, slot));
            cache.mark(space, page, OLD, false);
            false
        });
        self.cache.balance(pool);
        self.state = GroundPagesState {
            pool: self.cache.stats(pool),
            bytes: atlas.bytes(),
            levels,
            drawn: pages.len() as u32,
            stale: self.stale.len() as u32,
            compressed: atlas.compressed,
        };
        self.slots = pages.iter().map(|&(_, slot)| slot).collect();
        self.pages = pages;
        self.pages
            .iter()
            .enumerate()
            .map(|(cell, &(page, _))| PageDraw {
                corner: scratch_origin(cell as u32),
                first: page.at() * PAGE as i32 - BORDER as i32,
                texel: view.texel * (1u32 << page.level) as f32,
                level: page.level,
                ground: ground_of(&view, page),
            })
            .collect()
    }

    /// Whether what is drawn in this frame can be stored: until then nothing must be planned.
    pub fn ready(&mut self, device: &RenderDevice, cache: &PipelineCache, compressed: bool) -> bool {
        self.drawing.get_or_insert_with(|| PageDrawing::new(device, cache, COMPRESS_SHADER)).ready(cache, compressed)
    }

    /// Where the pages are drawn: colour with metallic, normal, roughness with occlusion.
    pub fn targets(&self) -> Option<&[TextureView; 3]> {
        self.drawing.as_ref().map(|drawing| &drawing.targets)
    }

    /// Which of the pages of [`Self::plan`] have something over their layers: from very near
    /// they are read all the same, where the others leave their place to the layers.
    pub fn cover(&mut self, covered: &[bool]) {
        let Some(space) = self.space else { return };
        for (&(page, _), &on) in self.pages.iter().zip(covered) {
            self.cache.mark(space, page, COVERED, on);
        }
    }

    /// Brings the pages of [`Self::plan`], which have been drawn, to the atlas.
    pub fn store(&self, ctx: &mut RenderContext, cache: &PipelineCache, atlas: [&Texture; 3]) {
        if let (Some(drawing), Some(size)) = (&self.drawing, self.atlas) {
            drawing.store(ctx, cache, size.compressed, atlas, &self.slots);
        }
    }

    /// Whether pages of a ground that changed are still to be drawn.
    pub fn is_stale(&self) -> bool {
        !self.stale.is_empty()
    }

    /// Whether the ground can be read: its coarsest level is all there.
    pub fn is_ready(&self) -> bool {
        let (Some(view), Some(space)) = (self.view, self.space) else { return false };
        view.last_pages(view.levels() - 1).all(|page| self.cache.is_resident(space, page))
    }

    /// Writes the page table that changed, after the [`GpuGround`] in `buffer`, and returns
    /// what goes in that one.
    pub fn write_table(&mut self, queue: &RenderQueue, buffer: &Buffer) -> GpuGroundPages {
        let base = size_of::<GpuGround>() as u64;
        let changes = self.cache.take_changes();
        let table = self.cache.table();
        if std::mem::take(&mut self.whole) {
            let mut whole = table.to_vec();
            whole.resize(TABLE as usize, 0);
            queue.write_buffer(buffer, base, bytemuck::cast_slice(&whole));
        } else {
            for run in changes {
                queue.write_buffer(buffer, base + run.start as u64 * 4, bytemuck::cast_slice(&table[run]));
            }
        }
        let Some(view) = self.view.filter(|_| self.is_ready()) else { return GpuGroundPages::NONE };
        let levels = view.levels();
        let mut origins = [IVec4::ZERO; MAX_LEVELS as usize / 2];
        for (level, origin) in view.origins(levels).into_iter().enumerate() {
            let two = &mut origins[level / 2];
            *two = if level % 2 == 0 { IVec4::new(origin.x, origin.y, two.z, two.w) } else { IVec4::new(two.x, two.y, origin.x, origin.y) };
        }
        GpuGroundPages {
            area: Vec4::new(view.area.min.x, view.area.min.y, view.area.max.x, view.area.max.y),
            texel: view.texel,
            bias: self.state.pool.bias,
            levels,
            origins,
            ..GpuGroundPages::NONE
        }
    }
}

/// The ground a page shows, border included.
fn ground_of(view: &PagesView, page: Page) -> Rect {
    let side = page_side(view.texel, page.level);
    let border = side * BORDER as f32 / PAGE as f32;
    let corner = page.at().as_vec2() * side;
    Rect::from_corners(corner - border, corner + side + border)
}

/// How far who looks at a level is: the layers change with the distance. A pixel in the
/// middle of the picture of a camera of 45° sees a texel of the level from here.
pub fn nominal_distance(texel: f32, level: u32) -> f32 {
    // The finest level is also for all that is nearer.
    texel * if level == 0 { 1200.0 } else { 2400.0 }
}

pub(crate) fn build(render_app: &mut SubApp) {
    render_app
        .init_resource::<GroundPages>()
        .add_systems(Render, (read_requests.in_set(RenderSystems::PrepareAssets), tell.in_set(RenderSystems::Cleanup)))
        .add_systems(Core3d, ask_for_pages.after(Core3dSystems::Prepass).before(Core3dSystems::MainPass));
}

/// The shaders of the pages, for the main world.
pub(crate) fn add_shaders(shaders: &mut Assets<Shader>) {
    let _ = shaders.insert(&COMPRESS_SHADER, Shader::from_wesl(include_str!("virtual_texture/compress.wesl"), "oxide_render/virtual_texture/compress.wesl"));
    let _ = shaders.insert(&FEEDBACK_SHADER, Shader::from_wesl(include_str!("ground_feedback.wesl"), "oxide_render/ground_feedback.wesl"));
}

fn read_requests(mut pages: ResMut<GroundPages>, device: Res<RenderDevice>) {
    if let Some(requests) = &mut pages.requests {
        let asked = requests.read(&device);
        pages.asked.extend(asked);
    }
}

/// The figures of the frame, for the Profiler.
fn tell(mut pages: ResMut<GroundPages>, shared: Option<Res<VirtualTextureShared>>) {
    let Some(shared) = shared else { return };
    let state = pages.state;
    let there = pages.view.is_some();
    shared.write(
        "Ground",
        there.then(|| VirtualTextureStats { updated: state.drawn, outdated: state.stale, ..stats_of(&state.pool, state.bytes) }),
    );
    // A frame that draws nothing has nothing to say.
    pages.state.drawn = 0;
}

fn feedback_layout() -> BindGroupLayoutDescriptor {
    BindGroupLayoutDescriptor::new(
        "ground_feedback",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE,
            (
                uniform_buffer::<ViewUniform>(true),
                texture_depth_2d(),
                storage_buffer_read_only_sized(false, None),
                texture_2d_array(TextureSampleType::Float { filterable: false }),
                storage_buffer_sized(false, None),
            ),
        ),
    )
}

/// After the depth of a view: which pages it would like.
fn ask_for_pages(
    view: ViewQuery<(&MainEntity, &ViewPrepassTextures, &ViewUniformOffset)>,
    view_uniforms: Res<ViewUniforms>,
    ground: Option<Res<GroundBindings>>,
    mut pages: ResMut<GroundPages>,
    cache: Res<PipelineCache>,
    device: Res<RenderDevice>,
    mut pipeline: Local<Option<CachedComputePipelineId>>,
    mut ctx: RenderContext,
) {
    let (entity, prepass, offset) = view.into_inner();
    if pages.view.is_none_or(|view| view.camera != entity.id()) {
        return;
    }
    let (Some(ground), Some(depth), Some(view_binding)) = (ground, prepass.depth_only_view(), view_uniforms.uniforms.binding()) else { return };
    let id = *pipeline.get_or_insert_with(|| {
        cache.queue_compute_pipeline(ComputePipelineDescriptor {
            label: Some("ground_feedback".into()),
            layout: vec![feedback_layout()],
            immediate_size: 8,
            shader: FEEDBACK_SHADER,
            entry_point: Some("ground_feedback".into()),
            ..default()
        })
    });
    let Some(ready) = cache.get_compute_pipeline(id) else { return };
    let pages = &mut *pages;
    pages.frame = pages.frame.wrapping_add(1);
    let requests = pages.requests.get_or_insert_with(|| Requests::new(&device, "ground_requests", TABLE));
    let group = device.create_bind_group(
        "ground_feedback",
        &cache.get_bind_group_layout(&feedback_layout()),
        &BindGroupEntries::sequential((view_binding, depth, ground.params.as_entire_binding(), &ground.height, requests.buffer.as_entire_binding())),
    );
    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let span = diagnostics.time_span(ctx.command_encoder(), "ground_feedback");
    requests.clear(&mut ctx);
    {
        let size = prepass.depth.as_ref().map_or(UVec2::ZERO, |depth| UVec2::new(depth.texture.texture.width(), depth.texture.texture.height()));
        let mut pass = ctx.command_encoder().begin_compute_pass(&ComputePassDescriptor { label: Some("ground_feedback"), timestamp_writes: None });
        pass.set_pipeline(ready);
        pass.set_bind_group(0, &group, &[offset.offset]);
        // All the pixels of a square in as many frames, each far from the one before.
        let k = pages.frame.wrapping_mul(37) % (FEEDBACK_STEP * FEEDBACK_STEP);
        pass.set_immediates(0, bytemuck::bytes_of(&[k % FEEDBACK_STEP, k / FEEDBACK_STEP]));
        let groups = size.map(|side| side.div_ceil(FEEDBACK_STEP).div_ceil(8));
        pass.dispatch_workgroups(groups.x, groups.y, 1);
    }
    requests.copy(&mut ctx);
    span.end(ctx.command_encoder());
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOTHING: PagesChanged = PagesChanged { ground: &[], over: &[], everything: false };

    fn view(eye: Vec2) -> PagesView {
        PagesView { area: Rect::new(-256.0, -256.0, 256.0, 256.0), texel: 0.0025, eye, camera: Entity::PLACEHOLDER }
    }

    /// The word a shader writes for a page.
    fn word(page: Page) -> u32 {
        page.level << 28 | (page.y as u32 & 0x3fff) << 14 | (page.x as u32 & 0x3fff)
    }

    #[test]
    fn the_systems_start() {
        IntoSystem::into_system(read_requests).initialize(&mut World::new());
        IntoSystem::into_system(tell).initialize(&mut World::new());
        IntoSystem::into_system(ask_for_pages).initialize(&mut World::new());
    }

    #[test]
    fn a_request_finds_its_page_wherever_the_camera_is() {
        for eye in [Vec2::ZERO, Vec2::new(-200.0, 130.0), Vec2::new(255.0, -255.0)] {
            let view = view(eye);
            let origins = view.origins(view.levels());
            for (level, &origin) in origins.iter().enumerate() {
                for at in [IVec2::ZERO, IVec2::new(63, 0), IVec2::new(17, 63)] {
                    let page = Page::new(level as u32, origin + at);
                    assert_eq!(request_of(word(page), &origins), Some(page));
                }
            }
            assert_eq!(request_of(15 << 28, &origins), None, "a level there is not");
        }
    }

    #[test]
    fn the_last_level_is_a_few_pages_and_always_there() {
        let mut pages = GroundPages::default();
        let atlas = AtlasSize::new(48, true);
        let view = view(Vec2::new(100.0, 20.0));
        // 512 m of 2.5 mm: 204 800 texels, 1 600 pages.
        assert_eq!(view.levels(), 11);
        assert!(!pages.is_ready());
        let draws = pages.plan(view, atlas, NOTHING, 64);
        assert!(draws.len() <= 9 && draws.iter().all(|draw| draw.level == 10), "{draws:?}");
        assert!(pages.is_ready());
        assert!(pages.plan(view, atlas, NOTHING, 64).is_empty());
        // What each pixel of the page shows.
        let draw = draws[0];
        assert_eq!(draw.texel, 2.56);
        assert!((draw.ground.width() - SLOT as f32 * 2.56).abs() < 1e-2);
        assert!((draw.first.as_vec2() * draw.texel - draw.ground.min).length() < 1e-2);
    }

    #[test]
    fn what_is_asked_comes_with_what_stands_behind_within_the_budget() {
        let mut pages = GroundPages::default();
        let atlas = AtlasSize::new(48, true);
        let view = view(Vec2::ZERO);
        pages.plan(view, atlas, NOTHING, 64);
        pages.asked = vec![word(Page { level: 0, x: 3, y: -4 })];
        let mut levels = Vec::new();
        for _ in 0..3 {
            let draws = pages.plan(view, atlas, NOTHING, 4);
            assert!(draws.len() <= 4);
            levels.extend(draws.iter().map(|draw| draw.level));
            pages.asked = vec![word(Page { level: 0, x: 3, y: -4 })];
        }
        assert_eq!(levels, [9, 8, 7, 6, 5, 4, 3, 2, 1, 0]);
    }

    #[test]
    fn only_the_ground_that_changed_is_drawn_again() {
        let mut pages = GroundPages::default();
        let atlas = AtlasSize::new(48, true);
        let view = view(Vec2::ZERO);
        let asked = vec![word(Page { level: 0, x: 0, y: 0 }), word(Page { level: 0, x: 9, y: 9 })];
        for _ in 0..2 {
            pages.asked = asked.clone();
            pages.plan(view, atlas, NOTHING, 64);
        }
        assert!(pages.plan(view, atlas, NOTHING, 64).is_empty());
        // A stroke of the brush in the first page: that page, and what stands behind it.
        let stroke = [Rect::new(0.1, 0.1, 0.2, 0.2)];
        let draws = pages.plan(view, atlas, PagesChanged { ground: &stroke, ..NOTHING }, 64);
        assert_eq!(draws.iter().filter(|draw| draw.level == 0).count(), 1);
        assert!(draws.iter().all(|draw| !draw.ground.intersect(Rect::new(0.1, 0.1, 0.2, 0.2)).is_empty()));
        assert!(!pages.is_stale());
        // A page whose layers changed says so until it is drawn again; one with a decal does not.
        let old = |pages: &GroundPages| pages.cache.table().iter().filter(|&&entry| entry & OLD != 0).count();
        pages.plan(view, atlas, PagesChanged { over: &stroke, ..NOTHING }, 1);
        assert_eq!((pages.is_stale(), old(&pages)), (true, 0));
        while pages.is_stale() {
            pages.plan(view, atlas, NOTHING, 1);
        }
        pages.plan(view, atlas, PagesChanged { ground: &stroke, ..NOTHING }, 1);
        assert_eq!(old(&pages), pages.stale.len());
        while pages.is_stale() {
            pages.plan(view, atlas, NOTHING, 1);
        }
        assert_eq!(old(&pages), 0);
        // Everything, a few at a time, each once.
        let mut drawn = pages.plan(view, atlas, PagesChanged { everything: true, ..NOTHING }, 5).len();
        while pages.is_stale() {
            drawn += pages.plan(view, atlas, NOTHING, 5).len();
        }
        assert_eq!(drawn as u32, pages.state.pool.resident);
    }

    #[test]
    fn the_atlas_fits_in_its_memory() {
        for mib in [1, 48, 96, 512] {
            for compressed in [false, true] {
                let atlas = AtlasSize::new(mib, compressed);
                assert!(atlas.layers >= 1 && (atlas.bytes() <= u64::from(mib) << 20 || atlas.layers == 1));
            }
        }
        assert!(AtlasSize::new(96, true).slots() > 2 * AtlasSize::new(96, false).slots());
        assert_eq!(AtlasSize::NONE.slots(), 0);
        assert!(AtlasSize::new(100_000, true).slots() <= MAX_SLOTS);
    }

    /// Names and numbers that the shaders write again.
    #[test]
    fn the_shaders_agree() {
        let library = include_str!("ground_pages.wesl");
        assert!(library.contains(&format!("const GROUND_PAGE: f32 = {PAGE}.0;")));
        assert!(library.contains(&format!("const GROUND_BORDER: f32 = {BORDER}.0;")));
        assert!(library.contains(&format!("const GROUND_SLOT: f32 = {SLOT}.0;")));
        assert!(library.contains("const GROUND_ANISOTROPY: f32 = 4.0;"));
        let feedback = include_str!("ground_feedback.wesl");
        assert!(feedback.contains("const ANISOTROPY: f32 = 4.0;"));
        assert!(feedback.contains(&format!("const REQUEST_CAPACITY: u32 = {}u;", crate::virtual_texture::requests::REQUEST_CAPACITY)));
        assert_eq!(size_of::<GpuGroundPages>(), 176);
    }

    #[test]
    fn the_shaders_are_valid() {
        let ground = include_str!("ground.wesl");
        let view = "struct View { world_from_clip: mat4x4<f32>, viewport: vec4<f32>, mip_bias: f32 }";
        for source in [crate::virtual_texture::plain(include_str!("ground_pages.wesl"), false), crate::virtual_texture::plain(include_str!("ground_feedback.wesl"), false)] {
            let source = format!("{view}\n{ground}\n{source}");
            let module = naga::front::wgsl::parse_str(&source).unwrap_or_else(|error| panic!("{}", error.emit_to_string(&source)));
            naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::all())
                .validate(&module)
                .unwrap_or_else(|error| panic!("{}", error.emit_to_string(&source)));
        }
    }
}
