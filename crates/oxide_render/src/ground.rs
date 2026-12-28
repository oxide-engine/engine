//! The runtime virtual texture of the ground: what the terrain looks like and what shape it
//! has, drawn once from its layers and kept, so that others can read it for the price of a
//! texture. The terrain draws it (`virtual_texture` in `oxide_terrain`) and reads it in
//! place of its layers; Facet and the graph materials read it to blend a rock with the
//! ground it stands on. It is in two parts:
//!
//! - the **look** (colour, normal, roughness, occlusion, metallic) is in pages, at the
//!   resolution they are seen at ([`crate::ground_pages`]);
//! - the **shape** (relief and height) is needed all around the camera and by the vertices
//!   too, which cannot ask for a page. It is a clipmap: [`LEVELS`] square windows around the
//!   camera, each twice as wide as the one before with the same number of texels. While the
//!   camera moves only the strip of ground that comes into a window is drawn, over the one
//!   that went out: a texel of a level is always the same place of the world, wrapped around
//!   ([`Clipmap`]). Shaders read it with `ground.wesl`.

use bevy::asset::RenderAssetUsages;
use bevy::image::{ImageAddressMode, ImageFilterMode, ImageSampler, ImageSamplerDescriptor};
use bevy::prelude::*;
use bevy::render::RenderApp;
use bevy::render::extract_resource::{ExtractResource, ExtractResourcePlugin};
use bevy::render::render_asset::RenderAssets;
use bevy::render::render_resource::{
    Buffer, Extent3d, Sampler, TextureDimension, TextureFormat, TextureUsages, TextureView, TextureViewDescriptor, TextureViewDimension,
};
use bevy::render::storage::{GpuShaderBuffer, ShaderBuffer};
use bevy::render::texture::GpuImage;
use bevy::render::{Render, RenderSystems};

use crate::ground_pages::{AtlasSize, GpuGroundPages};
use crate::ground_writers::{GroundWriters, WriterPass};

/// Windows, each twice as wide as the one before.
pub const LEVELS: usize = 8;
/// Metres per side of the first one (`GROUND_REACH` in `ground.wesl`).
pub const REACH: f32 = 10.24;
/// A window moves by this many texels at a time: thinner strips would cost more to begin
/// than to draw.
const STEP: i32 = 8;

/// Metres above the ground of the physics.
pub const RELIEF_FORMAT: TextureFormat = TextureFormat::R16Float;
/// Height with the relief, in the space of the terrain.
pub const HEIGHT_FORMAT: TextureFormat = TextureFormat::R32Float;

pub struct GroundPlugin;

impl Plugin for GroundPlugin {
    fn build(&self, app: &mut App) {
        bevy::shader::load_shader_library!(app, "ground.wesl");
        bevy::shader::load_shader_library!(app, "ground_pages.wesl");
        app.init_resource::<GroundReaders>()
            .init_resource::<GroundWriters>()
            .add_plugins((ExtractResourcePlugin::<GroundTexture>::default(), ExtractResourcePlugin::<GroundWriters>::default()))
            .add_systems(PreStartup, create);
        if let Some(mut shaders) = app.world_mut().get_resource_mut::<Assets<Shader>>() {
            crate::ground_pages::add_shaders(&mut shaders);
            crate::ground_writers::add_shaders(&mut shaders);
        }
        if let Some(render_app) = app.get_sub_app_mut(RenderApp) {
            render_app.add_systems(Render, prepare_bindings.in_set(RenderSystems::PrepareResources));
            crate::ground_pages::build(render_app);
            render_app.init_resource::<WriterPass>();
        }
    }
}

fn create(mut commands: Commands, mut images: ResMut<Assets<Image>>, mut buffers: ResMut<Assets<ShaderBuffer>>) {
    let empty = GroundTexture::new(1, AtlasSize::NONE, &mut images, &mut buffers);
    commands.insert_resource(empty);
}

/// The textures, one layer per level. Without a terrain that asks for more they are of
/// one texel: who reads them always has something to bind.
#[derive(Resource, Clone, Debug, ExtractResource)]
#[extract_app(RenderApp)]
pub struct GroundTexture {
    /// Texels per side of a level of the shape.
    pub size: u32,
    pub relief: Handle<Image>,
    pub height: Handle<Image>,
    /// The atlas of the pages of the look.
    pub atlas: AtlasSize,
    /// sRGB colour, and metallic in the alpha.
    pub color: Handle<Image>,
    /// X and Y of the normal in the space of the terrain.
    pub normal: Handle<Image>,
    /// Roughness and occlusion.
    pub surface: Handle<Image>,
    /// A [`GpuGround`] and the page table after it, written by who draws the ground.
    pub params: Handle<ShaderBuffer>,
}

impl GroundTexture {
    pub fn new(size: u32, atlas: AtlasSize, images: &mut Assets<Image>, buffers: &mut Assets<ShaderBuffer>) -> Self {
        let [color, normal, surface] = atlas.images().map(|image| images.add(image));
        let mut image = |format, filter| {
            let extent = Extent3d { width: size, height: size, depth_or_array_layers: LEVELS as u32 };
            let mut image = Image::new_uninit(extent, TextureDimension::D2, format, RenderAssetUsages::RENDER_WORLD);
            image.texture_descriptor.usage = TextureUsages::TEXTURE_BINDING | TextureUsages::RENDER_ATTACHMENT;
            image.texture_view_descriptor = Some(TextureViewDescriptor { dimension: Some(TextureViewDimension::D2Array), ..default() });
            image.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
                address_mode_u: ImageAddressMode::Repeat,
                address_mode_v: ImageAddressMode::Repeat,
                mag_filter: filter,
                min_filter: filter,
                ..default()
            });
            images.add(image)
        };
        Self {
            size,
            atlas,
            color,
            normal,
            surface,
            relief: image(RELIEF_FORMAT, ImageFilterMode::Linear),
            // Not every GPU filters this one.
            height: image(HEIGHT_FORMAT, ImageFilterMode::Nearest),
            params: buffers.add(ShaderBuffer::new(atlas.empty_table(), RenderAssetUsages::RENDER_WORLD)),
        }
    }

    /// Metres per texel of a level.
    pub fn texel(&self, level: usize) -> f32 {
        texel(self.size, level)
    }
}

/// Whether a material reads the ground: it must be drawn even if nothing of the terrain
/// itself asks for it.
#[derive(Resource, Default, Clone, Copy, PartialEq, Eq)]
pub struct GroundReaders(pub bool);

/// The textures as the shaders of this crate bind them: the last ones that were ready.
#[derive(Resource)]
pub(crate) struct GroundBindings {
    source: Handle<Image>,
    pub color: TextureView,
    pub normal: TextureView,
    pub surface: TextureView,
    pub relief: TextureView,
    pub height: TextureView,
    /// For the relief, and for the pages.
    pub sampler: Sampler,
    pub page_sampler: Sampler,
    pub params: Buffer,
}

fn prepare_bindings(
    mut commands: Commands,
    texture: Option<Res<GroundTexture>>,
    ready: Option<Res<GroundBindings>>,
    images: Res<RenderAssets<GpuImage>>,
    buffers: Res<RenderAssets<GpuShaderBuffer>>,
) {
    let Some(texture) = texture else { return };
    if ready.is_some_and(|ready| ready.source == texture.color) {
        return;
    }
    let view = |handle: &Handle<Image>| images.get(handle).map(|image| image.texture_view.clone());
    let (Some(color), Some(normal), Some(surface), Some(relief), Some(height)) =
        (view(&texture.color), view(&texture.normal), view(&texture.surface), view(&texture.relief), view(&texture.height))
    else {
        return;
    };
    let (Some(pages), Some(shape), Some(params)) = (images.get(&texture.color), images.get(&texture.relief), buffers.get(&texture.params)) else { return };
    commands.insert_resource(GroundBindings {
        source: texture.color.clone(),
        color,
        normal,
        surface,
        relief,
        height,
        sampler: shape.sampler.clone(),
        page_sampler: pages.sampler.clone(),
        params: params.buffer.clone(),
    });
}

/// `Ground` in `ground.wesl`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct GpuGround {
    pub local_from_world: Mat4,
    pub world_from_local: Mat4,
    pub eye: Vec3,
    pub size: f32,
    pub relief: Vec2,
    pub finest: f32,
    pub levels: f32,
    pub pages: GpuGroundPages,
}

impl GpuGround {
    /// No ground to read.
    pub const NONE: Self = Self {
        local_from_world: Mat4::IDENTITY,
        world_from_local: Mat4::IDENTITY,
        eye: Vec3::ZERO,
        size: 1.0,
        relief: Vec2::new(1.0, 2.0),
        finest: 0.0,
        levels: 0.0,
        pages: GpuGroundPages::NONE,
    };
}

fn texel(size: u32, level: usize) -> f32 {
    REACH / size as f32 * (1u32 << level) as f32
}

/// A rectangle of a level to draw, in texels of the texture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Piece {
    pub min: UVec2,
    pub size: UVec2,
}

/// What a level has to draw in a frame.
#[derive(Clone, Debug, PartialEq)]
pub struct Work {
    pub level: usize,
    /// First texel of its window, counting them from the origin of the terrain.
    pub origin: IVec2,
    pub pieces: Vec<Piece>,
}

#[derive(Clone, Copy, Debug, Default)]
struct Level {
    /// The window it holds: `None`, nothing.
    held: Option<IVec2>,
    /// What it holds is out of date.
    stale: bool,
}

/// Which ground each level holds, and what is to be drawn when the camera moves.
#[derive(Debug, Default)]
pub struct Clipmap {
    size: u32,
    levels: [Level; LEVELS],
}

impl Clipmap {
    /// Forgets everything: another terrain, other textures.
    pub fn clear(&mut self, size: u32) {
        *self = Self { size, ..default() };
    }

    /// The ground looks different everywhere: what is held is good until it is drawn again.
    pub fn refresh(&mut self) {
        self.levels.iter_mut().for_each(|level| level.stale = true);
    }

    /// The first level that can be read; [`LEVELS`] if there is none.
    pub fn finest(&self) -> usize {
        self.levels.iter().rposition(|level| level.held.is_none()).map_or(0, |last| last + 1)
    }

    /// Follows the camera to `eye`, in metres in the space of the terrain. `edits`: the
    /// ground that changed. Strips are always drawn; of the levels to draw whole there are
    /// at most `whole` in a frame, the wide ones first: they are what is seen meanwhile.
    pub fn follow(&mut self, eye: Vec2, edits: &[Rect], mut whole: usize) -> Vec<Work> {
        let size = self.size as i32;
        let mut works = Vec::new();
        let full = Piece { min: UVec2::ZERO, size: UVec2::splat(self.size) };
        for index in (0..LEVELS).rev() {
            let texel = texel(self.size, index);
            let origin = (eye / texel / STEP as f32).floor().as_ivec2() * STEP - size / 2;
            let level = &mut self.levels[index];
            let mut pieces = Vec::new();
            match level.held {
                Some(held) if (origin - held).abs().max_element() < size => {
                    strips(held, origin, size, &mut pieces);
                    for edit in edits {
                        // The texels around take something of it.
                        let min = (edit.min / texel).floor().as_ivec2() - 1;
                        let max = (edit.max / texel).ceil().as_ivec2() + 1;
                        wrap(min.max(origin), max.min(origin + size), size, &mut pieces);
                    }
                }
                _ if whole > 0 => {
                    whole -= 1;
                    *level = Level::default();
                    pieces.push(full);
                }
                _ => {
                    level.held = None;
                    continue;
                }
            }
            level.held = Some(origin);
            if !pieces.is_empty() {
                works.push(Work { level: index, origin, pieces });
            }
        }
        for (index, level) in self.levels.iter_mut().enumerate() {
            let Some(origin) = level.held else { continue };
            if level.stale && whole > 0 {
                whole -= 1;
                level.stale = false;
                works.retain(|work| work.level != index);
                works.push(Work { level: index, origin, pieces: vec![full] });
            }
        }
        works
    }
}

/// The ground of the window `to` that the window `from` did not have.
fn strips(from: IVec2, to: IVec2, size: i32, out: &mut Vec<Piece>) {
    for axis in 0..2 {
        let (mut min, mut max) = (to, to + size);
        if to[axis] > from[axis] {
            min[axis] = from[axis] + size;
        } else {
            max[axis] = from[axis];
        }
        wrap(min, max, size, out);
    }
}

/// The pieces of the texture where the texels from `min` to `max` fall.
fn wrap(min: IVec2, max: IVec2, size: i32, out: &mut Vec<Piece>) {
    if min.cmpge(max).any() {
        return;
    }
    let spans = |min: i32, max: i32| {
        let (start, length) = (min.rem_euclid(size), max - min);
        let first = length.min(size - start);
        [(start, first), (0, length - first)]
    };
    for (y, height) in spans(min.y, max.y) {
        for (x, width) in spans(min.x, max.x) {
            if width > 0 && height > 0 {
                out.push(Piece { min: IVec2::new(x, y).as_uvec2(), size: IVec2::new(width, height).as_uvec2() });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A level as the GPU has it: in each texel the place of the world it was drawn for.
    struct Drawn(Vec<Option<IVec2>>);

    fn draw(drawn: &mut [Drawn], works: &[Work], size: i32) -> usize {
        let mut texels = 0;
        for work in works {
            for piece in &work.pieces {
                texels += (piece.size.x * piece.size.y) as usize;
                for y in piece.min.y..piece.min.y + piece.size.y {
                    for x in piece.min.x..piece.min.x + piece.size.x {
                        // As `virtual_fragment` does.
                        let at = IVec2::new(x as i32, y as i32);
                        let place = work.origin + (at - work.origin).rem_euclid(IVec2::splat(size));
                        drawn[work.level].0[(y as i32 * size + x as i32) as usize] = Some(place);
                    }
                }
            }
        }
        texels
    }

    #[test]
    fn the_system_starts() {
        IntoSystem::into_system(prepare_bindings).initialize(&mut World::new());
    }

    #[test]
    fn a_window_always_holds_the_ground_around_the_camera() {
        let size = 32;
        let mut clipmap = Clipmap::default();
        clipmap.clear(size as u32);
        let mut drawn: Vec<Drawn> = (0..LEVELS).map(|_| Drawn(vec![None; (size * size) as usize])).collect();
        let mut eye = Vec2::new(-3.0, 700.0);
        for frame in 0..400 {
            // Now walking, now running, once elsewhere at once.
            eye += Vec2::new((frame as f32 * 0.1).sin(), (frame as f32 * 0.07).cos()) * if frame % 50 < 25 { 0.05 } else { 2.0 };
            if frame == 200 {
                eye = Vec2::new(900.0, -40.0);
            }
            let works = clipmap.follow(eye, &[], 2);
            draw(&mut drawn, &works, size);
            for level in clipmap.finest()..LEVELS {
                let texel = texel(size as u32, level);
                let middle = (eye / texel).floor().as_ivec2();
                let reach = size / 2 - STEP;
                for at in [IVec2::ZERO, IVec2::new(reach, -reach), IVec2::new(-reach, reach), IVec2::new(-reach, 3), IVec2::new(5, reach - 1)] {
                    let place = middle + at;
                    let cell = place.rem_euclid(IVec2::splat(size));
                    assert_eq!(drawn[level].0[(cell.y * size + cell.x) as usize], Some(place), "frame {frame}, level {level}");
                }
            }
            assert!(frame < 4 || (200..204).contains(&frame) || clipmap.finest() <= 2, "frame {frame}: {}", clipmap.finest());
        }
    }

    #[test]
    fn standing_still_costs_nothing_and_a_step_little() {
        let mut clipmap = Clipmap::default();
        clipmap.clear(1024);
        for _ in 0..LEVELS {
            assert!(clipmap.follow(Vec2::ZERO, &[], 1).len() == 1);
        }
        assert_eq!(clipmap.finest(), 0);
        assert!(clipmap.follow(Vec2::ZERO, &[], 1).is_empty());
        let texels: u32 =
            clipmap.follow(Vec2::new(0.1, 0.0), &[], 1).iter().flat_map(|work| &work.pieces).map(|piece| piece.size.x * piece.size.y).sum();
        assert_eq!(texels, 8 * 1024, "one strip, of the finest level only");
    }

    #[test]
    fn the_wide_levels_come_first_and_an_edit_draws_only_itself() {
        let mut clipmap = Clipmap::default();
        clipmap.clear(1024);
        assert_eq!(clipmap.finest(), LEVELS);
        let works = clipmap.follow(Vec2::ZERO, &[], 2);
        assert_eq!(works.iter().map(|work| work.level).collect::<Vec<_>>(), [7, 6]);
        assert_eq!(clipmap.finest(), 6);
        for _ in 0..3 {
            clipmap.follow(Vec2::ZERO, &[], 2);
        }
        let works = clipmap.follow(Vec2::ZERO, &[Rect::new(1.0, 1.0, 2.0, 1.5)], 0);
        assert_eq!(works.len(), LEVELS, "every level sees it");
        let first = works.iter().find(|work| work.level == 0).unwrap();
        assert_eq!(first.pieces, [Piece { min: UVec2::new(99, 99), size: UVec2::new(102, 52) }]);
        assert!(clipmap.follow(Vec2::ZERO, &[Rect::new(5000.0, 0.0, 5001.0, 1.0)], 0).is_empty(), "nobody sees it");
        // A new look: everything is drawn again, and until then the old one stays.
        clipmap.refresh();
        assert_eq!(clipmap.finest(), 0);
        assert_eq!(clipmap.follow(Vec2::ZERO, &[], 1)[0], Work { level: 0, origin: IVec2::splat(-512), pieces: vec![Piece { min: UVec2::ZERO, size: UVec2::splat(1024) }] });
        assert_eq!(clipmap.finest(), 0);
    }

    /// The same rule as `ground_place` in `ground.wesl`: how far a level is surely good.
    #[test]
    fn the_shader_reads_where_the_window_is() {
        let shader = include_str!("ground.wesl");
        assert!(shader.contains(&format!("const GROUND_REACH: f32 = {REACH};")));
        assert!(shader.contains("(0.5 * size - 10.0) * texel") && STEP + 1 < 10, "a texel around for the filter");
        naga::front::wgsl::parse_str(shader).unwrap_or_else(|error| panic!("{}", error.emit_to_string(shader)));
        // Matrices, vector with the size, then four numbers and what says where the pages are.
        assert_eq!(size_of::<GpuGround>(), 160 + size_of::<GpuGroundPages>());
    }

    #[test]
    fn the_systems_start() {
        IntoSystem::into_system(create).initialize(&mut World::new());
    }
}
