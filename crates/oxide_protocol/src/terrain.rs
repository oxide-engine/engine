//! Terrain and foliage: the `.oxterrain` format (RON) and the game's BRP methods
//! (`oxide_terrain`). See `docs/terrain.md`.
//!
//! The types live here, not in the runtime crate, because the file is also read
//! by the editor (Landscape panel), by the import (role of the layer
//! textures) and by the asset database, which do not link Bevy.
//!
//! The `.oxterrain` file describes the terrain (size, layers, vegetation);
//! heights, layer weights and painted plants live in the binary file next to it,
//! with the same name and the extension [`DATA_EXTENSION`].

use serde::{Deserialize, Serialize};

/// Extension of the file that describes a terrain.
pub const EXTENSION: &str = "oxterrain";
/// Extension of the binary data (heights, weights, painted plants).
pub const DATA_EXTENSION: &str = "oxterraindata";
/// Path of the component with which an entity shows a terrain.
pub const TERRAIN: &str = "oxide_terrain::Terrain";

/// Squares per side of a chunk.
pub const CHUNK_QUADS: u32 = 64;
/// Chunks per side, at most (4096 squares per side).
pub const MAX_CHUNKS: u32 = 64;
/// Material layers, at most.
pub const MAX_LAYERS: usize = 8;

/// The path of the binary data of an `.oxterrain`.
pub fn data_path(path: &str) -> String {
    let stem = path.strip_suffix(EXTENSION).and_then(|s| s.strip_suffix('.')).unwrap_or(path);
    format!("{stem}.{DATA_EXTENSION}")
}

/// The content of an `.oxterrain`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct TerrainDef {
    /// Chunks along X and Y; each has [`CHUNK_QUADS`] squares per side.
    pub chunks: [u32; 2],
    /// Metres between one sample and the next.
    pub spacing: f32,
    /// Height of sample 0 and of sample 65535, in metres.
    pub min_height: f32,
    pub max_height: f32,
    /// Strength of height-based layer blending at borders (0 = linear, 1 = sharp crevices).
    pub height_blend: f32,
    /// Procedural distant horizon skirt stitched around the terrain border.
    pub horizon: bool,
    /// The runtime virtual texture: the look of the ground drawn once in pages and read.
    pub virtual_texture: TerrainVirtualTexture,
    /// Material layers. The first one is what covers a new terrain.
    pub layers: Vec<TerrainLayer>,
    pub foliage: Vec<FoliageType>,
}

impl Default for TerrainDef {
    fn default() -> Self {
        Self {
            chunks: [8, 8],
            spacing: 1.0,
            min_height: -256.0,
            max_height: 256.0,
            height_blend: 0.45,
            horizon: true,
            virtual_texture: TerrainVirtualTexture::default(),
            layers: vec![
                TerrainLayer { name: "Grass".into(), color: [0.13, 0.2, 0.06], roughness: 0.95, ..Default::default() },
                TerrainLayer { name: "Dirt".into(), color: [0.22, 0.15, 0.09], roughness: 0.95, ..Default::default() },
                TerrainLayer { name: "Rock".into(), color: [0.25, 0.24, 0.23], roughness: 0.85, triplanar: true, ..Default::default() },
                TerrainLayer { name: "Sand".into(), color: [0.5, 0.42, 0.28], roughness: 0.9, ..Default::default() },
            ],
            foliage: Vec::new(),
        }
    }
}

impl TerrainDef {
    /// Reads an `.oxterrain` and fixes the values outside the limits.
    pub fn from_ron(text: &str) -> Result<Self, String> {
        let mut def: Self = ron::from_str(text).map_err(|e| e.to_string())?;
        def.sanitize();
        Ok(def)
    }

    pub fn to_ron(&self) -> String {
        ron::ser::to_string_pretty(self, ron::ser::PrettyConfig::default().depth_limit(4)).unwrap_or_default()
    }

    /// Vertices (samples) per side.
    pub fn size(&self) -> [u32; 2] {
        [self.chunks[0] * CHUNK_QUADS + 1, self.chunks[1] * CHUNK_QUADS + 1]
    }

    /// Sides of the terrain along X and Y, in metres.
    pub fn extent(&self) -> [f32; 2] {
        [(self.chunks[0] * CHUNK_QUADS) as f32 * self.spacing, (self.chunks[1] * CHUNK_QUADS) as f32 * self.spacing]
    }

    /// Brings every value into a range the terrain works with: a badly
    /// hand-written file must not bring the game down.
    pub fn sanitize(&mut self) {
        let finite = |v: &mut f32, default: f32| {
            if !v.is_finite() {
                *v = default;
            }
        };
        for c in &mut self.chunks {
            *c = (*c).clamp(1, MAX_CHUNKS);
        }
        finite(&mut self.spacing, 1.0);
        self.spacing = self.spacing.clamp(0.05, 100.0);
        finite(&mut self.min_height, -256.0);
        finite(&mut self.max_height, 256.0);
        if self.max_height < self.min_height + 1.0 {
            self.max_height = self.min_height + 1.0;
        }
        finite(&mut self.height_blend, 0.45);
        self.height_blend = self.height_blend.clamp(0.0, 1.0);
        self.virtual_texture.sanitize();
        self.layers.truncate(MAX_LAYERS);
        if self.layers.is_empty() {
            self.layers.push(TerrainLayer { name: "Base".into(), ..Default::default() });
        }
        for layer in &mut self.layers {
            finite(&mut layer.tiling, 4.0);
            layer.tiling = layer.tiling.clamp(0.01, 10_000.0);
            finite(&mut layer.roughness, 1.0);
            finite(&mut layer.metallic, 0.0);
            finite(&mut layer.normal_strength, 1.0);
            finite(&mut layer.displacement, 0.0);
            layer.displacement = layer.displacement.clamp(0.0, 2.0);
            for c in &mut layer.color {
                finite(c, 1.0);
            }
        }
        for kind in &mut self.foliage {
            finite(&mut kind.density, 1.0);
            kind.density = kind.density.clamp(0.0, 10_000.0);
            for (range, low) in [(&mut kind.scale, 0.001), (&mut kind.slope, 0.0)] {
                for v in range.iter_mut() {
                    finite(v, 1.0);
                    *v = v.max(low);
                }
            }
            for v in &mut kind.altitude {
                finite(v, 0.0);
            }
            for (v, default) in [
                (&mut kind.align, 0.0),
                (&mut kind.offset, 0.0),
                (&mut kind.draw_distance, 100.0),
                (&mut kind.wind, 0.0),
                (&mut kind.color_variation, 0.15),
                (&mut kind.subsurface, 0.0),
                (&mut kind.ground_blend, 0.0),
                (&mut kind.layer_threshold, 0.5),
            ] {
                finite(v, default);
            }
            kind.draw_distance = kind.draw_distance.max(0.0);
            kind.color_variation = kind.color_variation.clamp(0.0, 0.5);
            kind.subsurface = kind.subsurface.clamp(0.0, 1.0);
            kind.ground_blend = kind.ground_blend.clamp(0.0, 1.5);
            finite(&mut kind.patches, 0.0);
            kind.patches = kind.patches.clamp(0.0, 1.0);
            finite(&mut kind.patch_size, 30.0);
            kind.patch_size = kind.patch_size.clamp(0.5, 10_000.0);
        }
    }

    /// The files in the Content that the terrain uses (layer textures, plant meshes and materials).
    pub fn dependencies(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let layers = self.layers.iter().flat_map(|l| [&l.material, &l.albedo, &l.normal, &l.surface, &l.height]);
        let foliage = self.foliage.iter().flat_map(|f| [&f.mesh, &f.material]);
        for path in layers.chain(foliage) {
            let path = path.split('#').next().unwrap_or(path).trim().replace('\\', "/");
            if !path.is_empty() && !out.contains(&path) {
                out.push(path);
            }
        }
        out
    }
}

/// The runtime virtual texture of a terrain: its layers, with the decals and the roads on
/// them, are drawn once in the pages of a texture, and the terrain, the materials and what
/// blends with the ground read those.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct TerrainVirtualTexture {
    /// The terrain reads its look from the pages. Off, it works out its layers at every
    /// pixel; there are pages all the same if something else reads them.
    pub enabled: bool,
    /// Metres per texel of the finest level. Nearer than that the layers are sharper, and
    /// the terrain goes back to them.
    pub texel_size: f32,
    /// Video memory of the pages, in MiB (0: `r.terrain.virtual_texture_mib`).
    pub memory: u32,
    /// The ground they cover: the smallest X and Y and the largest ones, in metres in the
    /// space of the terrain. Without it, the whole terrain.
    pub area: Option<[f32; 4]>,
}

impl TerrainVirtualTexture {
    /// The finest and the coarsest texel there may be, in metres.
    pub const TEXEL_SIZES: [f32; 2] = [0.0005, 0.1];
    /// The most memory a terrain may ask for, in MiB.
    pub const MAX_MEMORY: u32 = 2048;

    fn sanitize(&mut self) {
        if !self.texel_size.is_finite() {
            self.texel_size = Self::default().texel_size;
        }
        self.texel_size = self.texel_size.clamp(Self::TEXEL_SIZES[0], Self::TEXEL_SIZES[1]);
        self.memory = self.memory.min(Self::MAX_MEMORY);
        if self.area.is_some_and(|[x0, y0, x1, y1]| !(x1 > x0 && y1 > y0) || !(x0 + y0 + x1 + y1).is_finite()) {
            self.area = None;
        }
    }
}

impl Default for TerrainVirtualTexture {
    fn default() -> Self {
        Self { enabled: true, texel_size: 0.00125, memory: 0, area: None }
    }
}

/// A material layer of the terrain. Empty textures count as white (or
/// flat normal): colour, roughness and metal remain.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct TerrainLayer {
    pub name: String,
    /// Graph material (`.oxmat`) or instance (`.oxmatinst`) of the Content. If present,
    /// it takes the place of texture, colour, roughness and metal.
    pub material: String,
    /// Texture of the Content (PNG, JPEG…).
    pub albedo: String,
    pub normal: String,
    /// Roughness in the green channel. With `packed` it is an ORM: occlusion in
    /// red, roughness in green, metal in blue.
    pub surface: String,
    /// Optional grayscale height texture used for height-based layer blending.
    pub height: String,
    pub packed: bool,
    /// Linear colour that multiplies the albedo.
    pub color: [f32; 3],
    pub roughness: f32,
    pub metallic: f32,
    /// Metres covered by one repetition of the texture.
    pub tiling: f32,
    pub normal_strength: f32,
    /// Metres between the lowest and the highest point of the relief that the height
    /// texture gives to the ground near the camera (0: none). It is only seen: who walks
    /// and what falls touch the ground without it.
    pub displacement: f32,
    /// Projection from three sides on slopes: textures do not stretch.
    pub triplanar: bool,
    /// Multi-scale rotated sampling and world-space macro breakup to hide distant tiling.
    pub anti_tiling: bool,
    /// Linear colour of the layer from afar: the crowns of a wood whose trees are
    /// too far to be drawn.
    pub canopy_color: [f32; 3],
    /// Metres from the camera where that colour has taken over (0: never).
    pub canopy_distance: f32,
    /// Metres the crowns stand above the ground: where the trees that grow on the layer
    /// have disappeared, the ground rises by as much in their place.
    pub canopy_height: f32,
}

impl Default for TerrainLayer {
    fn default() -> Self {
        Self {
            name: "Layer".into(),
            material: String::new(),
            albedo: String::new(),
            normal: String::new(),
            surface: String::new(),
            height: String::new(),
            packed: true,
            color: [1.0, 1.0, 1.0],
            roughness: 1.0,
            metallic: 0.0,
            tiling: 4.0,
            normal_strength: 1.0,
            displacement: 0.0,
            triplanar: false,
            anti_tiling: true,
            canopy_color: [0.03, 0.05, 0.018],
            canopy_distance: 0.0,
            canopy_height: 10.0,
        }
    }
}

/// A type of vegetation.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct FoliageType {
    pub name: String,
    /// What tells this plant from the others of the terrain for good, given when
    /// it is added ([`TerrainDef::add_foliage`]) and saved with it. Where the
    /// plant grows by itself depends on it, not on its place in the list: adding,
    /// removing or reordering plants leaves the others where they stand.
    pub id: u32,
    /// glTF of the Content.
    pub mesh: String,
    /// Optional graph material (`.oxmat`) or instance (`.oxmatinst`) overriding
    /// the glTF's material on all instances of this plant.
    pub material: String,
    /// Plants per 100 m², for the brush and for procedural distribution.
    pub density: f32,
    /// Random scale, from the first to the second.
    pub scale: [f32; 2],
    /// Random rotation around the vertical.
    pub random_yaw: bool,
    /// How much the plant follows the terrain normal (0 = vertical).
    pub align: f32,
    /// Vertical offset in metres, to sink the roots.
    pub offset: f32,
    /// Allowed slope, in degrees.
    pub slope: [f32; 2],
    /// Allowed height, in metres from the terrain at height 0.
    pub altitude: [f32; 2],
    /// Name of the layer on which the plant grows by itself. Empty: by brush only.
    pub layer: String,
    /// Weight of the layer below which the plant does not grow.
    pub layer_threshold: f32,
    /// Distance beyond which the plant disappears (0 = never).
    pub draw_distance: f32,
    pub cast_shadows: bool,
    /// How much the wind bends it (0 = still).
    pub wind: f32,
    /// Per-instance brightness and subtle hue variation (0 = uniform, up to 0.5).
    pub color_variation: f32,
    /// Two-sided light transmission through thin foliage (0 = off, up to 1.0).
    pub subsurface: f32,
    /// How much the plant gathers in patches where it grows by itself: 0 is
    /// even, 1 leaves the ground between one patch and the next bare of it.
    pub patches: f32,
    /// How far above the ground it takes the look of the ground, in metres (0 = not at
    /// all, up to 1.5): soil and moss climb a rock, a trunk grows out of the forest floor.
    pub ground_blend: f32,
    /// Width of a patch and of the gap to the next, in metres. Plants with the
    /// same width share the same patches.
    pub patch_size: f32,
    /// Grows in the gaps between the patches instead: two plants with the same
    /// `patch_size`, one with this on, take turns over the ground.
    pub patch_gaps: bool,
}

impl TerrainDef {
    /// How far the layers raise or sink the ground at most, in metres.
    pub fn relief(&self) -> f32 {
        self.layers.iter().map(|layer| layer.displacement).fold(0.0, f32::max) * 0.5
    }

    /// Adds a plant with an id of its own (one more than the highest in use),
    /// whatever `kind.id` says. Returns its place in the list.
    pub fn add_foliage(&mut self, mut kind: FoliageType) -> usize {
        kind.id = self.foliage.iter().map(|k| k.id).max().unwrap_or(0) + 1;
        self.foliage.push(kind);
        self.foliage.len() - 1
    }
}

impl Default for FoliageType {
    fn default() -> Self {
        Self {
            name: "Foliage".into(),
            id: 0,
            mesh: String::new(),
            material: String::new(),
            density: 20.0,
            scale: [0.8, 1.2],
            random_yaw: true,
            align: 0.3,
            offset: 0.0,
            slope: [0.0, 40.0],
            altitude: [-10_000.0, 10_000.0],
            layer: String::new(),
            layer_threshold: 0.5,
            draw_distance: 150.0,
            cast_shadows: true,
            wind: 0.3,
            color_variation: 0.15,
            subsurface: 0.0,
            ground_blend: 0.0,
            patches: 0.0,
            patch_size: 30.0,
            patch_gaps: false,
        }
    }
}

// ---------------------------------------------------------------------------
// Messages between editor and game

/// BRP methods of the terrain.
pub mod methods {
    /// No parameters. Replies with [`super::TerrainList`].
    pub const STATE: &str = "oxide.terrain.state";
    /// Parameters: [`super::CreateTerrain`]. Creates the terrain files and
    /// an entity that shows it; replies with `EntityId`.
    pub const CREATE: &str = "oxide.terrain.create";
    /// Parameters: [`super::SetTerrain`]. Changes size, layers or
    /// vegetation. Replies with `Option<`[`super::TerrainEdit`]`>`.
    pub const SET: &str = "oxide.terrain.set";
    /// Parameters: [`super::SeekTerrain`]. Undoes or redoes.
    pub const SEEK: &str = "oxide.terrain.seek";
    /// Parameters: [`super::ToolState`]. The brush of the viewport.
    pub const TOOL: &str = "oxide.terrain.tool";
    /// Parameters: [`super::StrokeTerrain`]. A brush stroke without the mouse.
    /// Replies with `Option<`[`super::TerrainEdit`]`>`.
    pub const STROKE: &str = "oxide.terrain.stroke";
    /// Parameters: [`super::ImportHeightmap`]. Replies with `Option<`[`super::TerrainEdit`]`>`.
    pub const IMPORT: &str = "oxide.terrain.import";
    /// Parameters: [`super::SampleTerrain`]. Replies with [`super::TerrainSample`].
    pub const SAMPLE: &str = "oxide.terrain.sample";
    /// Parameters: [`super::AreaTerrain`]. Replies with `Option<`[`super::TerrainArea`]`>`.
    pub const AREA: &str = "oxide.terrain.area";
    /// Parameters: [`super::TerrainScatter`]. Replies with a list of
    /// [`super::ScatterPoint`].
    pub const SCATTER: &str = "oxide.terrain.scatter";
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct TerrainList {
    pub terrains: Vec<TerrainInfo>,
    pub tool: ToolState,
}

/// A terrain of the scene.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TerrainInfo {
    pub entity: u64,
    pub name: String,
    /// The `.oxterrain` file.
    pub asset: String,
    /// `None` if the file is loading or cannot be read.
    pub def: Option<TerrainDef>,
    pub failed: bool,
    pub unsaved: bool,
    /// Painted plants, per type.
    pub painted: std::collections::BTreeMap<String, usize>,
    /// Plants drawn at the moment.
    pub visible_plants: usize,
    /// Why the terrain does not read its virtual texture although it has one; empty when it
    /// does, or when it is turned off.
    #[serde(default)]
    pub virtual_texture_problem: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct CreateTerrain {
    /// Where to save it in the Content. Empty: a free name in `terrains/`.
    pub asset: String,
    /// How it looks. `None`: the starting terrain.
    pub def: Option<TerrainDef>,
    /// PNG or 16-bit RAW file from which to take heights and size.
    pub heightmap: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SetTerrain {
    pub asset: String,
    pub def: TerrainDef,
}

/// A change of the terrain, to be undone with [`methods::SEEK`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TerrainEdit {
    pub asset: String,
    /// The life of the terrain it belongs to: after a reload it no longer counts.
    pub epoch: u64,
    pub before: usize,
    pub after: usize,
    /// English name, for the editor's history.
    pub label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SeekTerrain {
    pub asset: String,
    pub epoch: u64,
    pub position: usize,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash, Default)]
#[serde(rename_all = "snake_case")]
pub enum Tool {
    #[default]
    Raise,
    Lower,
    Smooth,
    Flatten,
    Noise,
    Ramp,
    Paint,
    Foliage,
}

impl Tool {
    pub const ALL: [Self; 8] = [Self::Raise, Self::Lower, Self::Smooth, Self::Flatten, Self::Noise, Self::Ramp, Self::Paint, Self::Foliage];

    /// English name.
    pub fn label(self) -> &'static str {
        match self {
            Self::Raise => "Raise",
            Self::Lower => "Lower",
            Self::Smooth => "Smooth",
            Self::Flatten => "Flatten",
            Self::Noise => "Noise",
            Self::Ramp => "Ramp",
            Self::Paint => "Paint Layer",
            Self::Foliage => "Paint Foliage",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ToolBrush {
    pub tool: Tool,
    /// In metres.
    pub radius: f32,
    /// 0–1.
    pub strength: f32,
    /// Part of the radius in which the effect fades, 0–1.
    pub falloff: f32,
    /// Layer to paint.
    pub layer: usize,
    /// Width of the Noise reliefs, in metres.
    pub noise_size: f32,
    /// Vegetation to paint, by name.
    pub foliage: Vec<String>,
    /// Takes away instead of putting (layers and vegetation).
    pub erase: bool,
}

impl Default for ToolBrush {
    fn default() -> Self {
        Self { tool: Tool::Raise, radius: 12.0, strength: 0.4, falloff: 0.6, layer: 0, noise_size: 15.0, foliage: Vec::new(), erase: false }
    }
}

/// The brush active in the viewport: `None` when the terrain is not being sculpted.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct ToolState {
    pub brush: Option<ToolBrush>,
    /// The mouse is over the brush values in the Landscape panel: the circles
    /// show at the centre of the viewport, until the cursor goes back over it.
    #[serde(default)]
    pub preview_at_center: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StrokeTerrain {
    /// Empty: the only terrain of the scene.
    #[serde(default)]
    pub asset: String,
    pub brush: ToolBrush,
    /// Points of the world (x, y) the brush goes through.
    pub points: Vec<[f32; 2]>,
    /// Seconds spent on each point.
    #[serde(default = "stroke_seconds")]
    pub seconds: f32,
}

fn stroke_seconds() -> f32 {
    0.5
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ImportHeightmap {
    pub asset: String,
    /// PNG, R16 or RAW file.
    pub file: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct SampleTerrain {
    /// Point of the world.
    pub x: f32,
    pub y: f32,
    /// With the height, the answer has the distance from the terrain too.
    pub z: Option<f32>,
    /// The point is that of an entity.
    pub entity: Option<u64>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct AreaTerrain {
    /// Centre, in the world.
    pub x: f32,
    pub y: f32,
    /// In metres.
    pub radius: f32,
}

/// What a zone of the terrain is like. World heights, slopes in degrees.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct TerrainArea {
    pub min_height: f32,
    pub max_height: f32,
    pub mean_height: f32,
    pub mean_slope: f32,
    pub max_slope: f32,
    /// How much each layer covers, 0–1.
    pub layers: std::collections::BTreeMap<String, f32>,
}

/// Points to distribute over a zone of the terrain.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct TerrainScatter {
    /// Centre (x, y) in the world.
    pub center: [f32; 2],
    pub radius: f32,
    /// Minimum distance between two points, in metres.
    pub spacing: f32,
    pub seed: u32,
    /// Allowed slope, in degrees.
    pub slope: [f32; 2],
    /// Allowed height, in the world.
    pub altitude: [f32; 2],
    /// Only where this layer is. Empty: everywhere.
    pub layer: String,
    pub layer_threshold: f32,
}

impl Default for TerrainScatter {
    fn default() -> Self {
        Self {
            center: [0.0; 2],
            radius: 50.0,
            spacing: 5.0,
            seed: 0,
            slope: [0.0, 90.0],
            altitude: [-100_000.0, 100_000.0],
            layer: String::new(),
            layer_threshold: 0.5,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct ScatterPoint {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    /// In degrees.
    pub slope: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct TerrainSample {
    /// Height in the world; `None` outside the terrains.
    pub height: Option<f32>,
    pub normal: Option<[f32; 3]>,
    /// Slope in degrees.
    pub slope: Option<f32>,
    /// Metres above the terrain (negative: below), if the point has a height.
    pub distance: Option<f32>,
    /// Weight of the layers, 0–1.
    pub layers: Vec<f32>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_file_sits_next_to_the_definition() {
        assert_eq!(data_path("terrains/hills.oxterrain"), "terrains/hills.oxterraindata");
    }

    #[test]
    fn ron_round_trip_and_partial_files() {
        let def = TerrainDef { foliage: vec![FoliageType { id: 1, mesh: "a/b.gltf".into(), ..Default::default() }], ..Default::default() };
        assert_eq!(TerrainDef::from_ron(&def.to_ron()).unwrap(), def);
        let partial = TerrainDef::from_ron("(chunks: (4, 2), layers: [(name: \"Snow\")])").unwrap();
        assert_eq!(partial.size(), [257, 129]);
        assert_eq!(partial.layers.len(), 1);
    }

    #[test]
    fn bad_values_are_fixed() {
        let def = TerrainDef::from_ron("(chunks: (0, 9000), spacing: -1.0, min_height: 10.0, max_height: 0.0, layers: [])").unwrap();
        assert_eq!(def.chunks, [1, MAX_CHUNKS]);
        assert!(def.spacing > 0.0 && def.max_height > def.min_height);
        assert_eq!(def.layers.len(), 1);
    }

    #[test]
    fn dependencies_are_unique() {
        let layer = TerrainLayer { albedo: "t/a.png".into(), normal: "t/n.png".into(), ..Default::default() };
        let def = TerrainDef { layers: vec![layer.clone(), layer], ..Default::default() };
        assert_eq!(def.dependencies(), ["t/a.png", "t/n.png"]);
    }
}
