//! Virtual shadow maps for the sun: `docs/virtual-shadow-maps.md`.
//!
//! Around the camera the sun has sixteen shadow maps ([`clipmap`]), each twice as wide as the
//! one before and none of them whole: a frame marks the pages that its pixels need, gives
//! them memory from a pool, draws those that are not valid and keeps the others. All of it
//! on the GPU and in the frame (`pages.wesl`), after the depth of the frame is there and
//! before the lighting reads it.
//!
//! The lighting is Bevy's, and its shaders have one texture for the shadows of the
//! directional lights. In virtual mode that texture is ours ([`Carrier`]): the first layers
//! are a copy of Bevy's, where the spot lights are, the last ones are the pool, and the
//! first pages of the pool hold the page tables and a few parameters. `sample.wesl`, which
//! `axes.rs` puts into Bevy's `shadows.wesl`, reads them.
//!
//! Behind `r.shadows.virtual`.

pub mod clipmap;
mod movers;
mod visualize;
mod windows;

pub use movers::{MovesShadow, ShadowStandsStill, StillShadowChanged};

use bevy::asset::{AssetEventSystems, embedded_asset, load_embedded_asset};
use bevy::camera::visibility::RenderLayers;
use bevy::core_pipeline::prepass::ViewPrepassTextures;
use bevy::core_pipeline::schedule::{Core3d, Core3dSystems, RootNonCameraView};
use bevy::ecs::entity::EntityHashSet;
use bevy::ecs::schedule::ScheduleLabel;
use bevy::light::SimulationLightSystems;
use bevy::math::{Affine3A, Vec3A};
use bevy::pbr::{ExtractedDirectionalLight, ExtractedPointLight, LightEntity, ShadowView, ViewLightEntities, ViewShadowBindings, prepare_lights};
use bevy::prelude::*;
use bevy::shader::Source;
use bevy::render::diagnostic::RecordDiagnostics;
use bevy::render::extract_component::ExtractComponentPlugin;
use bevy::render::render_resource::binding_types::{
    storage_buffer_read_only_sized, storage_buffer_sized, texture_2d_array, texture_depth_2d, texture_storage_2d, uniform_buffer,
};
use bevy::render::render_resource::*;
use bevy::render::renderer::{RenderContext, RenderDevice, RenderQueue, ViewQuery};
use bevy::render::view::{ExtractedView, ViewUniform, ViewUniformOffset, ViewUniforms};
use bevy::render::{Extract, ExtractSchedule, Render, RenderApp, RenderSystems};
use bytemuck::{Pod, Zeroable};

use crate::facet::readback::ReadbackRing;
use crate::scalability::RenderScalability;
use clipmap::{CODE_ZERO, LEVEL_PAGES, LEVELS, Levels, PAGE};
pub(crate) use windows::VirtualSunLight;
use windows::{Changed, Report, Reports, VirtualShadowView, VirtualSun};

/// Words of a level in the places of a frame: `VSM_LEVEL_WORDS` in `frame.wesl`.
const LEVEL_WORDS: u64 = 21845;
/// The first physical pages hold the tables and the parameters: `RESERVED` in `pages.wesl`.
const RESERVED: u32 = 17;
/// The most physical pages a table entry can name: `PHYSICAL` in `pages.wesl`.
const MOST_PAGES: u32 = 0x1fff - 1;
/// Counters at the head of the lists: `LISTS` in `pages.wesl`. From `CULLED` on they are what
/// Facet's culling counted in the frame.
const COUNTERS: u64 = 48;
const CULLED: u64 = 16;
/// Words of the requests: a bit for each page of each level.
const REQUEST_WORDS: u64 = LEVELS as u64 * 512;
/// The squares of Bevy's meshes in a frame. Each is a view of the light and a layer of Bevy's
/// texture, whatever cascades the light has (`lend_engine_cascades` in `sun_shadows.rs`).
pub(crate) const SQUARES: usize = 6;
/// More places than this where something changed at a time are everywhere.
const MOST_CHANGES: usize = 256;
/// What moves has the shapes that a picture of so many rows asks for, and as far as in one it
/// is drawn at every frame, however many more rows the screen has: those of 1080 drawn at two
/// thirds. On a larger screen its cost grew with the pixels, while its penumbra stayed as wide
/// and what sways far away as small.
const MOVING_ROWS: f32 = 724.0;
/// `VSM_SOFT_LEVEL` in `frame.wesl`.
const SOFT_LEVEL: u32 = 6;
/// The depth of the pool, and of Bevy's shadow maps.
const DEPTH_FORMAT: TextureFormat = bevy::pbr::CORE_3D_SHADOW_MAP_FORMAT;
/// What the rasters write the depth of a frame into, with `atomicMax`.
const SCRATCH_FORMAT: TextureFormat = TextureFormat::R32Uint;

/// Whether the sun has a virtual shadow map: `r.shadows.virtual`, on a card that runs Facet. On the
/// others it keeps its cascades, as they would be without the option.
pub fn wanted(shadows: &crate::scalability::ShadowsScalability, support: Option<&crate::facet::FacetSupport>) -> bool {
    shadows.virtual_maps && support.is_some_and(|support| support.supported())
}

/// What reads the pages, in Bevy's `shadows.wesl` (`axes.rs` puts it there), and what stands there
/// until the mode is on for the first time.
const IN_SHADERS: &str = include_str!("sample.wesl");
pub(crate) const NOT_IN_SHADERS: &str = include_str!("none.wesl");

/// Whether the shaders with light in them can read the pages.
#[derive(Resource, Default)]
pub(crate) struct ShadersReadPages {
    /// Bevy's `shadows.wesl`, once it has loaded.
    pub shader: Option<AssetId<Shader>>,
    changed: bool,
    /// The renderer has the changed one too: from this frame on.
    pub ready: bool,
}

/// Puts the code that reads the pages into the shaders the first time the mode is on. It stays there:
/// every shader with light in it is compiled again when it goes in, and it costs time in all of
/// them, which who never switches the mode on does not pay.
fn read_pages(mut pages: ResMut<ShadersReadPages>, mut shaders: ResMut<Assets<Shader>>) {
    if pages.changed {
        // The renderer hears of a change when the assets have said it: a frame later.
        if !pages.ready {
            pages.ready = true;
        }
        return;
    }
    let Some(mut shader) = pages.shader.and_then(|id| shaders.get_mut(id)) else { return };
    let (Source::Wesl(text) | Source::Wgsl(text)) = &shader.source else { return };
    let text = text.replacen(NOT_IN_SHADERS, IN_SHADERS, 1);
    shader.source = Source::Wesl(text.into());
    pages.changed = true;
}

pub struct VirtualShadowsPlugin;

impl Plugin for VirtualShadowsPlugin {
    fn build(&self, app: &mut App) {
        bevy::shader::load_shader_library!(app, "frame.wesl");
        embedded_asset!(app, "pages.wesl");
        embedded_asset!(app, "resolve.wesl");
        visualize::build(app);
        let reports = Reports::default();
        app.init_resource::<ShadersReadPages>()
            .init_resource::<VirtualSun>()
            .init_resource::<movers::MeshShadows>()
            .add_message::<StillShadowChanged>()
            .register_type::<MovesShadow>()
            .register_type::<ShadowStandsStill>()
            .add_observer(movers::left)
            .add_systems(
                PostUpdate,
                (
                    // Off, nobody asks which meshes move. The first time it runs it looks at
                    // all of them: they are new to it.
                    movers::follow_meshes
                        .run_if(windows::is_on)
                        .after(read_pages)
                        .after(TransformSystems::Propagate)
                        .after(bevy::camera::visibility::VisibilitySystems::CalculateBounds)
                        .before(windows::place_squares),
                    movers::sort_casters.after(SimulationLightSystems::CheckLightVisibility),
                ),
            )
            .add_systems(PostUpdate, read_pages.run_if(windows::wanted).after(AssetEventSystems).after(crate::axes::patch_shaders))
            .insert_resource(reports.clone())
            .add_plugins((ExtractComponentPlugin::<VirtualShadowView>::default(), ExtractComponentPlugin::<VirtualSunLight>::default()))
            .add_systems(
                PostUpdate,
                windows::place_squares
                    .after(read_pages)
                    .after(SimulationLightSystems::UpdateDirectionalLightCascades)
                    .after(crate::sun_shadows::raise_cascades)
                    .before(SimulationLightSystems::UpdateLightFrusta),
            );
        let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
        render_app
            .insert_resource(reports)
            .init_resource::<VirtualShadowSettings>()
            .init_resource::<VirtualShadows>()
            .init_resource::<ShadowChanges>()
            .add_systems(ExtractSchedule, (extract_settings, extract_meshes))
            .add_systems(
                Render,
                (
                    (make_pipelines, mark_the_sun).before(prepare_lights).in_set(RenderSystems::CreateViews),
                    // The sets of the renderer are in order only for systems the scheduler sees
                    // touching the same data, and `prepare_lights` gives the views their shadow
                    // textures and light views through commands: without saying so this ran
                    // on those of the frame before.
                    // Facet says what changed among its instances as it writes them.
                    prepare.after(prepare_lights).after(crate::facet::render::prepare_views).in_set(RenderSystems::PrepareResources),
                    read_report.in_set(RenderSystems::Cleanup),
                ),
            )
            // After the depth of the frame is there, and after Bevy has drawn its meshes into
            // the squares of this frame (nothing else puts its shadow passes before ours: left to
            // itself the pass took the squares of the frame before).
            .add_systems(
                Core3d,
                virtual_shadow_pass
                    .after(Core3dSystems::Prepass)
                    .after(bevy::pbr::per_view_shadow_pass::<{ bevy::pbr::EARLY_SHADOW_PASS }>)
                    .after(bevy::pbr::per_view_shadow_pass::<{ bevy::pbr::LATE_SHADOW_PASS }>)
                    // It copies the shadow maps of a second sun, with Facet in them.
                    .after(crate::facet::render::shadow_pass)
                    .before(Core3dSystems::MainPass),
            );
    }
}

/// What changed among the things that cast a shadow, as whoever draws them into the pages
/// tells it (Facet, in `facet/render.rs`). Boxes of the world, low and high corner, taken by
/// the frame that hears of them.
///
/// Nothing of it throws away a page that is on screen: the ground comes into a new page some
/// frames after Facet, and its shadow would go out and come back wherever a cell of a large
/// world loads.
#[derive(Resource, Default)]
pub(crate) struct ShadowChanges {
    /// Where something of Facet's that stands still appeared: it is drawn over what the pages
    /// hold, in the same frame.
    appeared: Vec<(Vec3, Vec3)>,
    /// Where something that stood still is not there any more, or is another thing: the pages
    /// on screen are drawn again when their turn comes (`windows.rs`).
    gone: Vec<(Vec3, Vec3)>,
    /// The same of Bevy's meshes, and where one appeared: the main world knows already.
    meshes: Vec<(Vec3, Vec3)>,
    /// Something changed and nobody can say where (meshes or finer detail of them that have
    /// just loaded): all the pages on screen are drawn again in turn.
    everywhere: bool,
    /// There is something that moves without going anywhere (a plant in the wind, a flag): near
    /// the camera every page has a part that is drawn at every frame. Said again at every
    /// frame.
    pub sways: bool,
    /// What moves by itself in this frame, or has moved: it is drawn at every frame, at every
    /// level, into the pages of what moves. Said again at every frame.
    pub moving: Vec<(Vec3, Vec3)>,
    /// The same of Bevy's meshes (`movers.rs`).
    moving_meshes: Vec<(Vec3, Vec3)>,
}

/// What the main world knows of Bevy's meshes: where those that stand still changed, taken
/// from it, and where those that move are.
fn extract_meshes(mut main_world: ResMut<bevy::render::MainWorld>, mut changes: ResMut<ShadowChanges>) {
    let Some(mut meshes) = main_world.get_resource_mut::<movers::MeshShadows>() else { return };
    changes.meshes.append(&mut meshes.sent);
    changes.moving_meshes.clone_from(&meshes.moving);
}

impl ShadowChanges {
    /// Something of Facet's that stands still is there from this frame on.
    pub(crate) fn appeared(&mut self, low: Vec3, high: Vec3) {
        self.appeared.push((low, high));
    }

    /// Something that stood still is not there any more, or is not as it was.
    pub(crate) fn gone(&mut self, low: Vec3, high: Vec3) {
        self.gone.push((low, high));
    }

    /// What stands still changed, and nobody can say where.
    pub(crate) fn everywhere(&mut self) {
        self.everywhere = true;
    }
}

/// The words of a bit for each page of each level.
const MASK_WORDS: usize = LEVELS * 512;

/// Whether two places are the same one. What is written in the coordinates of a parent and back
/// comes out with another last digit, and that is no movement. (Compared with where a thing was
/// when it was last seen to go, and not with the frame before: slowly it goes all the same.)
pub(crate) fn same_place(a: &Affine3A, b: &Affine3A) -> bool {
    let near = |a: Vec3A, b: Vec3A, least: f32, share: f32| (a - b).abs().max_element() <= least + share * a.abs().max_element();
    let (m, n) = (&a.matrix3, &b.matrix3);
    near(a.translation, b.translation, 2e-5, 5e-7)
        && near(m.x_axis, n.x_axis, 0.0, 1e-6)
        && near(m.y_axis, n.y_axis, 0.0, 1e-6)
        && near(m.z_axis, n.z_axis, 0.0, 1e-6)
}

/// For how long something that moved has to stand still before it is drawn into the pages of
/// what stands still: that means drawing them again, and once more when it goes. So what starts
/// and stops again and again waits longer each time, and is left among what moves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Rest(u32);

impl Default for Rest {
    fn default() -> Self {
        Self(Self::LEAST)
    }
}

impl Rest {
    /// Frames: two seconds of a game that runs at 60.
    const LEAST: u32 = 120;
    const MOST: u32 = 64 * Self::LEAST;

    pub(crate) fn frames(self) -> u32 {
        self.0
    }

    /// It moved again, after it stood still for so many frames.
    pub(crate) fn broken(self, stood: u32) -> Self {
        if self.forgotten(stood) { Self::default() } else { Self((self.0 * 2).min(Self::MOST)) }
    }

    /// It stood for so long that what it did before says nothing any more.
    pub(crate) fn forgotten(self, stood: u32) -> bool {
        stood > 8 * self.0
    }
}

/// Where something that stands still went away or appeared in the last frames: a bit for each
/// page. A page that is on screen then waits for its turn to be drawn again; if it leaves the
/// screen meanwhile it is freed, or it would keep what is not there any more for as long as
/// pages are kept.
#[derive(Default)]
struct Stale {
    /// Since [`Self::since`], and in as many frames before that.
    now: Vec<u32>,
    before: Vec<u32>,
    since: u32,
}

/// The frames a round over what changed may take, from the change to its last square.
const TURN: u32 = 64;

impl Stale {
    /// Adds the pages of this frame, and gives those of the last ones: none, when nothing
    /// changed for a while.
    fn follow(&mut self, frame: u32, changed: Option<&[u32]>) -> Option<Vec<u32>> {
        if frame.wrapping_sub(self.since) >= TURN {
            self.before = std::mem::take(&mut self.now);
            self.since = frame;
        }
        if let Some(changed) = changed {
            self.now.resize(MASK_WORDS, 0);
            self.now.iter_mut().zip(changed).for_each(|(all, word)| *all |= word);
        }
        match (self.now.is_empty(), self.before.is_empty()) {
            (true, true) => None,
            (true, false) => Some(self.before.clone()),
            (false, true) => Some(self.now.clone()),
            (false, false) => Some(self.now.iter().zip(&self.before).map(|(a, b)| a | b).collect()),
        }
    }
}

/// Whether the main world counts its frames anew: it had no sun with shadows, or no camera
/// to look at them, for a while, and did not follow what changed meanwhile.
fn started_over(before: u32, now: u32) -> bool {
    now.wrapping_sub(before) as i32 <= 0
}

/// Sets the bits of the pages a box falls on, in some levels.
fn mark_pages(mask: &mut [u32], levels: &Levels, among: std::ops::Range<usize>, low: Vec3, high: Vec3) {
    const { assert!(LEVEL_PAGES == u128::BITS) };
    for level in among {
        let Some((first, last)) = levels.pages_of(level, low, high) else { continue };
        // A row of a level is 128 bits, and goes around as the table does (`clipmap::slot`).
        let wide = (last.x - first.x + 1) as u32;
        let row = if wide >= u128::BITS { u128::MAX } else { ((1 << wide) - 1u128).rotate_left(first.x.rem_euclid(LEVEL_PAGES as i32) as u32) };
        for y in first.y..=last.y {
            let at = level * 512 + y.rem_euclid(LEVEL_PAGES as i32) as usize * 4;
            for (word, shift) in mask[at..at + 4].iter_mut().zip([0, 32, 64, 96]) {
                *word |= (row >> shift) as u32;
            }
        }
    }
}

/// `r.shadows.virtual*`.
#[derive(Resource, Clone, Copy, PartialEq, Debug)]
pub(crate) struct VirtualShadowSettings {
    pub enabled: bool,
    pub bias: f32,
    pub pool_pages: u32,
    pub pages_per_frame: u32,
    pub stats: bool,
    /// Texels a surface is read off along its normal, and towards the light.
    pub offsets: [f32; 2],
    /// The levels with texels up to this many metres draw what moves at every frame.
    pub moving_texel: f32,
    /// How many pages for what moves there may be in a frame.
    pub moving_pages: u32,
    /// What moves is not drawn with texels finer than this many metres.
    pub moving_finest: f32,
    /// Texels the shape of what moves may be off by.
    pub moving_error: f32,
    /// `r.shadows.plant_reach`, which the culling reads (`vsm_plant_texel` in `cull.wesl`).
    pub plant_reach: f32,
}

impl Default for VirtualShadowSettings {
    fn default() -> Self {
        let shadows = crate::scalability::ShadowsScalability::default();
        Self {
            // Until the main world says that it can be.
            enabled: false,
            bias: shadows.virtual_resolution_bias,
            pool_pages: shadows.virtual_pool_pages,
            pages_per_frame: shadows.virtual_pages_per_frame,
            stats: shadows.virtual_stats,
            offsets: [shadows.virtual_normal_offset, shadows.virtual_depth_offset],
            moving_texel: shadows.virtual_moving_texel / 1000.0,
            moving_pages: shadows.virtual_moving_pages,
            moving_finest: shadows.virtual_moving_finest_texel / 1000.0,
            moving_error: shadows.virtual_moving_error,
            plant_reach: shadows.plant_reach,
        }
    }
}

fn extract_settings(
    scalability: Extract<Option<Res<RenderScalability>>>,
    pages: Extract<Option<Res<ShadersReadPages>>>,
    support: Option<Res<crate::facet::FacetSupport>>,
    mut settings: ResMut<VirtualShadowSettings>,
) {
    let Some(scalability) = scalability.as_ref() else { return };
    let shadows = &scalability.shadows;
    let now = VirtualShadowSettings {
        // The rasters write the depth with atomics on textures, as Facet does. (`windows::is_on`.)
        enabled: wanted(shadows, support.as_deref()) && pages.as_ref().is_some_and(|pages| pages.ready),
        bias: shadows.virtual_resolution_bias.clamp(-2.0, 4.0),
        pool_pages: shadows.virtual_pool_pages.clamp(256, MOST_PAGES),
        pages_per_frame: shadows.virtual_pages_per_frame.clamp(64, 4096),
        stats: shadows.virtual_stats,
        offsets: [shadows.virtual_normal_offset.clamp(0.0, 64.0), shadows.virtual_depth_offset.clamp(0.0, 64.0)],
        moving_texel: shadows.virtual_moving_texel.clamp(0.0, 1000.0) / 1000.0,
        moving_pages: shadows.virtual_moving_pages.clamp(0, 2048),
        moving_finest: shadows.virtual_moving_finest_texel.clamp(0.0, 100.0) / 1000.0,
        moving_error: shadows.virtual_moving_error.clamp(1.0, 8.0),
        plant_reach: shadows.plant_reach.max(0.0),
    };
    if *settings != now {
        *settings = now;
    }
}

/// `VsmLevel` in `frame.wesl`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, Default)]
struct GpuLevel {
    anchor_page: [i32; 2],
    window: [i32; 2],
    offset: [f32; 2],
    depth: f32,
    epoch: u32,
}

/// `VsmFrame` in `frame.wesl`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuFrame {
    axis_x: [f32; 4],
    axis_y: [f32; 4],
    axis_z: [f32; 4],
    anchor: [f32; 4],
    eye: [f32; 4],
    bias: f32,
    frame: u32,
    light_epoch: u32,
    pool_pages: u32,
    layer_pages: u32,
    places: u32,
    scratch_pages: u32,
    reset: u32,
    squares: u32,
    square_pages: u32,
    moving_levels: u32,
    moving_pages: u32,
    moving_drawn: u32,
    turn: f32,
    moving_error: f32,
    smallest: f32,
    moving_seen: f32,
    pad: [f32; 3],
    changed_at: [u32; LEVELS],
    levels: [GpuLevel; LEVELS],
    /// What the lighting reads (`sample.wesl`): 0 to 8 the axes, 9 to 11 the anchor, 12 the
    /// bias, 13 and 14 how far off a surface it is read, then eight for each level from 16 on.
    params: [u32; 144],
}

/// How much larger than those of a picture of `rows` rows the pixels are that what moves is
/// drawn for, the other way around: 1, or less with more than [`MOVING_ROWS`]. By the rows and
/// not by how small a pixel is: a spyglass has small pixels too, and there the shadow of a leaf
/// has to be that of the leaf on screen.
fn moving_seen(rows: f32) -> f32 {
    (MOVING_ROWS / rows.max(1.0)).min(1.0)
}

/// The levels what moves is drawn in, a bit each: from `first` on. When its shape may be off by more
/// than two texels (`error`), not in the one below [`SOFT_LEVEL`]: all the finer pixels ask for the
/// pages of that, which are drawn anyway, and the one below is filled from them. (If what sways is
/// drawn as far as there: in `levels` levels.)
fn moving_drawn(first: u32, levels: u32, error: f32) -> u32 {
    let drawn = u32::MAX << first;
    if error > 2.0 && first + 1 < SOFT_LEVEL && SOFT_LEVEL < levels { drawn & !(1 << (SOFT_LEVEL - 1)) } else { drawn }
}

/// How many levels, from the finest on, have texels of `texel` metres at most.
fn moving_levels(texel: f32) -> u32 {
    (0..LEVELS).take_while(|level| clipmap::texel(*level) as f32 <= texel).count() as u32
}

impl GpuFrame {
    fn new(levels: &Levels, eye: Vec3, pixel: f32, bias: f32, offsets: [f32; 2]) -> Self {
        let mut params = [0; 144];
        params[..9].copy_from_slice(&levels.axes.codes);
        for axis in 0..3 {
            params[9 + axis] = (levels.anchor[axis] + CODE_ZERO) as u32;
        }
        params[12] = ((bias + 8.0) * 65536.0).round() as u32;
        params[13] = (offsets[0] * 65536.0).round() as u32;
        params[14] = (offsets[1] * 65536.0).round() as u32;
        let mut gpu_levels = [GpuLevel::default(); LEVELS];
        for (index, level) in levels.levels.iter().enumerate() {
            let code = |value: i32| (value + CODE_ZERO) as u32;
            let at = 16 + index * 8;
            params[at..at + 7].copy_from_slice(&[
                code(level.anchor_page.x),
                code(level.anchor_page.y),
                code(level.window.x),
                code(level.window.y),
                level.offset[0],
                level.offset[1],
                level.depth,
            ]);
            gpu_levels[index] = GpuLevel {
                anchor_page: level.anchor_page.to_array(),
                window: level.window.to_array(),
                offset: level.offset_metres(index).to_array(),
                depth: level.depth_of_anchor(),
                epoch: level.epoch,
            };
        }
        Self {
            axis_x: levels.axes.row(0).extend(0.0).to_array(),
            axis_y: levels.axes.row(1).extend(0.0).to_array(),
            axis_z: levels.axes.row(2).extend(0.0).to_array(),
            anchor: levels.anchor.as_vec3().extend(0.0).to_array(),
            eye: eye.extend(pixel).to_array(),
            bias,
            frame: 0,
            light_epoch: levels.light_epoch,
            pool_pages: 0,
            layer_pages: 0,
            places: 0,
            scratch_pages: 0,
            reset: 0,
            squares: 0,
            square_pages: 1,
            moving_levels: 0,
            moving_pages: 0,
            moving_drawn: u32::MAX,
            turn: levels.turn,
            moving_error: 1.0,
            // What is lower than the shadow is read at has none on what it stands on. (Not
            // less than a quarter of a texel: that much is never in the middle of one.)
            smallest: (offsets[0] * 0.5).max(0.25),
            moving_seen: 1.0,
            pad: [0.0; 3],
            changed_at: [0; LEVELS],
            levels: gpu_levels,
            params,
        }
    }
}

/// `Page` in `pages.wesl`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuPage {
    level: u32,
    page: [i32; 2],
    asked: u32,
    epoch: u32,
    light_epoch: u32,
    drift: f32,
    drawn: u32,
}

/// `Square` in `pages.wesl` and `resolve.wesl`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, Default)]
struct GpuSquare {
    level: u32,
    layer: u32,
    first: [i32; 2],
}

/// The compute and render pipelines of the pages.
#[derive(Resource)]
struct Pipelines {
    buffers_layout: BindGroupLayoutDescriptor,
    view_layout: BindGroupLayoutDescriptor,
    resolve_layout: BindGroupLayoutDescriptor,
    /// The same, and the layers of the pool that stand still, to read.
    moving_layout: BindGroupLayoutDescriptor,
    mark: CachedComputePipelineId,
    coarse: CachedComputePipelineId,
    keep: CachedComputePipelineId,
    allocate: CachedComputePipelineId,
    allocate_moving: CachedComputePipelineId,
    clear_moving: CachedComputePipelineId,
    coarser: CachedComputePipelineId,
    finish: CachedComputePipelineId,
    whole: CachedComputePipelineId,
    tell: CachedComputePipelineId,
    drawn: CachedRenderPipelineId,
    /// The same pages, over what they hold.
    added: CachedRenderPipelineId,
    table: CachedRenderPipelineId,
    square: CachedRenderPipelineId,
    moving: CachedRenderPipelineId,
    mirror: CachedRenderPipelineId,
}

/// The first time the mode is on: most games never need them, and a card without Facet's features
/// may not even be able to make them.
fn make_pipelines(mut commands: Commands, settings: Res<VirtualShadowSettings>, made: Option<Res<Pipelines>>, cache: Res<PipelineCache>, asset_server: Res<AssetServer>) {
    if !settings.enabled || made.is_some() {
        return;
    }
    let pages = load_embedded_asset!(asset_server.as_ref(), "pages.wesl");
    let resolve = load_embedded_asset!(asset_server.as_ref(), "resolve.wesl");
    let write = || storage_buffer_sized(false, None);
    let read = || storage_buffer_read_only_sized(false, None);
    let buffers_layout = BindGroupLayoutDescriptor::new(
        "virtual_shadow_pages",
        &BindGroupLayoutEntries::with_indices(ShaderStages::COMPUTE, ((0, write()), (1, write()), (2, write()), (3, write()), (4, write()), (5, write()), (6, read()), (7, write()), (8, read()), (37, read()))),
    );
    let view_layout = BindGroupLayoutDescriptor::new(
        "virtual_shadow_view",
        &BindGroupLayoutEntries::with_indices(ShaderStages::COMPUTE, ((0, uniform_buffer::<ViewUniform>(true)), (1, texture_depth_2d()))),
    );
    let resolve_entries = BindGroupLayoutEntries::with_indices(
        ShaderStages::VERTEX_FRAGMENT | ShaderStages::COMPUTE,
        (
            (2, read()),
            (4, read()),
            // (One that the vertex stage may write is a feature that a card may not have.)
            (5, texture_storage_2d(SCRATCH_FORMAT, StorageTextureAccess::ReadWrite).visibility(ShaderStages::FRAGMENT | ShaderStages::COMPUTE)),
            (6, read()),
            (7, texture_2d_array(TextureSampleType::Depth)),
            (8, read()),
            (37, read()),
        ),
    );
    let resolve_layout = BindGroupLayoutDescriptor::new("virtual_shadow_resolve", &resolve_entries);
    let still = BindGroupLayoutEntries::with_indices(ShaderStages::FRAGMENT, ((0, read()), (9, texture_2d_array(TextureSampleType::Depth))));
    let moving_layout = BindGroupLayoutDescriptor::new("virtual_shadow_resolve_moving", &[&resolve_entries[..], &still[..]].concat());
    let compute = |entry: &'static str, layout: Vec<BindGroupLayoutDescriptor>| {
        cache.queue_compute_pipeline(ComputePipelineDescriptor {
            label: Some(format!("virtual_shadow_{entry}").into()),
            layout,
            immediate_size: 8,
            shader: pages.clone(),
            entry_point: Some(entry.into()),
            ..default()
        })
    };
    let render = |vertex: &'static str, fragment: &'static str, compare: CompareFunction| {
        // The pages of what moves read the layers of what stands still: another layout.
        let moving = fragment == "moving_fragment";
        let shader_defs: Vec<bevy::shader::ShaderDefVal> = if moving { vec!["MOVING".into()] } else { Vec::new() };
        cache.queue_render_pipeline(RenderPipelineDescriptor {
            label: Some(format!("virtual_shadow_{fragment}").into()),
            layout: vec![if moving { moving_layout.clone() } else { resolve_layout.clone() }],
            immediate_size: 8,
            vertex: VertexState { shader: resolve.clone(), shader_defs: shader_defs.clone(), entry_point: Some(vertex.into()), ..default() },
            fragment: Some(FragmentState { shader: resolve.clone(), shader_defs, entry_point: Some(fragment.into()), ..default() }),
            depth_stencil: Some(DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(compare),
                stencil: default(),
                bias: default(),
            }),
            ..default()
        })
    };
    let buffers = vec![buffers_layout.clone()];
    let with_view = vec![buffers_layout.clone(), view_layout.clone()];
    commands.insert_resource(Pipelines {
        mark: compute("mark", with_view.clone()),
        coarse: compute("coarse", with_view),
        keep: compute("keep", buffers.clone()),
        allocate: compute("allocate", buffers.clone()),
        allocate_moving: compute("allocate_moving", buffers.clone()),
        clear_moving: cache.queue_compute_pipeline(ComputePipelineDescriptor {
            label: Some("virtual_shadow_clear_moving".into()),
            layout: vec![resolve_layout.clone()],
            immediate_size: 8,
            shader: resolve.clone(),
            entry_point: Some("clear_moving".into()),
            ..default()
        }),
        coarser: compute("coarser", buffers.clone()),
        finish: compute("finish", buffers.clone()),
        whole: compute("whole", buffers.clone()),
        tell: compute("tell", buffers),
        // A page drawn in this frame takes the place of what was there, or goes on top of it
        // where something appeared; Bevy's meshes go on top of it where they are nearer to
        // the light.
        drawn: render("drawn_vertex", "drawn_fragment", CompareFunction::Always),
        added: render("drawn_vertex", "drawn_fragment", CompareFunction::Greater),
        table: render("table_vertex", "table_fragment", CompareFunction::Always),
        square: render("square_vertex", "square_fragment", CompareFunction::Greater),
        moving: render("moving_vertex", "moving_fragment", CompareFunction::Always),
        mirror: render("mirror_vertex", "mirror_fragment", CompareFunction::Always),
        buffers_layout,
        view_layout,
        resolve_layout,
        moving_layout,
    });
}

/// The texture the lighting reads the shadows of the directional lights from, in virtual
/// mode: Bevy's layers first, then the pool, its first layer last.
struct Carrier {
    texture: Texture,
    /// All of it, as Bevy's shaders bind it.
    view: TextureView,
    /// Each layer of the pool, to draw into: those of the pages that stand still, then
    /// those of the pages for what moves.
    pool: Vec<TextureView>,
    /// Each of the layers that Bevy's are copied into.
    mirrors: Vec<TextureView>,
    /// The layers of the pages that stand still, to read while drawing into the others.
    still: TextureView,
    still_layers: u32,
    side: u32,
    /// Layers of Bevy's texture, copied here ([`mirrored_layers`]).
    mirrored: u32,
}

/// How many of the `theirs` layers of Bevy's texture ours has room for: none while the sun is the
/// only light in it, whose squares are read from there (`nobody_else`), sixteen megabytes each.
/// Otherwise all of them, a few at a time: lamps come one after the other.
fn mirrored_layers(nobody_else: bool, theirs: u32) -> u32 {
    if nobody_else { 0 } else { theirs.next_multiple_of(4) }
}

/// What the pages of a frame are kept in.
struct Buffers {
    frame: Buffer,
    places: Buffer,
    requests: Buffer,
    table: Buffer,
    /// A [`GpuPage`] for each physical page of what stands still.
    pool: Buffer,
    lists: Buffer,
    squares: Buffer,
    moving: Buffer,
    /// Three bits for each page of each level, for the main world: `Report`.
    told: Buffer,
    /// What the other views of the frame ask for (split screen, a second camera of the
    /// editor), laid as the requests: they go before or after the camera the levels are
    /// around, and its pass takes what they left since the last one.
    others: Buffer,
    /// The pages what moves falls on, then those where something changed, then those where
    /// something appeared: a bit each.
    changes: Buffer,
    pool_pages: u32,
    moving_pages: u32,
    places_in_frame: u32,
    scratch_pages: u32,
    scratch: TextureView,
    group: BindGroup,
    /// The same, with `others` in the place of the requests.
    group_of_others: BindGroup,
    /// The counters and the pages that wait for Bevy's meshes, on their way to the CPU.
    report: ReadbackRing,
}

/// The virtual shadow map of the sun in this frame.
#[derive(Resource, Default)]
pub(crate) struct VirtualShadows {
    carrier: Option<Carrier>,
    buffers: Option<Buffers>,
    frame: u32,
    /// The sun is virtual in this frame: the entity of the light.
    sun: Option<Entity>,
    /// The camera the levels follow, and the levels, when there is something to do.
    active: Option<(Entity, Levels)>,
    /// The views that see the sun: their shaders read our texture, and they ask for pages.
    /// The others (a preview of the editor, with a light of its own) keep Bevy's.
    viewers: EntityHashSet,
    /// No other directional light has shadows.
    alone: bool,
    /// The views of the sun that are squares of pages, not cascades.
    squares: Vec<Entity>,
    /// Bevy's own shadow texture, which our own takes the place of in the shaders, how
    /// many squares of Bevy's meshes it holds in this frame, and the pages along one.
    theirs: Option<(TextureView, u32, u32)>,
    /// The pages of [`ShadowChanges`] were marked in the frame before: they are to be wiped.
    marked: bool,
    /// Something appeared in this frame, and goes over what the pages hold.
    adds: bool,
    /// The epoch of the light in the last frame, to say when it jumps.
    light_epoch: u32,
    /// Shaders that were being compiled in the last frame.
    compiling: usize,
    /// By how many levels the texels are coarser than asked for, so that there are pages for
    /// all of them ([`Pressure`]).
    pressure: Pressure,
    /// The pages for what moves the last known frame asked for, and how many there may be in
    /// this one: whole layers of the pool, each a pass of its own, and no more than needed.
    moving_asked: Option<u32>,
    moving_most: u32,
    /// The levels that show what moves at every frame, and those it is drawn in ([`moving_drawn`]).
    moving_levels: u32,
    moving_drawn: u32,
    /// How far the plants of the pages cast ([`VirtualShadowSettings::plant_reach`]).
    plant_reach: f32,
    /// The last frame of the main world that was drawn (`VirtualShadowView::serial`).
    serial: u32,
    /// Of the squares the main world placed in it, how many Bevy drew: all of them.
    drawn_squares: (usize, usize),
    stale: Stale,
    /// Nothing drawn before is of use: the pool or the textures are new.
    reset: bool,
    /// Layers of Bevy's own texture that were drawn in this frame and are not squares: spot
    /// lights, another sun.
    copy: Vec<u32>,
    /// The texture they were last copied from.
    copied: Option<TextureId>,
    /// The texture the pages are still in, and how many layers it has before them: ours was made
    /// anew with more, and the pass takes them from there.
    pages_in: Option<(Texture, u32)>,
    /// The frame the counters were last written in the log.
    told: u32,
}

/// The pages a picture needs follow how many pixels it has: twice as many a side, four times
/// the pages. When the pool, or the pages for what moves, are fewer than that, the texels get
/// coarser, all of them a little, instead of a part of the picture without its page.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Pressure {
    /// Added to `r.shadows.virtual_resolution_bias`.
    bias: f32,
}

impl Pressure {
    /// The share of the pool the pages on screen may take: the rest keeps what was just left.
    const SHARE: f32 = 0.8;
    /// At most so many levels.
    const MOST: f32 = 4.0;

    /// `asked`, `moving`: how many pages a frame asked for, each with how many there are. The
    /// frame is of two or three frames ago, so it goes there a step at a time.
    fn follow(&mut self, asked: (u32, u32), moving: (u32, u32)) {
        let load = |(asked, there): (u32, u32), share: f32| if there == 0 { 0.0 } else { asked as f32 / (there as f32 * share) };
        let load = load(asked, Self::SHARE).max(load(moving, 0.95)).max(1e-3);
        // A level more is a quarter of the pages.
        let wanted = (self.bias + 0.5 * load.log2()).clamp(0.0, Self::MOST);
        // Coarser quickly, finer slowly, and not for a page more or less.
        let step = if wanted > self.bias { 0.2 } else { 0.02 };
        if (wanted - self.bias).abs() > 0.02 || wanted == 0.0 {
            self.bias += (wanted - self.bias) * step;
        }
        if self.bias < 1e-3 {
            self.bias = 0.0;
        }
    }
}

/// What Facet needs to draw into the pages of a frame.
pub(crate) struct VirtualTargets<'a> {
    pub camera: Entity,
    pub levels: &'a Levels,
    /// `vsm_frame` in `frame.wesl`.
    pub frame: &'a Buffer,
    /// For each page of each level the place it is drawn into.
    pub places: &'a Buffer,
    /// Where the rasters write the depth.
    pub scratch: &'a TextureView,
    /// Where Facet writes what its culling counted, and from which byte on: whether there was
    /// room for everything (`CULLED` in `pages.wesl`).
    pub culled: (&'a Buffer, u64),
}

impl VirtualShadows {
    /// Whether a view of a light is a square of pages: Facet has nothing to draw into it, it
    /// draws into the pages.
    pub(crate) fn is_square(&self, light_view: Entity) -> bool {
        self.active.is_some() && self.squares.contains(&light_view)
    }

    /// Whether the sun a view sees has its shadow in the pages in this frame, and no other one has
    /// shadows: a shader of the engine can do without the code of the cascades then.
    pub(crate) fn has_the_sun_of(&self, view: Entity) -> bool {
        self.active.is_some() && self.alone && self.viewers.contains(&view)
    }

    pub(crate) fn targets(&self) -> Option<VirtualTargets<'_>> {
        let (camera, levels) = self.active.as_ref()?;
        let buffers = self.buffers.as_ref()?;
        Some(buffers.targets(*camera, levels))
    }
}

/// The depth bias that says to Bevy's shaders that a light has a virtual shadow map
/// (`vsm_is_virtual` in `sample.wesl`): one that nobody gives to a light.
const VIRTUAL_BIAS: f32 = -1e9;

/// Tells Bevy's shaders which light has a virtual shadow map: the one the main world chose
/// (`windows::place_squares`).
fn mark_the_sun(
    settings: Res<VirtualShadowSettings>,
    mut shadows: ResMut<VirtualShadows>,
    pipelines: Option<Res<Pipelines>>,
    cameras: Query<&ViewPrepassTextures, With<VirtualShadowView>>,
    mut lights: Query<(Entity, &mut ExtractedDirectionalLight), With<VirtualSunLight>>,
) {
    shadows.sun = None;
    if !settings.enabled {
        return;
    }
    let Some((entity, mut sun)) = lights.iter_mut().find(|(_, light)| light.shadow_maps_enabled) else { return };
    // In the first frame of the mode there are no pipelines yet, and in the first one of a
    // camera no depth to ask for pages with, while its cascades are squares of pages already:
    // read as either they are nonsense. The sun has no shadow in that frame.
    if pipelines.is_none() || !cameras.iter().any(|prepass| depth_to_mark(prepass).is_some()) {
        sun.shadow_maps_enabled = false;
        return;
    }
    sun.shadow_depth_bias = VIRTUAL_BIAS;
    shadows.sun = Some(entity);
}

/// The levels of the frame, the textures and the buffers, and our texture in the place of
/// Bevy's for every view.
#[allow(clippy::too_many_arguments)]
fn prepare(
    settings: Res<VirtualShadowSettings>,
    mut shadows: ResMut<VirtualShadows>,
    mut changes: ResMut<ShadowChanges>,
    pipelines: Option<Res<Pipelines>>,
    cache: Res<PipelineCache>,
    cameras: Query<(Entity, &ExtractedView, &ViewPrepassTextures, &VirtualShadowView, Option<&ViewLightEntities>)>,
    light_views: Query<&LightEntity>,
    mut bindings: Query<(Entity, &mut ViewShadowBindings, Option<&RenderLayers>)>,
    suns: Query<&ExtractedDirectionalLight>,
    (layers_of, shadow_views, lamps): (
        Query<&RenderLayers, With<ExtractedDirectionalLight>>,
        Query<(&ShadowView, &RootNonCameraView, &LightEntity)>,
        Query<(), With<ExtractedPointLight>>,
    ),
    (device, queue, reports): (Res<RenderDevice>, Res<RenderQueue>, Res<Reports>),
) {
    let shadows = &mut *shadows;
    shadows.active = None;
    shadows.viewers.clear();
    shadows.squares.clear();
    shadows.copy.clear();
    shadows.theirs = None;
    shadows.frame = shadows.frame.wrapping_add(1);
    if !settings.enabled {
        // The memory goes with the mode.
        shadows.carrier = None;
        shadows.buffers = None;
        *changes = default();
        return;
    }
    // A sun that waits a frame for its cascades (`sun_shadows`) has no shadow in that frame:
    // the pages stay.
    let (Some(sun), Some(pipelines)) = (shadows.sun, pipelines) else { return };
    // The camera the levels follow: the main world chose it.
    let Some((camera, view, _, placed, lights_of)) = cameras.iter().find(|(_, _, prepass, ..)| depth_to_mark(prepass).is_some()) else { return };
    // Bevy's own texture, as it gave it to that camera in this frame. (A view that is not
    // drawn any more keeps what it had in its last frame: ours.)
    let Ok((theirs, their_view)) = bindings.get(camera).map(|(_, bindings, _)| (bindings.directional_light_depth_texture.clone(), bindings.directional_light_depth_texture_view.clone())) else {
        return;
    };
    if shadows.carrier.as_ref().is_some_and(|carrier| carrier.view.id() == their_view.id()) {
        return;
    }

    let side = theirs.width();
    let layer_pages = side / PAGE;
    let per_layer = layer_pages * layer_pages;
    let pool_layers = settings.pool_pages.div_ceil(per_layer).max(1);
    let pool_pages = (pool_layers * per_layer).min(MOST_PAGES);
    // The pages for what moves are the physical pages after those of the pool, in layers of
    // their own: the first of them is the first of a layer.
    let moving_seen = moving_seen(view.viewport.w as f32);
    let moving_levels = moving_levels(settings.moving_texel * moving_seen);
    let moving_pages = if pool_pages != pool_layers * per_layer { 0 } else { settings.moving_pages.min(MOST_PAGES - pool_pages) };
    let moving_layers = moving_pages.div_ceil(per_layer);
    let moving_levels = if moving_pages == 0 { 0 } else { moving_levels };
    let moving_first = (clipmap::level_not_finer(settings.moving_finest) as u32).min(moving_levels.saturating_sub(1));
    let moving_drawn = moving_drawn(moving_first, moving_levels, settings.moving_error);
    if shadows.moving_levels != moving_levels || shadows.plant_reach != settings.plant_reach {
        // What the pages that stand still hold is another thing now.
        shadows.moving_levels = moving_levels;
        shadows.plant_reach = settings.plant_reach;
        shadows.reset = true;
    }
    // With nothing that sways only what goes from place to place has pages of its own. (What the
    // others hold is the same either way: nothing that sways is in them.)
    let moving_levels = if changes.sways { moving_levels } else { 0 };
    let layers = pool_layers + moving_layers;
    // Of the layers of Bevy's texture those of the squares go into the pages, and nobody else
    // reads them. The others have to be in ours, in the same places: spot lights and other
    // suns. (Those with nothing that moves in front of them are not drawn again:
    // `light_shadows.rs`.)
    let theirs_layers = theirs.depth_or_array_layers();
    let spot = |view: &ShadowView| view.pass_name.strip_prefix("shadow_spot_light_").and_then(|number| number.parse::<u32>().ok());
    // (Of a lamp that goes out of view Bevy keeps the view of its map, with the number it had: it
    // has no layer any more.)
    let in_view = |light: &LightEntity| matches!(light, LightEntity::Spot { light_entity } if lamps.contains(*light_entity));
    let spots: Vec<(u32, bool)> = shadow_views
        .iter()
        .filter(|(_, _, light)| in_view(light))
        .filter_map(|(view, root, _)| Some((spot(view)?, root.0 != crate::light_shadows::StillShadowMap.intern())))
        .collect();
    shadows.alone = suns.iter().filter(|light| light.shadow_maps_enabled).count() == 1;
    let needed = mirrored_layers(shadows.alone && spots.is_empty(), theirs_layers);
    let before = shadows.carrier.as_ref().filter(|carrier| carrier.side == side && carrier.pool.len() as u32 == layers && carrier.still_layers == pool_layers);
    let mirrored = before.map_or(needed, |carrier| carrier.mirrored.max(needed));
    if before.is_none_or(|carrier| carrier.mirrored != mirrored) {
        // Room for one more lamp: the pages go into the new texture as they are.
        let grown = before.map(|carrier| (carrier.texture.clone(), carrier.mirrored));
        let texture = device.create_texture(&TextureDescriptor {
            label: Some("virtual_shadow_pool"),
            size: Extent3d { width: side, height: side, depth_or_array_layers: mirrored + layers },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: DEPTH_FORMAT,
            usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_SRC | TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let view = texture.create_view(&TextureViewDescriptor {
            label: Some("virtual_shadow_pool_array"),
            dimension: Some(TextureViewDimension::D2Array),
            aspect: TextureAspect::DepthOnly,
            ..default()
        });
        let layer = |index| {
            texture.create_view(&TextureViewDescriptor {
                label: Some("virtual_shadow_pool_layer"),
                dimension: Some(TextureViewDimension::D2),
                base_array_layer: index,
                array_layer_count: Some(1),
                ..default()
            })
        };
        let pool = (0..layers).map(|index| layer(mirrored + layers - 1 - index)).collect();
        let mirrors = (0..mirrored).map(layer).collect();
        let still = texture.create_view(&TextureViewDescriptor {
            label: Some("virtual_shadow_pool_still"),
            dimension: Some(TextureViewDimension::D2Array),
            aspect: TextureAspect::DepthOnly,
            base_array_layer: mirrored + moving_layers,
            array_layer_count: Some(pool_layers),
            ..default()
        });
        shadows.carrier = Some(Carrier { texture, view, pool, mirrors, still, still_layers: pool_layers, side, mirrored });
        shadows.copied = None;
        // (If those of before were still on their way there is nothing to take them from.)
        let lost = shadows.pages_in.take().is_some();
        shadows.pages_in = grown.filter(|_| !lost);
        shadows.reset |= shadows.pages_in.is_none();
    }
    let places_in_frame = settings.pages_per_frame.min(pool_pages);
    if shadows.buffers.as_ref().is_none_or(|buffers| buffers.pool_pages != pool_pages || buffers.places_in_frame != places_in_frame || buffers.moving_pages != moving_pages) {
        shadows.buffers = Some(Buffers::new(&device, &cache, &pipelines, pool_pages, places_in_frame, moving_pages));
        shadows.reset = true;
    }
    let (Some(carrier), Some(buffers)) = (&shadows.carrier, &shadows.buffers) else { return };

    if started_over(shadows.serial, placed.serial) {
        shadows.reset = true;
        shadows.stale = default();
    }
    shadows.serial = placed.serial;
    let eye = view.world_from_view.translation();
    let levels = placed.levels.clone();
    if settings.stats && shadows.light_epoch != levels.light_epoch {
        info!("virtual shadows: the sun jumped, every page is drawn again");
    }
    shadows.light_epoch = levels.light_epoch;
    // What changed, as pages. Something appeared: over what the pages on screen hold, in this
    // frame. Something went away: the main world has them drawn again in their turn. The
    // pages nobody looks at go, either way.
    let changes = &mut *changes;
    let crowd = changes.appeared.len().max(changes.gone.len()).max(changes.meshes.len()) > MOST_CHANGES;
    // What waits for its shader is not drawn, and is missing from the pages made meanwhile.
    let compiling = cache.waiting_pipelines().count();
    let compiled = compiling < std::mem::replace(&mut shadows.compiling, compiling);
    let everywhere = std::mem::take(&mut changes.everywhere) || crowd || compiled;
    if settings.stats && (crowd || !(changes.appeared.is_empty() && changes.gone.is_empty())) {
        info!(
            "virtual shadows: among what stands still {} appeared, {} went away or changed{}",
            changes.appeared.len(),
            changes.gone.len(),
            if crowd { ": the pages on screen are drawn again in turn" } else { "" }
        );
    }
    if everywhere || !(changes.gone.is_empty() && changes.appeared.is_empty()) {
        let mut to_main = reports.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        to_main.everywhere |= everywhere;
        to_main.something = true;
        if !crowd {
            to_main.changed.extend(changes.gone.iter().map(|&(low, high)| Changed { serial: placed.serial, low, high }));
        }
    }
    let moving = moving_pages > 0 && !(changes.moving.is_empty() && changes.moving_meshes.is_empty());
    shadows.adds = !crowd && !changes.appeared.is_empty();
    let mut masks = vec![0u32; 3 * MASK_WORDS];
    let (goes, rest) = masks.split_at_mut(MASK_WORDS);
    let (stale, added) = rest.split_at_mut(MASK_WORDS);
    if moving {
        for (low, high) in changes.moving.iter().chain(&changes.moving_meshes) {
            mark_pages(goes, &levels, moving_levels as usize..LEVELS, *low, *high);
        }
    }
    // (Of too many the pages nobody looks at are only old: `keep` in `pages.wesl`.)
    let some = !crowd && !(changes.gone.is_empty() && changes.meshes.is_empty() && changes.appeared.is_empty());
    if some {
        for (low, high) in changes.gone.iter().chain(&changes.meshes) {
            mark_pages(stale, &levels, 0..LEVELS, *low, *high);
        }
        for (low, high) in &changes.appeared {
            mark_pages(added, &levels, 0..LEVELS, *low, *high);
        }
        stale.iter_mut().zip(&*added).for_each(|(stale, added)| *stale |= added);
    }
    let lately = shadows.stale.follow(shadows.frame, some.then_some(&*stale));
    let marked = moving || lately.is_some();
    if let Some(lately) = lately {
        stale.copy_from_slice(&lately);
    }
    if marked || shadows.marked {
        queue.write_buffer(&buffers.changes, 0, bytemuck::cast_slice(&masks));
    }
    changes.appeared.clear();
    changes.gone.clear();
    changes.meshes.clear();
    shadows.marked = marked;
    // The squares of Bevy's meshes: each is a cascade of the sun for this camera, and its
    // layer of Bevy's texture is the place of its view among those of the camera.
    let mut squares = [GpuSquare::default(); SQUARES];
    let mut count = 0;
    for (layer, light_view) in lights_of.map_or(&[][..], |lights| &lights.lights[..]).iter().enumerate() {
        let Ok(LightEntity::Directional { light_entity, cascade_index }) = light_views.get(*light_view) else { continue };
        if *light_entity != sun {
            shadows.copy.push(layer as u32);
            continue;
        }
        shadows.squares.push(*light_view);
        let Some(square) = placed.squares.get(*cascade_index).filter(|_| count < SQUARES) else { continue };
        // The high bits: its pages are drawn again, or it holds the meshes that move
        // (`AGAIN` and `MOVES` in `pages.wesl`).
        let again = if *cascade_index >= placed.moving_from {
            1 << 30
        } else if *cascade_index >= placed.refresh_from {
            1 << 31
        } else {
            0
        };
        squares[count] = GpuSquare { level: square.level, layer: layer as u32 | again, first: square.first.to_array() };
        count += 1;
    }
    shadows.drawn_squares = (count, placed.squares.len());
    queue.write_buffer(&buffers.squares, 0, bytemuck::cast_slice(&squares));
    // The size of a pixel a metre away.
    let pixel = 2.0 / (view.clip_from_view.y_axis.y.abs() * view.viewport.w as f32).max(1e-6);
    let mut frame = GpuFrame::new(&levels, eye, pixel, settings.bias + shadows.pressure.bias, settings.offsets);
    frame.moving_seen = moving_seen;
    frame.frame = placed.serial;
    frame.squares = count as u32;
    frame.square_pages = placed.square_pages.min(layer_pages).max(1);
    frame.pool_pages = pool_pages;
    frame.layer_pages = layer_pages;
    frame.places = places_in_frame;
    frame.scratch_pages = buffers.scratch_pages;
    frame.moving_levels = moving_levels;
    frame.moving_drawn = moving_drawn;
    frame.changed_at = placed.changed_at;
    frame.moving_error = settings.moving_error;
    shadows.moving_drawn = moving_drawn;
    // A quarter more than two frames ago. Those of a frame that wants more than that look in
    // the wider level, until the next ones.
    let most = shadows.moving_asked.map_or(moving_pages, |asked| (asked + asked / 4 + 32).next_multiple_of(per_layer).min(moving_pages));
    shadows.moving_most = most;
    frame.moving_pages = most;
    frame.reset = shadows.reset as u32;
    queue.write_buffer(&buffers.frame, 0, bytemuck::bytes_of(&frame));
    shadows.reset = false;

    let of_the_sun = layers_of.get(sun).cloned().unwrap_or_default();
    for (view, mut bindings, layers) in &mut bindings {
        if of_the_sun.intersects(layers.unwrap_or_default()) {
            bindings.directional_light_depth_texture_view = carrier.view.clone();
            shadows.viewers.insert(view);
        }
    }
    shadows.theirs = Some((their_view, count as u32, frame.square_pages));
    // The spot lights are in the last layers of Bevy's texture, by their number.
    let another = shadows.copied.replace(theirs.id()) != Some(theirs.id());
    let first_spot = theirs_layers.saturating_sub(spots.len() as u32);
    shadows.copy.extend(spots.iter().filter(|(_, drawn)| another || *drawn).map(|(number, _)| first_spot + number).filter(|layer| *layer < theirs_layers));
    shadows.active = Some((camera, levels));
}

impl Buffers {
    fn targets<'a>(&'a self, camera: Entity, levels: &'a Levels) -> VirtualTargets<'a> {
        VirtualTargets { camera, levels, frame: &self.frame, places: &self.places, scratch: &self.scratch, culled: (&self.lists, CULLED * 4) }
    }

    fn new(device: &RenderDevice, cache: &PipelineCache, pipelines: &Pipelines, pool_pages: u32, places_in_frame: u32, moving_pages: u32) -> Self {
        let buffer = |label, words: u64, usage| device.create_buffer(&BufferDescriptor { label: Some(label), size: words * 4, usage, mapped_at_creation: false });
        let storage = BufferUsages::STORAGE | BufferUsages::COPY_DST;
        let frame = buffer("virtual_shadow_frame", size_of::<GpuFrame>() as u64 / 4, storage);
        // The levels of what stands still, then those of what moves.
        let places = buffer("virtual_shadow_places", 2 * LEVELS as u64 * LEVEL_WORDS, storage);
        let moving = buffer("virtual_shadow_moving", LEVELS as u64 * 16384, storage);
        let told = buffer("virtual_shadow_told", 3 * REQUEST_WORDS, storage | BufferUsages::COPY_SRC);
        let others = buffer("virtual_shadow_others", REQUEST_WORDS, storage | BufferUsages::COPY_SRC);
        let changes = buffer("virtual_shadow_changes", 3 * MASK_WORDS as u64, storage);
        let table = buffer("virtual_shadow_table", LEVELS as u64 * 16384, storage);
        let requests = buffer("virtual_shadow_requests", REQUEST_WORDS, storage | BufferUsages::COPY_SRC);
        let lists = buffer("virtual_shadow_lists", COUNTERS + 3 * pool_pages as u64 + 2 * places_in_frame as u64 + moving_pages.max(1) as u64, storage | BufferUsages::COPY_SRC);
        let squares = buffer("virtual_shadow_squares", SQUARES as u64 * 4, storage);
        let free = GpuPage { level: u32::MAX, page: [0; 2], asked: 0, epoch: 0, light_epoch: 0, drift: 0.0, drawn: 0 };
        let pool = device.create_buffer_with_data(&BufferInitDescriptor {
            label: Some("virtual_shadow_pool_pages"),
            contents: bytemuck::cast_slice(&vec![free; pool_pages as usize]),
            usage: BufferUsages::STORAGE,
        });
        // A square for each place: those of the pages that stand still, then those of what moves.
        let scratch_pages = ((places_in_frame + moving_pages) as f32).sqrt().ceil() as u32;
        let scratch = device
            .create_texture(&TextureDescriptor {
                label: Some("virtual_shadow_scratch"),
                size: Extent3d { width: scratch_pages * PAGE, height: scratch_pages * PAGE, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: SCRATCH_FORMAT,
                usage: TextureUsages::STORAGE_BINDING | TextureUsages::STORAGE_ATOMIC,
                view_formats: &[],
            })
            .create_view(&TextureViewDescriptor::default());
        let [group, group_of_others] = [&requests, &others].map(|requests| {
            device.create_bind_group(
                "virtual_shadow_pages",
                &cache.get_bind_group_layout(&pipelines.buffers_layout),
                &BindGroupEntries::with_indices((
                    (0, places.as_entire_binding()),
                    (1, requests.as_entire_binding()),
                    (2, table.as_entire_binding()),
                    (3, pool.as_entire_binding()),
                    (4, lists.as_entire_binding()),
                    (5, told.as_entire_binding()),
                    (6, squares.as_entire_binding()),
                    (7, moving.as_entire_binding()),
                    (8, changes.as_entire_binding()),
                    (37, frame.as_entire_binding()),
                )),
            )
        });
        Self {
            frame,
            places,
            requests,
            table,
            pool,
            lists,
            squares,
            moving,
            told,
            others,
            changes,
            pool_pages,
            moving_pages,
            places_in_frame,
            scratch_pages,
            scratch,
            group,
            group_of_others,
            report: ReadbackRing::new(device, "virtual_shadow_report", (COUNTERS + 3 * REQUEST_WORDS) * 4, 4),
        }
    }
}

/// The depth of a prepass that the pages can be marked with: of one sample for each pixel.
fn depth_to_mark(prepass: &ViewPrepassTextures) -> Option<&TextureView> {
    prepass.depth.as_ref().filter(|depth| depth.texture.texture.sample_count() == 1).map(|depth| &depth.texture.default_view)
}

/// The pages of the frame: marked, given memory, drawn and put where the lighting reads them.
/// All of it goes with the camera the levels are around; the other views only mark the pages
/// they need.
#[allow(clippy::too_many_arguments)]
fn virtual_shadow_pass(
    view: ViewQuery<(Entity, &ViewUniformOffset, &ViewPrepassTextures, &ExtractedView)>,
    mut shadows: ResMut<VirtualShadows>,
    pipelines: Option<Res<Pipelines>>,
    cache: Res<PipelineCache>,
    view_uniforms: Res<ViewUniforms>,
    casters: crate::facet::render::VirtualCasters,
    mut ctx: RenderContext,
) {
    let (entity, view_offset, prepass, extracted) = view.into_inner();
    let shadows = &mut *shadows;
    let (Some(pipelines), Some((camera, _))) = (pipelines, &shadows.active) else { return };
    if !shadows.viewers.contains(&entity) {
        return;
    }
    let Some(carrier) = &shadows.carrier else { return };
    // Our texture was made anew in this frame, with room for one more lamp: the pages go into it
    // before the first view that reads them.
    if let Some((before, layers)) = shadows.pages_in.take() {
        let from = |texture, z| TexelCopyTextureInfo { texture, mip_level: 0, origin: Origin3d { x: 0, y: 0, z }, aspect: TextureAspect::All };
        let size = Extent3d { width: carrier.side, height: carrier.side, depth_or_array_layers: carrier.pool.len() as u32 };
        ctx.command_encoder().copy_texture_to_texture(from(&before, layers), from(&carrier.texture, carrier.mirrored), size);
    }
    let (Some(buffers), Some(depth), Some(view_binding)) = (&mut shadows.buffers, depth_to_mark(prepass), view_uniforms.uniforms.binding()) else {
        return;
    };
    let compute = |id| cache.get_compute_pipeline(id);
    let device = ctx.render_device().clone();
    let view_group = device.create_bind_group(
        "virtual_shadow_view",
        &cache.get_bind_group_layout(&pipelines.view_layout),
        &BindGroupEntries::with_indices(((0, view_binding), (1, depth))),
    );
    let mark_pages = |encoder: &mut CommandEncoder, group: &BindGroup, mark: &ComputePipeline, coarse: &ComputePipeline| {
        let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor { label: Some("virtual_shadow_mark"), timestamp_writes: None });
        pass.set_bind_group(0, group, &[]);
        pass.set_bind_group(1, &view_group, &[view_offset.offset]);
        pass.set_pipeline(mark);
        pass.set_immediates(0, bytemuck::bytes_of(&[0u32, 0]));
        pass.dispatch_workgroups(extracted.viewport.z.div_ceil(8), extracted.viewport.w.div_ceil(8), 1);
        pass.set_pipeline(coarse);
        pass.dispatch_workgroups(1, 1, 1);
    };
    if *camera != entity {
        // Another view. The renderer draws the views one after the other, each with its own
        // prepass: this one's comes before the pass of the camera the levels are around, or
        // is for the next frame. The orthographic ones are pictures the renderer takes for
        // itself (the cards of the indirect light, the map of the rain).
        let perspective = extracted.clip_from_view.w_axis.w == 0.0;
        if perspective && let (Some(mark), Some(coarse)) = (compute(pipelines.mark), compute(pipelines.coarse)) {
            mark_pages(ctx.command_encoder(), &buffers.group_of_others, mark, coarse);
        }
        return;
    }
    // Until it is done, below: a map of a lamp that is not drawn again would be missing.
    let copied = shadows.copied.take();
    let (Some(mark), Some(coarse), Some(keep), Some(allocate), Some(allocate_moving), Some(clear_moving), Some(coarser), Some(finish), Some(whole), Some(tell)) = (
        compute(pipelines.mark),
        compute(pipelines.coarse),
        compute(pipelines.keep),
        compute(pipelines.allocate),
        compute(pipelines.allocate_moving),
        compute(pipelines.clear_moving),
        compute(pipelines.coarser),
        compute(pipelines.finish),
        compute(pipelines.whole),
        compute(pipelines.tell),
    ) else {
        return;
    };
    let (Some(drawn), Some(added), Some(table), Some(square), Some(moving), Some((their_view, squares, square_pages))) = (
        cache.get_render_pipeline(pipelines.drawn),
        cache.get_render_pipeline(pipelines.added),
        cache.get_render_pipeline(pipelines.table),
        cache.get_render_pipeline(pipelines.square),
        cache.get_render_pipeline(pipelines.moving),
        shadows.theirs.clone(),
    ) else {
        // Nothing was managed in this frame: what the lighting finds is of the frame before,
        // or nothing at all.
        return;
    };
    let resolve = device.create_bind_group(
        "virtual_shadow_resolve",
        &cache.get_bind_group_layout(&pipelines.resolve_layout),
        &BindGroupEntries::with_indices((
            (2, buffers.table.as_entire_binding()),
            (4, buffers.lists.as_entire_binding()),
            (5, &buffers.scratch),
            (6, buffers.squares.as_entire_binding()),
            (7, &their_view),
            (8, buffers.moving.as_entire_binding()),
            (37, buffers.frame.as_entire_binding()),
        )),
    );
    let moves = shadows.moving_most > 0;
    // The pages of what moves read those that stand still, in other layers of the same texture.
    let resolve_moving = moves.then(|| {
        device.create_bind_group(
            "virtual_shadow_resolve_moving",
            &cache.get_bind_group_layout(&pipelines.moving_layout),
            &BindGroupEntries::with_indices((
                (2, buffers.table.as_entire_binding()),
                (4, buffers.lists.as_entire_binding()),
                (5, &buffers.scratch),
                (6, buffers.squares.as_entire_binding()),
                (7, &their_view),
                (8, buffers.moving.as_entire_binding()),
                (0, buffers.places.as_entire_binding()),
                (9, &carrier.still),
                (37, buffers.frame.as_entire_binding()),
            )),
        )
    });
    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let span = diagnostics.time_span(ctx.command_encoder(), "virtual_shadows");

    let managing = diagnostics.time_span(ctx.command_encoder(), "pages");
    let encoder = ctx.command_encoder();
    // What the other views asked for since the last time, and on top of it what this one does.
    encoder.copy_buffer_to_buffer(&buffers.others, 0, &buffers.requests, 0, Some(REQUEST_WORDS * 4));
    encoder.clear_buffer(&buffers.others, 0, None);
    encoder.clear_buffer(&buffers.places, 0, None);
    encoder.clear_buffer(&buffers.moving, 0, None);
    encoder.clear_buffer(&buffers.lists, 0, Some(COUNTERS * 4));
    mark_pages(encoder, &buffers.group, mark, coarse);
    {
        let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor { label: Some("virtual_shadow_pages"), timestamp_writes: None });
        pass.set_bind_group(0, &buffers.group, &[]);
        pass.set_pipeline(keep);
        pass.set_immediates(0, bytemuck::bytes_of(&[0u32, 0]));
        pass.dispatch_workgroups(buffers.pool_pages.div_ceil(64), 1, 1);
        // The wide levels first: when a frame cannot draw everything, what is left out has a
        // wider page to fall back on.
        pass.set_pipeline(allocate);
        for level in (0..LEVELS as u32).rev() {
            pass.set_immediates(0, bytemuck::bytes_of(&[level, 0]));
            pass.dispatch_workgroups(LEVEL_PAGES * LEVEL_PAGES / 64, 1, 1);
        }
        // What moves, in the levels near the camera.
        if moves {
            pass.set_pipeline(allocate_moving);
            // The levels that others are filled from first, then the wide levels, where only
            // what moves by itself has pages: when the pages run out they are not the ones to
            // go without.
            let is_drawn = |level: u32| (shadows.moving_drawn >> level) & 1 == 1;
            let fills = |level: &u32| *level > 0 && is_drawn(*level) && !is_drawn(*level - 1);
            let levels = 0..LEVELS as u32;
            for level in levels.clone().filter(fills).chain(levels.rev().filter(|level| !fills(level))) {
                pass.set_immediates(0, bytemuck::bytes_of(&[level, 0]));
                pass.dispatch_workgroups(LEVEL_PAGES * LEVEL_PAGES / 64, 1, 1);
            }
        }
        pass.set_pipeline(coarser);
        // The tables of what stands still, then those of what moves.
        let tables = if moves { 2 * LEVELS as u32 } else { LEVELS as u32 };
        for mip in 1..=7u32 {
            let side = LEVEL_PAGES >> mip;
            pass.set_immediates(0, bytemuck::bytes_of(&[mip, 0]));
            pass.dispatch_workgroups((tables * side * side).div_ceil(64), 1, 1);
        }
    }

    managing.end(ctx.command_encoder());

    // Facet's clusters, into the places of the frame.
    let drew = shadows.active.as_ref().is_some_and(|(_, levels)| casters.draw(&mut ctx, &buffers.targets(entity, levels)));

    let resolving = diagnostics.time_span(ctx.command_encoder(), "resolve");
    let encoder = ctx.command_encoder();
    let square_instances = squares * square_pages * square_pages;
    {
        let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor { label: Some("virtual_shadow_finish"), timestamp_writes: None });
        pass.set_bind_group(0, &buffers.group, &[]);
        if drew {
            pass.set_pipeline(finish);
            pass.set_immediates(0, bytemuck::bytes_of(&[0u32, 0]));
            pass.dispatch_workgroups(buffers.places_in_frame.div_ceil(64), 1, 1);
        }
        if square_instances > 0 {
            pass.set_pipeline(whole);
            pass.dispatch_workgroups(square_instances.div_ceil(64), 1, 1);
        }
        pass.set_pipeline(tell);
        pass.dispatch_workgroups((REQUEST_WORDS as u32).div_ceil(64), 1, 1);
    }
    let still_layers = carrier.still_layers as usize;
    // All the layers are made ready to be drawn into in one go: left to each pass, the card
    // stopped before every one of them.
    let count = carrier.pool.len() as u32;
    let moving_layers = shadows.moving_most.div_ceil((carrier.side / PAGE).pow(2));
    encoder.transition_resources(
        std::iter::empty(),
        std::iter::once(wgpu::wgt::TextureTransition {
            texture: &*carrier.texture,
            // (The first layer of the pool is the last of the texture.)
            selector: Some(wgpu::wgt::TextureSelector { mips: 0..1, layers: carrier.mirrored + count - carrier.still_layers - moving_layers..carrier.mirrored + count }),
            state: wgpu::TextureUses::DEPTH_STENCIL_WRITE,
        }),
    );
    if let Some(mirror) = cache.get_render_pipeline(pipelines.mirror) {
        shadows.copied = copied;
        for layer in &shadows.copy {
            let mut pass = ctx.begin_tracked_render_pass(RenderPassDescriptor {
                label: Some("virtual_shadow_mirror"),
                color_attachments: &[],
                depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                    view: &carrier.mirrors[*layer as usize],
                    depth_ops: Some(Operations { load: LoadOp::Clear(0.0), store: StoreOp::Store }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_bind_group(0, &resolve, &[]);
            pass.set_render_pipeline(mirror);
            pass.set_immediates(0, bytemuck::bytes_of(&[*layer, 0]));
            pass.draw(0..3, 0..1);
        }
    }
    for (layer, target) in carrier.pool.iter().enumerate().take(still_layers + moving_layers as usize) {
        // The layers of what moves, after all those they read.
        if layer >= still_layers {
            let Some(resolve_moving) = &resolve_moving else { break };
            let mut pass = ctx.begin_tracked_render_pass(RenderPassDescriptor {
                label: Some("virtual_shadow_resolve_moving"),
                color_attachments: &[],
                depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                    view: target,
                    depth_ops: Some(Operations { load: LoadOp::Load, store: StoreOp::Store }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_bind_group(0, resolve_moving, &[]);
            pass.set_render_pipeline(moving);
            pass.set_immediates(0, bytemuck::bytes_of(&[layer as u32, 0]));
            pass.draw(0..6, 0..shadows.moving_most);
            continue;
        }
        let mut pass = ctx.begin_tracked_render_pass(RenderPassDescriptor {
            label: Some("virtual_shadow_resolve"),
            color_attachments: &[],
            depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                view: target,
                depth_ops: Some(Operations { load: LoadOp::Load, store: StoreOp::Store }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_bind_group(0, &resolve, &[]);
        // Each pipeline is told which layer this is, once it is set.
        let layer = [layer as u32, 0];
        if drew {
            pass.set_render_pipeline(drawn);
            pass.set_immediates(0, bytemuck::bytes_of(&layer));
            pass.draw(0..6, 0..buffers.places_in_frame);
            if shadows.adds {
                pass.set_render_pipeline(added);
                pass.set_immediates(0, bytemuck::bytes_of(&[layer[0], 1]));
                pass.draw(0..6, 0..buffers.places_in_frame);
            }
        }
        if square_instances > 0 {
            pass.set_render_pipeline(square);
            pass.set_immediates(0, bytemuck::bytes_of(&layer));
            pass.draw(0..6, 0..square_instances);
        }
        if layer[0] * (carrier.side / PAGE).pow(2) < RESERVED {
            pass.set_render_pipeline(table);
            pass.set_immediates(0, bytemuck::bytes_of(&layer));
            pass.draw(0..6, 0..RESERVED);
        }
    }
    if moves {
        let mut pass = ctx.command_encoder().begin_compute_pass(&ComputePassDescriptor { label: Some("virtual_shadow_clear_moving"), timestamp_writes: None });
        pass.set_bind_group(0, &resolve, &[]);
        pass.set_pipeline(clear_moving);
        pass.set_immediates(0, bytemuck::bytes_of(&[0u32, 0]));
        pass.dispatch_workgroups(PAGE / 8, PAGE / 8, shadows.moving_most);
    }
    resolving.end(ctx.command_encoder());
    let (lists, told) = (buffers.lists.clone(), buffers.told.clone());
    buffers.report.copy(&mut ctx, |ctx, destination| {
        ctx.command_encoder().copy_buffer_to_buffer(&lists, 0, destination, 0, Some(COUNTERS * 4));
        ctx.command_encoder().copy_buffer_to_buffer(&told, 0, destination, COUNTERS * 4, Some(3 * REQUEST_WORDS * 4));
    });
    span.end(ctx.command_encoder());
}

/// What the GPU says of a frame, a frame or two later: the pages that wait for Bevy's meshes,
/// for the main world, and with `r.shadows.virtual_stats` the counters in the log, every two
/// seconds or so.
fn read_report(mut shadows: ResMut<VirtualShadows>, settings: Res<VirtualShadowSettings>, reports: Res<Reports>, device: Res<RenderDevice>) {
    let shadows = &mut *shadows;
    let Some(buffers) = &mut shadows.buffers else { return };
    let Some(bytes) = buffers.report.poll(&device).pop() else { return };
    if bytes.len() < ((COUNTERS + 3 * REQUEST_WORDS) * 4) as usize {
        return;
    }
    let words: &[u32] = bytemuck::cast_slice(&bytes);
    let (counters, pages) = words.split_at(COUNTERS as usize);
    let bits = |which: usize| pages[which * REQUEST_WORDS as usize..][..REQUEST_WORDS as usize].to_vec();
    let (waiting, asked, old) = (bits(0), bits(1), bits(2));
    let how_many = |bits: &[u32]| bits.iter().map(|bits| bits.count_ones()).sum::<u32>();
    let (waits, is_old) = (how_many(&waiting), how_many(&old));
    if let Ok(mut to_main) = reports.0.lock() {
        to_main.report = Some(Report { serial: counters[9], waiting, asked, old });
    }
    shadows.pressure.follow((counters[5], buffers.pool_pages), (counters[13], buffers.moving_pages));
    shadows.moving_asked = Some(counters[13]);
    // Words 128 to 159 of `args` in `cull.wesl`.
    let culled = |word: usize| counters[CULLED as usize + word];
    if settings.stats && counters[14] != 0 {
        let lost = [culled(8), culled(9), culled(10)];
        info!("virtual shadows: {} pages at once were too many for the culling ({lost:?} nodes, groups and clusters left out), fewer in the next frames", counters[15]);
    }
    if !settings.stats || shadows.frame.wrapping_sub(shadows.told) < 120 {
        return;
    }
    shadows.told = shadows.frame;
    info!(
        "virtual shadows: {} pages asked for, {} kept, {} drawn, {} wait for a place, {} without memory; Bevy's meshes are in {}, came into {} in this frame ({} of {} squares drawn), {} wait for them; {} are old; {} of {} pages free or to take; {} of {} pages for what moves; texels {:.2} levels coarser for want of pages; {} small and {} large clusters, {} triangles{}",
        counters[5],
        counters[8],
        counters[15],
        counters[7],
        counters[6],
        counters[12],
        counters[11],
        shadows.drawn_squares.0,
        shadows.drawn_squares.1,
        waits,
        is_old,
        counters[0] + counters[1] + counters[2],
        buffers.pool_pages,
        counters[13],
        buffers.moving_pages,
        shadows.pressure.bias,
        culled(15),
        culled(5),
        culled(28),
        if culled(8) + culled(9) + culled(10) > 0 { ": more than there was room for" } else { "" },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_systems_have_no_access_conflicts() {
        // `extract_settings` reads the main world, which a test has not: it takes one
        // resource of each world and nothing else.
        let mut world = World::new();
        IntoSystem::into_system(mark_the_sun).initialize(&mut world);
        IntoSystem::into_system(prepare).initialize(&mut world);
        IntoSystem::into_system(read_report).initialize(&mut world);
        IntoSystem::into_system(make_pipelines).initialize(&mut world);
    }

    #[test]
    fn the_frame_is_laid_out_as_the_shaders_read_it() {
        assert_eq!(size_of::<GpuLevel>(), 32);
        // A multiple of 16, as the shader counts it.
        assert_eq!(size_of::<GpuFrame>(), 1312);
        assert_eq!(std::mem::offset_of!(GpuFrame, changed_at), 160);
        assert_eq!(std::mem::offset_of!(GpuFrame, levels), 224);
        assert_eq!(std::mem::offset_of!(GpuFrame, params), 736);
        assert_eq!(size_of::<GpuSquare>(), 16);
        assert_eq!(size_of::<GpuPage>(), 32);
        // The words of a level: its table and the seven coarser ones.
        assert_eq!((0..8).map(|mip| u64::from((LEVEL_PAGES >> mip) * (LEVEL_PAGES >> mip))).sum::<u64>(), LEVEL_WORDS);
    }

    #[test]
    fn the_texels_get_coarser_until_there_are_pages_for_all() {
        // A picture that asks for so many pages with texels as they should be.
        let run = |pressure: &mut Pressure, wanted: f32, frames: u32| {
            for _ in 0..frames {
                let asked = (wanted * 4.0f32.powf(-pressure.bias)) as u32;
                pressure.follow((asked, 2048), (asked, 1024));
            }
            wanted * 4.0f32.powf(-pressure.bias)
        };
        let mut pressure = Pressure::default();
        assert_eq!(run(&mut pressure, 480.0, 100), 480.0, "there are enough: nothing changes");
        // Four times the pixels.
        let asked = run(&mut pressure, 1900.0, 60);
        assert!((900.0..=1000.0).contains(&asked), "{asked}");
        // Back to the smaller picture: as fine as before.
        run(&mut pressure, 480.0, 600);
        assert_eq!(pressure, Pressure::default());
        // More than any texel can help with: it stops somewhere.
        run(&mut pressure, 1e7, 1000);
        assert!(pressure.bias <= Pressure::MOST);
    }

    #[test]
    fn a_box_marks_the_pages_it_falls_on_and_no_other() {
        let mut clipmap = clipmap::Clipmap::default();
        let eye = Vec3::new(-420.0, 95.0, 12.0);
        let levels = clipmap.update(eye, Quat::from_rotation_x(-0.8), 0.001);
        // Small, wide, over the edge of the windows of the fine levels, and somewhere else.
        for (low, high) in [(eye, eye + 1.0), (eye - 30.0, eye + 45.0), (eye + Vec3::X * 39.0, eye + 44.0), (eye + 5000.0, eye + 5001.0)] {
            let mut mask = vec![0; MASK_WORDS];
            mark_pages(&mut mask, &levels, 0..LEVELS, low, high);
            for level in 0..LEVELS {
                let mut one_by_one = vec![0u32; 512];
                if let Some((first, last)) = levels.pages_of(level, low, high) {
                    for (x, y) in (first.y..=last.y).flat_map(|y| (first.x..=last.x).map(move |x| (x, y))) {
                        let slot = clipmap::slot(IVec2::new(x, y)) as usize;
                        one_by_one[slot / 32] |= 1 << (slot % 32);
                    }
                }
                assert!(mask[level * 512..][..512] == one_by_one[..], "level {level}, {low} to {high}");
            }
        }
    }

    #[test]
    fn nobody_gives_a_light_the_mark_of_a_virtual_sun() {
        // The shaders look for it where `mark_the_sun` puts it, far from any bias a level may have.
        let says = IN_SHADERS.split("return depth_bias < ").nth(1).and_then(|text| text.split(';').next()).unwrap();
        let below: f32 = says.parse().unwrap();
        assert!(VIRTUAL_BIAS < below, "{VIRTUAL_BIAS} is not below {below}");
        for bias in [0.0, 0.02, -0.02, -1.0, -1000.0, DirectionalLight::DEFAULT_SHADOW_DEPTH_BIAS] {
            assert!(bias >= below, "{bias} would be taken for it");
        }
    }

    #[test]
    fn the_shaders_read_the_pages_once_the_mode_is_on() {
        // The two texts say the same functions, with the same arguments.
        let says = |text: &str| -> Vec<String> {
            let names = ["fn vsm_is_virtual(", "fn vsm_sun_shadow(", "fn vsm_point_shadow("];
            names.map(|name| text.lines().find(|line| line.starts_with(name)).unwrap_or_else(|| panic!("no {name}")).to_owned()).to_vec()
        };
        assert_eq!(says(NOT_IN_SHADERS), says(IN_SHADERS));
        let mut world = World::new();
        let mut shaders = Assets::<Shader>::default();
        let id = shaders.add(Shader::from_wesl(format!("fn before() {{}}\n{NOT_IN_SHADERS}fn after() {{}}\n"), "shadows.wesl")).id();
        world.insert_resource(shaders);
        // Nothing before Bevy's shader is there.
        world.init_resource::<ShadersReadPages>();
        world.run_system_cached(read_pages).unwrap();
        world.resource_mut::<ShadersReadPages>().shader = Some(id);
        world.run_system_cached(read_pages).unwrap();
        let text = |world: &World| match &world.resource::<Assets<Shader>>().get(id).unwrap().source {
            Source::Wesl(text) | Source::Wgsl(text) => text.to_string(),
            _ => String::new(),
        };
        assert_eq!(text(&world), format!("fn before() {{}}\n{IN_SHADERS}fn after() {{}}\n"));
        // The renderer has it in the next frame.
        assert!(!world.resource::<ShadersReadPages>().ready);
        world.run_system_cached(read_pages).unwrap();
        assert!(world.resource::<ShadersReadPages>().ready);
    }

    #[test]
    fn a_page_that_leaves_the_screen_after_a_change_is_not_kept() {
        let mut stale = Stale::default();
        let mut mask = vec![0; MASK_WORDS];
        assert!(stale.follow(1, None).is_none());
        mask[7] = 4;
        assert_eq!(stale.follow(2, Some(&mask)).unwrap()[7], 4);
        // Another change some frames later: both, for a turn at least, and for two at most.
        mask[7] = 0;
        mask[9] = 1;
        let both = stale.follow(30, Some(&mask)).unwrap();
        assert_eq!((both[7], both[9]), (4, 1));
        let last = (31..=30 + 2 * TURN).take_while(|frame| stale.follow(*frame, None).is_some()).last().unwrap();
        assert!((30 + TURN..30 + 2 * TURN).contains(&last), "{last}");
        assert!(stale.follow(last + 1, None).is_none());
    }

    #[test]
    fn there_is_no_room_for_lamps_where_there_are_none() {
        assert_eq!(mirrored_layers(true, 6), 0);
        // Six squares and one lamp, two, three: once is enough.
        assert_eq!([7, 8, 9].map(|theirs| mirrored_layers(false, theirs)), [8, 8, 12]);
    }

    #[test]
    fn a_main_world_that_counts_anew_is_noticed() {
        assert!(!started_over(0, 1) && !started_over(41, 42) && !started_over(41, 60) && !started_over(u32::MAX, 0));
        assert!(started_over(41, 1) && started_over(1, 1));
    }

    #[test]
    fn a_level_takes_what_moves_from_one_that_draws_it() {
        // Up to 5 cm: from 5 mm on, without the level below the one the penumbra is read in.
        assert_eq!(moving_drawn(4, 8, 3.0) & 0xff, 0b1101_0000);
        // As `vsm_moving_from` has it.
        let from = |drawn: u32, level: u32| level + (drawn >> level).trailing_zeros();
        assert_eq!([0, 4, 5, 6, 7, 15].map(|level| from(moving_drawn(4, 8, 3.0), level)), [4, 4, 6, 6, 7, 15]);
        assert!(include_str!("frame.wesl").contains("return level + firstTrailingBit(vsm_frame.moving_drawn >> level);"));
        // What a level holds is for all that are filled from it (`vsm_moving_to`), and no level is
        // left out: a plant so low that it only casts in one of them is drawn where that takes it.
        let to = |drawn: u32, level: u32| 32 - (drawn & ((1 << level) - 1)).leading_zeros();
        let drawn = moving_drawn(4, 8, 3.0);
        assert_eq!([4, 6, 7, 8, 15].map(|level| to(drawn, level)), [0, 5, 7, 8, 15]);
        for level in 0..LEVELS as u32 {
            assert!((to(drawn, from(drawn, level))..=from(drawn, level)).contains(&level), "{level}");
        }
        assert!(include_str!("frame.wesl").contains("return 32u - countLeadingZeros(vsm_frame.moving_drawn & ((1u << level) - 1u));"));
        // Where what sways is not drawn as far as that level it stands still in it: nothing is taken
        // from there. Nor when nothing is finer, nor at the highest quality.
        assert_eq!(moving_drawn(4, 6, 3.0), u32::MAX << 4);
        assert_eq!(moving_drawn(5, 8, 4.0), u32::MAX << 5);
        assert_eq!(moving_drawn(4, 8, 2.0), u32::MAX << 4);
        assert_eq!(moving_drawn(0, 0, 3.0), u32::MAX);
    }

    #[test]
    fn what_moves_is_not_finer_on_a_larger_screen() {
        // A window of 1080 rows drawn at two thirds, half of one in split screen: all of it counts.
        assert_eq!((moving_seen(724.0), moving_seen(362.0), moving_seen(0.0)), (1.0, 1.0, 1.0));
        // Twice as many rows: twice as many pixels of error are the same shape.
        assert_eq!(moving_seen(1448.0), 0.5);
        assert!(moving_seen(2160.0) > 0.3);
        // And what sways does so as far away, between 45 and 75 m, with any number of rows. (The
        // last level that moves is read where a pixel is up to twice as wide as its texel.)
        for rows in [724.0, 965.0, 1080.0, 1440.0, 2160.0] {
            let last = clipmap::texel(moving_levels(0.05 * moving_seen(rows)) as usize - 1) as f32;
            let pixel = 2.0 * std::f32::consts::FRAC_PI_8.tan() / rows;
            assert!((45.0..75.0).contains(&(2.0 * last / pixel)), "{rows}: {}", 2.0 * last / pixel);
        }
        assert_eq!(moving_levels(0.0), 0);
    }

    #[test]
    fn the_lighting_gets_the_levels_as_codes() {
        let mut clipmap = clipmap::Clipmap::default();
        let levels = clipmap.update(Vec3::new(-300.0, 45.0, 12.0), Quat::from_rotation_x(-0.8), 0.001);
        let frame = GpuFrame::new(&levels, Vec3::ZERO, 0.001, 0.5, [1.5, 2.0]);
        assert!(frame.params.iter().all(|code| *code <= clipmap::CODE));
        assert_eq!(frame.params[12], (8.5f32 * 65536.0) as u32);
        for (index, level) in levels.levels.iter().enumerate() {
            let at = 16 + index * 8;
            assert_eq!(frame.params[at] as i32 - CODE_ZERO, level.anchor_page.x);
            assert_eq!(frame.params[at + 3] as i32 - CODE_ZERO, level.window.y);
            // What the shader makes of the codes is what the rasters were given.
            let offset = frame.params[at + 4] as f32 * ((clipmap::texel(index) as f32 * PAGE as f32) / clipmap::CODE as f32);
            assert!((offset - frame.levels[index].offset[0]).abs() <= f32::EPSILON * offset.abs() * 4.0, "level {index}");
            assert_eq!(frame.params[at + 6] as f32 / clipmap::CODE as f32, frame.levels[index].depth);
        }
    }

    /// The numbers of the lighting go through texels of a depth texture: what `table_fragment`
    /// writes and `vsm_code` reads, with the sums of the shaders in the floats of the shaders.
    #[test]
    fn a_code_comes_back_from_its_texel() {
        let written = |code: u32| code as f32 / 16777216.0;
        let read = |texel: f32| (texel * 16777216.0) as u32;
        let near = |code: u32| code.saturating_sub(300)..=(code + 300).min(clipmap::CODE);
        for code in near(0).chain(near(1 << 13)).chain(near(CODE_ZERO as u32)).chain(near(CODE_ZERO as u32 + 100_000)).chain(near(clipmap::CODE)) {
            assert_eq!(read(written(code)), code);
        }
        // The formulas above are those of the shaders.
        assert!(include_str!("sample.wesl").contains("return u32(textureLoad(view_bindings::directional_shadow_textures, at.xy, at.z, 0) * 16777216.0);"));
        assert!(include_str!("resolve.wesl").contains("return f32(code) / 16777216.0;"));
    }

    /// A shader with what it imports put in front of it by hand, as the tests of the others do.
    fn shader(source: &str) -> String {
        let source: String = source.lines().filter(|line| !line.starts_with("import ")).map(|line| format!("{line}\n")).collect();
        format!("struct View {{ viewport: vec4<f32>, world_from_clip: mat4x4<f32>, clip_from_view: mat4x4<f32>, world_position: vec3<f32> }}\n{}\n{source}", include_str!("frame.wesl"))
    }

    #[test]
    fn the_shaders_are_valid() {
        // `resolve.wesl` as the pipeline of the pages of what moves gets it: with everything.
        let resolve = include_str!("resolve.wesl").replace("@if(MOVING)", "");
        for (name, source) in [("pages", include_str!("pages.wesl")), ("resolve", resolve.as_str())] {
            let source = shader(source);
            let module = naga::front::wgsl::parse_str(&source).unwrap_or_else(|error| panic!("{name}: {}", error.emit_to_string(&source)));
            naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::all())
                .validate(&module)
                .unwrap_or_else(|error| panic!("{name}: {error:?}"));
        }
    }

    /// The parser of WESL is stricter than the one of naga (`from` is a word of its own).
    #[test]
    fn the_shaders_are_wesl() {
        for (name, source) in [
            ("frame", include_str!("frame.wesl")),
            ("pages", include_str!("pages.wesl")),
            ("resolve", include_str!("resolve.wesl")),
            ("sample", IN_SHADERS),
            ("none", NOT_IN_SHADERS),
            ("visualize", include_str!("visualize.wesl")),
        ] {
            if let Err(error) = wgsl_parse::parse_str(source) {
                panic!("{name}: {error}");
            }
        }
    }

    /// What the tests above put together by hand the engine finds by the imports.
    #[test]
    fn the_shaders_import_what_they_use() {
        for (name, source) in [
            ("pages", include_str!("pages.wesl")),
            ("resolve", include_str!("resolve.wesl")),
            ("visualize", include_str!("visualize.wesl")),
            ("cull", include_str!("../facet/shaders/cull.wesl")),
            ("facet", include_str!("../facet/shaders/facet.wesl")),
        ] {
            let code: String = source.lines().map(|line| line.split("//").next().unwrap_or("")).collect::<Vec<_>>().join("\n");
            let words = |text: &str| -> Vec<String> {
                let word = |c: char| c.is_alphanumeric() || c == '_';
                text.split(|c| !word(c)).filter(|word| word.starts_with("vsm_") || word.starts_with("VSM_")).map(str::to_owned).collect()
            };
            let (imports, rest): (Vec<&str>, Vec<&str>) = code.split_inclusive(';').partition(|part| part.contains("import "));
            let known = words(&imports.concat());
            // Or it says itself what it is.
            let said = |word: &str| code.contains(&format!("fn {word}(")) || code.lines().any(|line| (line.contains("var") || line.starts_with("const")) && line.contains(&format!(" {word}:")));
            for word in words(&rest.concat()) {
                assert!(known.contains(&word) || said(&word), "{name}: {word} is not imported");
            }
        }
    }

    #[test]
    fn the_shader_of_the_lighting_is_valid() {
        // As it goes into Bevy's `shadows.wesl`: after the filter of the sun of the cascades,
        // whose samples it shares.
        let source = format!(
            "struct Globals {{ frame_count: u32 }}
            struct View {{ clip_from_view: mat4x4<f32>, viewport: vec4<f32>, world_position: vec3<f32>, mip_bias: f32 }}
            @group(0) @binding(0) var directional_shadow_textures: texture_depth_2d_array;
            @group(0) @binding(1) var directional_shadow_textures_comparison_sampler: sampler_comparison;
            @group(0) @binding(2) var<uniform> globals: Globals; @group(0) @binding(3) var<uniform> view: View;
            const PI_2: f32 = 6.2831855; fn interleaved_gradient_noise(at: vec2<f32>, frame: u32) -> f32 {{ return at.x; }}
            fn sample_shadow_map_castano_thirteen(at: vec2<f32>, depth: f32, layer: i32) -> f32 {{ return depth; }}\n{}\n{}",
            include_str!("../shaders/sun_shadow.wesl").replace("view_bindings::", "").replace("utils::", ""),
            include_str!("sample.wesl").replace("view_bindings::", "").replace("utils::", "")
        );
        let module = naga::front::wgsl::parse_str(&source).unwrap_or_else(|error| panic!("{}", error.emit_to_string(&source)));
        naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::all()).validate(&module).unwrap();
    }

    #[test]
    fn the_lighting_picks_levels_as_the_marking_does() {
        let body = |source: &str| {
            // (Git may have written the files with the line endings of Windows.)
            let source = source.replace("\r\n", "\n");
            let start = source.find("fn vsm_level_of").expect("the function");
            source[start..start + source[start..].find("\n}\n").expect("its end")].to_owned()
        };
        assert_eq!(body(include_str!("frame.wesl")), body(include_str!("sample.wesl")));
        let soft = "const VSM_SOFT_LEVEL: u32 = 6u;";
        assert!(include_str!("frame.wesl").contains(soft) && include_str!("sample.wesl").contains(soft));
    }
}
