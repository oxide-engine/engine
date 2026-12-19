//! Drawing water (`docs/water.md`, *Look*): the water material, the waves on
//! the GPU and the passes for the camera under water.
//!
//! - [`fft`]: the waves of a surface, an inverse FFT per cascade every frame,
//!   from the amplitudes `oxide_water_core` makes on the CPU.
//! - [`WaterMaterial`]: a dedicated material, not a general translucent one.
//!   It is drawn in the transparent pass with premultiplied alpha and reads
//!   the depth of what is under it: the scene behind fades with the length of
//!   the path through the water, by the body's absorption and scattering
//!   colours. In the main view it reads a copy of the scene ([`scene`]): what
//!   is under the surface is bent by its slope, and what is on screen is
//!   reflected in place of the sky. Reflections of the sky and the sun come
//!   from the PBR lighting, foam from the folding of the waves, the shore and
//!   the flow.
//! - [`underwater`]: the camera under the surface (absorption and scattering
//!   with distance, darker with depth, the waterline across the lens).
//!
//! The same material draws every surface, told apart by [`WaterUniform::mode`]:
//! an ocean (camera-centred patches with continuous levels of detail), a
//! lake or river mesh built from its spline, a Flow domain (a grid raised by
//! the state of the solver).

pub mod fft;
pub mod flow_gpu;
pub mod foam_bake;
pub mod scene;
pub mod underwater;

use bevy::asset::embedded_asset;
use bevy::mesh::{MeshVertexBufferLayoutRef, PrimitiveTopology};
use bevy::pbr::{ExtendedMaterial, MaterialExtension, MaterialExtensionKey, MaterialExtensionPipeline, MaterialPlugin};
use bevy::prelude::*;
use bevy::render::render_resource::{AsBindGroup, RenderPipelineDescriptor, ShaderType, SpecializedMeshPipelineError};
use bevy::asset::RenderAssetUsages;
use bevy::shader::ShaderRef;

pub use fft::GpuWaves;
pub use flow_gpu::{GpuFlow, GpuFlowModifier};
pub use foam_bake::WaterFoamAtlas;
pub use scene::WaterScene;
pub use underwater::{CameraUnderwater, UnderwaterPlugin};

/// The water material: Bevy's standard material for the lighting, with the
/// water's own vertices and surface.
pub type WaterMaterial = ExtendedMaterial<StandardMaterial, WaterShader>;

pub const SHADER_PATH: &str = "embedded://oxide_render/water/water.wesl";

/// How many Gerstner waves a surface can add to its spectrum.
pub const MAX_GERSTNER: usize = 8;
/// Levels of detail of the ocean patches.
pub const MAX_LODS: usize = 12;
/// How many oriented water-exclusion boxes (open boat hulls, dry rooms) a
/// material masks out at once.
pub const MAX_EXCLUSIONS: usize = 4;

/// What a surface is, for the shader.
pub mod mode {
    pub const OCEAN: u32 = 0;
    pub const MESH: u32 = 1;
    pub const FLOW: u32 = 2;
}

pub struct WaterRenderPlugin;

impl Plugin for WaterRenderPlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "water.wesl");
        app.add_plugins(MaterialPlugin::<WaterMaterial>::default()).add_plugins((UnderwaterPlugin, scene::WaterScenePlugin));
        fft::build(app);
        flow_gpu::build(app);
        foam_bake::build(app);
    }
}

/// A Gerstner wave as the shader adds it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ShaderGerstner {
    /// Unit direction on the ground.
    pub direction: Vec2,
    /// Wave number, rad/m.
    pub k: f32,
    /// Half the height, metres.
    pub amplitude: f32,
    /// Sideways reach, metres (Q·A).
    pub reach: f32,
    pub omega: f32,
    /// Radians.
    pub phase: f32,
}

/// The values of a water surface.
#[derive(Clone, Copy, Debug, PartialEq, ShaderType)]
pub struct WaterUniform {
    /// [`mode`], cascades, Gerstner waves, quads per side of a patch.
    pub counts: UVec4,
    /// Level of the water at rest (ocean, lake), seconds of the water clock,
    /// foam amount, roughness of calm water.
    pub surface: Vec4,
    /// Side of each cascade's tile, metres.
    pub lengths: Vec4,
    /// Distance at which each cascade has faded out, metres (detail goes far
    /// away first, so it does not shimmer).
    pub fades: Vec4,
    /// Light lost per metre of water, per channel; w: where the wind blows
    /// to (radians, world), which stretches the foam into streaks.
    pub absorption: Vec4,
    /// Colour of the light the water sends back; w: glow through the crests.
    pub scattering: Vec4,
    /// Colour of the foam; w: width of the foam along the shore, metres.
    pub foam: Vec4,
    /// Gerstner: direction x, y, wave number, amplitude.
    pub gerstner_a: [Vec4; MAX_GERSTNER],
    /// Gerstner: sideways reach, angular frequency, phase, free.
    pub gerstner_b: [Vec4; MAX_GERSTNER],
    /// Flow state: world x, y of cell (0, 0), cell size, cells along x.
    pub flow_area: Vec4,
    /// Flow state: cells along y; how far the flow carries the normals in a
    /// cycle (m), cycle length (s); w: significant height of the waves (m),
    /// for the light through the crests.
    pub flow: Vec4,
    /// Wave scale and depth of the bed around the camera: world x, y of the
    /// texture's corner, its side in metres, 1 when present.
    pub shore_area: Vec4,
    /// Ocean levels of detail: per level, where the morph to the next one
    /// starts and ends (pairs), metres.
    pub lods: [Vec4; MAX_LODS / 2],
    /// Wakes around the camera: world x, y of the grid's corner, its side,
    /// 1 when there are waves to draw.
    pub wakes_area: Vec4,
    /// The copy of the scene behind the water ([`scene::WaterScene::view`]):
    /// the eye it was taken from, 1 when there is one.
    pub scene_view: Vec4,
    /// x: strength of the caustics (0 none, 1 as the waves make them); y: 1
    /// when the water reflects what is on screen; z: rain intensity (0–1) for
    /// raindrop ripple rings in the surface normals.
    pub caustics: Vec4,
    /// The main camera's clip from world of the previous frame, to read
    /// Patina's reflections at the pixels they were traced at.
    pub previous_clip: Mat4,
    /// Oriented water-exclusion boxes: center xyz, half-extent x (`<= 0` unused).
    pub exclusion_pos: [Vec4; MAX_EXCLUSIONS],
    /// Oriented water-exclusion boxes: cos(yaw), sin(yaw), half-extent y, half-extent z.
    pub exclusion_rot: [Vec4; MAX_EXCLUSIONS],
}

impl Default for WaterUniform {
    fn default() -> Self {
        Self {
            counts: UVec4::new(mode::OCEAN, 0, 0, 32),
            surface: Vec4::new(0.0, 0.0, 1.0, 0.02),
            lengths: Vec4::ONE,
            fades: Vec4::splat(1.0e6),
            absorption: Vec4::new(0.45, 0.09, 0.06, 0.6),
            scattering: Vec4::new(0.0, 0.09, 0.11, 0.5),
            foam: Vec4::new(0.9, 0.92, 0.95, 2.0),
            gerstner_a: [Vec4::ZERO; MAX_GERSTNER],
            gerstner_b: [Vec4::ZERO; MAX_GERSTNER],
            flow_area: Vec4::ZERO,
            flow: Vec4::new(0.0, 0.0, 8.0, 0.0),
            shore_area: Vec4::ZERO,
            lods: [Vec4::ZERO; MAX_LODS / 2],
            wakes_area: Vec4::ZERO,
            scene_view: Vec4::ZERO,
            caustics: Vec4::ZERO,
            previous_clip: Mat4::IDENTITY,
            exclusion_pos: [Vec4::ZERO; MAX_EXCLUSIONS],
            exclusion_rot: [Vec4::ZERO; MAX_EXCLUSIONS],
        }
    }
}

impl WaterUniform {
    pub fn set_gerstner(&mut self, waves: &[ShaderGerstner]) {
        self.counts.z = waves.len().min(MAX_GERSTNER) as u32;
        for (i, wave) in waves.iter().take(MAX_GERSTNER).enumerate() {
            self.gerstner_a[i] = Vec4::new(wave.direction.x, wave.direction.y, wave.k, wave.amplitude);
            self.gerstner_b[i] = Vec4::new(wave.reach, wave.omega, wave.phase, 0.0);
        }
    }

    /// The morph ranges of the ocean levels (see [`ocean_ranges`]).
    pub fn set_lods(&mut self, ranges: &[(f32, f32)]) {
        for (i, (start, end)) in ranges.iter().take(MAX_LODS).enumerate() {
            let v = &mut self.lods[i / 2];
            if i % 2 == 0 {
                v.x = *start;
                v.y = *end;
            } else {
                v.z = *start;
                v.w = *end;
            }
        }
    }
}

/// The water's part of the material.
#[derive(Asset, AsBindGroup, TypePath, Clone, Debug, Default)]
pub struct WaterShader {
    #[uniform(100)]
    pub params: WaterUniform,
    /// [`GpuWaves::displacement`].
    #[texture(101, dimension = "2d_array")]
    #[sampler(102)]
    pub displacement: Option<Handle<Image>>,
    /// [`GpuWaves::normals`].
    #[texture(103, dimension = "2d_array")]
    pub normals: Option<Handle<Image>>,
    /// Flow state: surface height, depth, velocity x, y (`Rgba32Float`).
    #[texture(104, sample_type = "float", filterable = false)]
    pub flow: Option<Handle<Image>>,
    /// Flow foam (`R16Float`).
    #[texture(105)]
    #[sampler(106)]
    pub flow_foam: Option<Handle<Image>>,
    /// Around the camera: r = scale of the waves (zones, shallow water),
    /// g = height of the bed (`Rgba16Float`, world metres above `shore_area`'s
    /// base are not needed: the bed is stored as metres below the level).
    #[texture(107)]
    #[sampler(108)]
    pub shore: Option<Handle<Image>>,
    /// Wakes around the camera: height (m), foam (`Rg16Float`).
    #[texture(109)]
    #[sampler(110)]
    pub wakes: Option<Handle<Image>>,
    /// The scene behind the water, for refraction and screen reflections
    /// ([`scene::WaterScene`]).
    #[texture(111)]
    #[sampler(112)]
    pub scene: Option<Handle<Image>>,
    /// Its depth after the opaque objects, `R32Float`.
    #[texture(113, sample_type = "float", filterable = false)]
    pub scene_depth: Option<Handle<Image>>,
    /// What Patina's reflection rays add, at the previous frame's pixels
    /// (`Rgba16Float`, [`scene::WaterScene::reflection`]).
    #[texture(114, sample_type = "float", filterable = false)]
    pub reflection: Option<Handle<Image>>,
    /// Startup-baked tileable foam atlas (`Rgba8Unorm`: raft, lace, domes, relief).
    #[texture(115)]
    #[sampler(116)]
    pub foam_atlas: Option<Handle<Image>>,
}

impl MaterialExtension for WaterShader {
    fn vertex_shader() -> ShaderRef {
        ShaderRef::Path(SHADER_PATH.into())
    }

    fn fragment_shader() -> ShaderRef {
        ShaderRef::Path(SHADER_PATH.into())
    }

    // Water is drawn after the opaque scene and reads its depth: it is in
    // neither the prepass nor the shadows.
    fn enable_prepass() -> bool {
        false
    }

    fn enable_shadows() -> bool {
        false
    }

    fn specialize(
        _pipeline: &MaterialExtensionPipeline,
        descriptor: &mut RenderPipelineDescriptor,
        layout: &MeshVertexBufferLayoutRef,
        _key: MaterialExtensionKey<Self>,
    ) -> Result<(), SpecializedMeshPipelineError> {
        descriptor.vertex.buffers = vec![layout.0.get_layout(&[
            Mesh::ATTRIBUTE_POSITION.at_shader_location(0),
            Mesh::ATTRIBUTE_UV_0.at_shader_location(1),
            Mesh::ATTRIBUTE_UV_1.at_shader_location(2),
        ])?];
        // Seen from under the surface too.
        descriptor.primitive.cull_mode = None;
        // Transparent, but writing depth: the far side of a crest, behind the
        // near one, is not blended over it.
        if let Some(depth) = descriptor.depth_stencil.as_mut() {
            depth.depth_write_enabled = Some(true);
        }
        Ok(())
    }
}

/// The standard part of a water material: premultiplied blending over the
/// scene behind, and the reflectance of water.
pub fn base_material() -> StandardMaterial {
    StandardMaterial {
        base_color: Color::BLACK,
        perceptual_roughness: 0.04,
        metallic: 0.0,
        // F0 of water, 0.02.
        reflectance: 0.35,
        // The shader writes premultiplied colour: what the water adds, and in
        // alpha how much of the scene behind it hides.
        alpha_mode: AlphaMode::Premultiplied,
        double_sided: true,
        cull_mode: None,
        ..default()
    }
}

/// A square grid of `quads²` cells over `0..1`, for ocean patches and Flow
/// domains: UV0 is the grid coordinate (for the morph), UV1 free.
pub fn grid_mesh(quads: u32) -> Mesh {
    let n = quads.max(1);
    let mut positions = Vec::with_capacity(((n + 1) * (n + 1)) as usize);
    let mut grid = Vec::with_capacity(positions.capacity());
    for y in 0..=n {
        for x in 0..=n {
            positions.push([x as f32 / n as f32, y as f32 / n as f32, 0.0]);
            grid.push([x as f32, y as f32]);
        }
    }
    let mut indices = Vec::with_capacity((n * n * 6) as usize);
    for y in 0..n {
        for x in 0..n {
            let i = y * (n + 1) + x;
            // Alternate the diagonal: no direction stands out.
            if (x + y) % 2 == 0 {
                indices.extend_from_slice(&[i, i + 1, i + n + 2, i, i + n + 2, i + n + 1]);
            } else {
                indices.extend_from_slice(&[i, i + 1, i + n + 1, i + 1, i + n + 2, i + n + 1]);
            }
        }
    }
    let count = positions.len();
    Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::default())
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
        .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, grid)
        .with_inserted_attribute(Mesh::ATTRIBUTE_UV_1, vec![[0.0f32, 0.0]; count])
        .with_inserted_indices(bevy::mesh::Indices::U32(indices))
}

/// A triangle mesh for a lake or a river: positions in the entity's space,
/// the flow of each vertex (m/s, on the ground) in UV1.
pub fn surface_mesh(positions: Vec<[f32; 3]>, flow: Vec<[f32; 2]>, indices: Vec<u32>) -> Mesh {
    let uv: Vec<[f32; 2]> = positions.iter().map(|p| [p[0], p[1]]).collect();
    Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::default())
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
        .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, uv)
        .with_inserted_attribute(Mesh::ATTRIBUTE_UV_1, flow)
        .with_inserted_indices(bevy::mesh::Indices::U32(indices))
}

/// The ranges of the ocean's levels of detail: level `l` covers up to
/// `base · 2^l` metres from the camera and morphs into the next over the last
/// part of it.
/// Distance at which a cascade's detail has faded out, metres: where its
/// texels get smaller than a pixel of a 1080p picture with a 45° view, so the
/// normals and the foam never alias into grain.
pub fn cascade_fade(length: f32, size: u32) -> f32 {
    length / size.max(1) as f32 * 2000.0
}

pub fn ocean_ranges(base: f32, levels: usize) -> Vec<(f32, f32)> {
    (0..levels)
        .map(|l| {
            let end = base * 2f32.powi(l as i32);
            let start = if l == 0 { end * 0.7 } else { base * 2f32.powi(l as i32 - 1) + (end - base * 2f32.powi(l as i32 - 1)) * 0.7 };
            (start, end)
        })
        .collect()
}

/// One patch of the ocean: a square of `size` metres with its corner at
/// `corner`, drawn at `level`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OceanPatch {
    pub corner: Vec2,
    pub size: f32,
    pub level: u32,
}

/// Continuous levels of detail (Strugar's CDLOD): the quadtree nodes to draw
/// around `camera` so every part of the sea has the detail its distance
/// asks, and the morph between levels hides the steps. `leaf` is the side of
/// the smallest patch, `ranges` from [`ocean_ranges`] (`ranges.len()` levels).
pub fn ocean_patches(camera: Vec3, leaf: f32, ranges: &[(f32, f32)], extra_height: f32) -> Vec<OceanPatch> {
    let levels = ranges.len().max(1);
    let root = leaf * 2f32.powi(levels as i32 - 1);
    // A ring of roots around the camera, snapped to the root grid.
    let reach = ranges.last().map_or(root, |r| r.1);
    let roots = (reach / root).ceil() as i32;
    let center = (camera.truncate() / root).floor() * root;
    let mut out = Vec::new();
    let height = camera.z.abs() + extra_height;
    for y in -roots..=roots {
        for x in -roots..=roots {
            let corner = center + Vec2::new(x as f32, y as f32) * root;
            select(corner, root, levels - 1, camera.truncate(), height, ranges, &mut out);
        }
    }
    out
}

/// Distance from a point to a square on the ground, with the camera's height.
fn distance(corner: Vec2, size: f32, at: Vec2, height: f32) -> f32 {
    let nearest = at.clamp(corner, corner + Vec2::splat(size));
    (nearest - at).length().hypot(height)
}

/// Adds the node, or its children; false when the node is beyond its level's
/// range (its parent draws the area).
fn select(corner: Vec2, size: f32, level: usize, camera: Vec2, height: f32, ranges: &[(f32, f32)], out: &mut Vec<OceanPatch>) -> bool {
    let d = distance(corner, size, camera, height);
    if d > ranges[level].1 {
        return false;
    }
    if level == 0 || d > ranges[level - 1].1 {
        out.push(OceanPatch { corner, size, level: level as u32 });
        return true;
    }
    let half = size * 0.5;
    for (dx, dy) in [(0.0, 0.0), (half, 0.0), (0.0, half), (half, half)] {
        let child = corner + Vec2::new(dx, dy);
        if !select(child, half, level - 1, camera, height, ranges, out) {
            out.push(OceanPatch { corner: child, size: half, level: level as u32 });
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_patch_is_a_whole_node_or_a_quarter_of_its_level() {
        // A quarter is drawn with half the quads, so both keep the level's spacing.
        let ranges = ocean_ranges(64.0, 10);
        let patches = ocean_patches(Vec3::new(13.0, -40.0, 6.0), 16.0, &ranges, 0.0);
        assert!(patches.iter().any(|p| p.size < 16.0 * 2f32.powi(p.level as i32)), "some quarters");
        for patch in &patches {
            let node = 16.0 * 2f32.powi(patch.level as i32);
            assert!(patch.size == node || patch.size == node * 0.5, "{patch:?}");
        }
    }

    #[test]
    fn the_uniform_has_the_shader_layout() {
        // 7 rows, 8 + 8 Gerstner, 3 rows, 6 of levels, the wakes, the scene,
        // the caustics, the previous clip from world, 4 + 4 exclusions: 47 vec4.
        assert_eq!(WaterUniform::min_size().get(), 47 * 16);
    }

    #[test]
    fn patches_cover_the_sea_without_holes_and_get_finer_near() {
        let ranges = ocean_ranges(32.0, 8);
        let camera = Vec3::new(13.0, -7.0, 5.0);
        let patches = ocean_patches(camera, 8.0, &ranges, 0.0);
        // Near the camera: the finest level.
        let under = patches.iter().find(|p| {
            let local = camera.truncate() - p.corner;
            local.x >= 0.0 && local.y >= 0.0 && local.x < p.size && local.y < p.size
        });
        assert_eq!(under.map(|p| p.level), Some(0));
        // Every point within the range is covered exactly once.
        for i in 0..400 {
            let at = camera.truncate() + Vec2::from_angle(i as f32 * 0.7) * (i as f32 * 7.3 % 2500.0);
            let count = patches
                .iter()
                .filter(|p| {
                    let local = at - p.corner;
                    local.x >= 0.0 && local.y >= 0.0 && local.x < p.size && local.y < p.size
                })
                .count();
            assert_eq!(count, 1, "{at}");
        }
        assert!(patches.len() < 700, "{}", patches.len());
    }

    #[test]
    fn a_grid_has_its_vertices_and_triangles() {
        let mesh = grid_mesh(4);
        assert_eq!(mesh.count_vertices(), 25);
        assert_eq!(mesh.indices().unwrap().len(), 4 * 4 * 6);
    }
}
