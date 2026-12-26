//! Vertex colours painted on one object of a level, without touching its asset.
//!
//! A colour belongs to a place of the mesh, not to the number of a vertex: the position
//! on a fine grid. The vertices that a hard edge or a seam of the UVs splits share it,
//! and so do the levels of detail of Facet, whose vertices are some of the original ones
//! at the same place. Only what was painted is kept; the other vertices have the colours
//! of the mesh, or white.
//!
//! [`PaintedVertices`] on an entity with a mesh is what it is drawn with. Facet looks the
//! colours up in a hash table on the GPU (`facet/paint.rs`); any other mesh gets a copy
//! with the colours in it ([`PaintedMesh`]).

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use bevy::mesh::VertexAttributeValues;
use bevy::prelude::*;

use crate::facet::{FacetMesh3d, FacetSources, StaysMesh};
use crate::material_graph::tessellation::{TessellatedMesh, plain_mesh};

/// A place on the grid of a mesh.
pub type Place = [i32; 3];

/// The grid of the meshes that Facet does not draw: 2⁻¹⁴ metres.
pub const MESH_GRID: i32 = 14;

/// The place of a point of a mesh on a grid of 2^-`grid` metres.
pub fn place_on(grid: i32, point: Vec3) -> Place {
    (point * (grid as f32).exp2()).round().as_ivec3().to_array()
}

/// The point of a place.
pub fn point_of(grid: i32, place: Place) -> Vec3 {
    Vec3::from_array(place.map(|v| v as f32)) * (-grid as f32).exp2()
}

/// The painted colours of a mesh, linear RGBA8.
#[derive(Clone, Debug)]
pub struct PaintColors {
    grid: i32,
    colors: HashMap<Place, [u8; 4]>,
    /// The colour of every other vertex: the whole mesh was filled.
    fill: Option<[u8; 4]>,
    /// The hash table of the GPU: the number of slots less one, 1 if the mesh is filled
    /// and with which colour, then for each slot the mark of a place (0 is empty) and its
    /// colour. At most half full.
    table: Vec<u32>,
    /// Another one after every change: what is already on the GPU is known by it.
    id: u64,
}

impl PartialEq for PaintColors {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id || (self.grid == other.grid && self.fill == other.fill && self.colors == other.colors)
    }
}

const LEAST_SLOTS: usize = 16;
/// The words of the table before its slots.
const HEAD: usize = 3;

fn next_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// `paint_mix` in `facet.wesl`.
fn mix(h: u32, v: u32) -> u32 {
    let a = (h ^ v).wrapping_mul(0x9e37_79b1);
    a ^ (a >> 15)
}

/// The slot where the search of a place starts, and its mark.
fn hash(place: Place) -> (u32, u32) {
    let [x, y, z] = place.map(|v| v as u32);
    (mix(mix(mix(0x2545_f491, x), y), z), mix(mix(mix(0x8f1b_bcdc, z), x), y).max(1))
}

fn insert(table: &mut [u32], place: Place, color: [u8; 4]) {
    let mask = table[0];
    let (mut slot, mark) = hash(place);
    loop {
        slot &= mask;
        let at = HEAD + slot as usize * 2;
        if table[at] == 0 || table[at] == mark {
            table[at] = mark;
            table[at + 1] = u32::from_le_bytes(color);
            return;
        }
        slot += 1;
    }
}

impl PaintColors {
    pub fn new(grid: i32) -> Self {
        Self::filled(grid, None)
    }

    /// Every vertex with the same colour, or its own.
    pub fn filled(grid: i32, fill: Option<[u8; 4]>) -> Self {
        Self { grid, colors: HashMap::new(), fill, table: Self::empty_table(LEAST_SLOTS, fill), id: next_id() }
    }

    fn empty_table(slots: usize, fill: Option<[u8; 4]>) -> Vec<u32> {
        let mut table = vec![0; HEAD + slots * 2];
        table[0] = slots as u32 - 1;
        if let Some(color) = fill {
            table[1] = 1;
            table[2] = u32::from_le_bytes(color);
        }
        table
    }

    pub fn fill(&self) -> Option<[u8; 4]> {
        self.fill
    }

    pub fn grid(&self) -> i32 {
        self.grid
    }

    /// How many places have a colour of their own.
    pub fn len(&self) -> usize {
        self.colors.len()
    }

    /// Nothing is painted.
    pub fn is_empty(&self) -> bool {
        self.colors.is_empty() && self.fill.is_none()
    }

    /// The painted colour of a place; `None` where the mesh keeps its own.
    pub fn get(&self, place: Place) -> Option<[u8; 4]> {
        self.colors.get(&place).copied().or(self.fill)
    }

    pub fn set(&mut self, place: Place, color: [u8; 4]) {
        if self.colors.insert(place, color) == Some(color) {
            return;
        }
        self.id = next_id();
        let slots = self.table[0] as usize + 1;
        if self.colors.len() * 2 > slots {
            self.table = Self::empty_table((slots * 2).max((self.colors.len() * 2).next_power_of_two()), self.fill);
            for (place, color) in &self.colors {
                insert(&mut self.table, *place, *color);
            }
        } else {
            insert(&mut self.table, place, color);
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = (Place, [u8; 4])> {
        self.colors.iter().map(|(place, color)| (*place, *color))
    }

    /// The same colours on another grid: the model was imported again with another size.
    pub fn on_grid(self, grid: i32) -> Self {
        if grid == self.grid {
            return self;
        }
        let mut out = Self::filled(grid, self.fill);
        for (place, color) in self.iter() {
            out.set(place_on(grid, point_of(self.grid, place)), color);
        }
        out
    }

    pub(crate) fn table(&self) -> &[u32] {
        &self.table
    }

    pub(crate) fn id(&self) -> u64 {
        self.id
    }

    /// The colours as a text for a level: places in order, each as the difference from
    /// the one before, then the colours channel by channel; deflated, in base 64.
    pub fn to_text(&self) -> String {
        use std::io::Write as _;
        if self.colors.is_empty() {
            return String::new();
        }
        let mut all: Vec<(Place, [u8; 4])> = self.iter().collect();
        all.sort_unstable();
        let mut bytes = Vec::with_capacity(all.len() * 8);
        for axis in 0..3 {
            let mut last = 0i32;
            for (place, _) in &all {
                let step = place[axis].wrapping_sub(last);
                last = place[axis];
                let mut value = ((step << 1) ^ (step >> 31)) as u32;
                while value >= 0x80 {
                    bytes.push(value as u8 | 0x80);
                    value >>= 7;
                }
                bytes.push(value as u8);
            }
        }
        for channel in 0..4 {
            bytes.extend(all.iter().map(|(_, color)| color[channel]));
        }
        let mut out = flate2::write::DeflateEncoder::new((all.len() as u32).to_le_bytes().to_vec(), flate2::Compression::default());
        // Writing to memory does not fail.
        out.write_all(&bytes).and_then(|()| out.finish()).map(|bytes| base64(&bytes)).unwrap_or_default()
    }

    /// Reads [`Self::to_text`]; `None` if it is not one. The colour of a filled mesh is
    /// not in the text.
    pub fn from_text(grid: i32, fill: Option<[u8; 4]>, text: &str) -> Option<Self> {
        use std::io::Read as _;
        if text.is_empty() {
            return Some(Self::filled(grid, fill));
        }
        let packed = from_base64(text)?;
        let (count, packed) = packed.split_first_chunk::<4>()?;
        let count = u32::from_le_bytes(*count) as usize;
        let mut bytes = Vec::new();
        // A place takes at most five bytes per axis: a broken text does not fill the memory.
        flate2::read::DeflateDecoder::new(packed).take(count as u64 * 19).read_to_end(&mut bytes).ok()?;
        let mut rest = bytes.iter().copied();
        let mut axes: [Vec<i32>; 3] = Default::default();
        for axis in &mut axes {
            let mut last = 0i32;
            for _ in 0..count {
                let (mut value, mut shift) = (0u32, 0);
                loop {
                    let byte = rest.next()?;
                    value |= u32::from(byte & 0x7f).checked_shl(shift)?;
                    shift += 7;
                    if byte < 0x80 {
                        break;
                    }
                }
                last = last.wrapping_add((value >> 1) as i32 ^ -((value & 1) as i32));
                axis.push(last);
            }
        }
        let colors: Vec<u8> = rest.collect();
        if colors.len() != count * 4 {
            return None;
        }
        let mut out = Self::filled(grid, fill);
        out.table = Self::empty_table((count * 2).next_power_of_two().max(LEAST_SLOTS), fill);
        for i in 0..count {
            out.set([axes[0][i], axes[1][i], axes[2][i]], [0, 1, 2, 3].map(|channel| colors[channel * count + i]));
        }
        Some(out)
    }
}

const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let word = chunk.iter().enumerate().fold(0u32, |word, (i, byte)| word | u32::from(*byte) << (16 - i * 8));
        for i in 0..4 {
            out.push(if i <= chunk.len() { DIGITS[(word >> (18 - i * 6) & 63) as usize] as char } else { '=' });
        }
    }
    out
}

fn from_base64(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let (mut word, mut bits) = (0u32, 0);
    for byte in text.trim_end_matches('=').bytes() {
        word = word << 6 | DIGITS.iter().position(|digit| *digit == byte)? as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((word >> bits) as u8);
            word &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// The painted colours an entity with a mesh is drawn with.
#[derive(Component, Clone, Debug, PartialEq)]
pub struct PaintedVertices(pub Arc<PaintColors>);

/// The copy of a mesh with the painted colours in it. Not reflected: a level saves the
/// original mesh, never the copy.
#[derive(Component, Clone, Debug)]
pub struct PaintedMesh {
    pub source: Handle<Mesh>,
    /// The copy, in `Mesh3d` (or subdivided from there, [`TessellatedMesh`]).
    pub result: Handle<Mesh>,
}

/// The mesh of an entity before it was painted (and subdivided).
pub fn unpainted_mesh<'a>(mesh: &'a Mesh3d, tessellated: Option<&'a TessellatedMesh>, painted: Option<&'a PaintedMesh>) -> &'a Handle<Mesh> {
    let plain = plain_mesh(mesh, tessellated);
    painted.filter(|painted| painted.result == *plain).map_or(plain, |painted| &painted.source)
}

/// The colours of `mesh` with the painted ones over them; `None` when its vertices cannot
/// be read (they are only on the GPU, or compressed).
fn colors_of(mesh: &Mesh, painted: &PaintColors) -> Option<Vec<[f32; 4]>> {
    let VertexAttributeValues::Float32x3(positions) = mesh.try_attribute(Mesh::ATTRIBUTE_POSITION).ok()? else { return None };
    let own = mesh_colors(mesh);
    let color = |(i, position): (usize, &[f32; 3])| match painted.get(place_on(painted.grid(), Vec3::from_array(*position))) {
        Some(color) => color.map(|v| f32::from(v) / 255.0),
        None => own.and_then(|own| own.get(i)).copied().unwrap_or([1.0; 4]),
    };
    Some(positions.iter().enumerate().map(color).collect())
}

/// The colours that a mesh has of its own.
pub fn mesh_colors(mesh: &Mesh) -> Option<&Vec<[f32; 4]>> {
    match mesh.try_attribute_option(Mesh::ATTRIBUTE_COLOR).ok()?? {
        VertexAttributeValues::Float32x4(colors) => Some(colors),
        _ => None,
    }
}

type Drawn = (
    Entity,
    &'static Mesh3d,
    Ref<'static, PaintedVertices>,
    Option<&'static PaintedMesh>,
    Option<&'static TessellatedMesh>,
    Has<StaysMesh>,
);

/// Gives the meshes that Facet does not draw a copy with their painted colours.
pub(crate) fn paint_meshes(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    sources: Option<Res<FacetSources>>,
    painted: Query<Drawn, Without<FacetMesh3d>>,
    cleared: Query<(Entity, &Mesh3d, &PaintedMesh, Option<&TessellatedMesh>), Without<PaintedVertices>>,
    left: Query<Entity, (With<PaintedMesh>, Without<Mesh3d>)>,
) {
    for (entity, mesh, colors, copy, tessellated, stays) in &painted {
        let plain = plain_mesh(mesh, tessellated);
        let same = copy.filter(|copy| copy.result == *plain);
        if same.is_some() && !colors.is_changed() {
            continue;
        }
        let source = same.map_or(plain, |copy| &copy.source);
        // Facet is about to draw it.
        if !stays && sources.as_ref().is_some_and(|sources| sources.will_replace(source)) {
            continue;
        }
        let Some(original) = meshes.get(source) else { continue };
        let Some(new) = colors_of(original, &colors.0) else {
            if colors.is_changed() {
                warn!("The mesh of {entity} cannot show painted colours: its vertices are not in memory");
            }
            continue;
        };
        // A subdivided mesh is made again only out of another mesh.
        let known = same.filter(|copy| tessellated.is_none() && meshes.contains(&copy.result));
        if let Some(copy) = known {
            if let Some(mut mesh) = meshes.get_mut(&copy.result) {
                mesh.insert_attribute(Mesh::ATTRIBUTE_COLOR, new);
            }
            continue;
        }
        let mut copy = original.clone();
        copy.insert_attribute(Mesh::ATTRIBUTE_COLOR, new);
        let result = meshes.add(copy);
        commands.entity(entity).insert((PaintedMesh { source: source.clone(), result: result.clone() }, Mesh3d(result)));
    }
    for (entity, mesh, copy, tessellated) in &cleared {
        let mut entity = commands.entity(entity);
        entity.remove::<PaintedMesh>();
        if copy.result == *plain_mesh(mesh, tessellated) {
            entity.insert(Mesh3d(copy.source.clone()));
        }
    }
    for entity in &left {
        commands.entity(entity).remove::<PaintedMesh>();
    }
}

pub(crate) fn build(app: &mut App) {
    app.add_systems(PostUpdate, paint_meshes.before(crate::material_graph::runtime::MaterialGraphSystems));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the shader does (`vertex_color` in `facet.wesl`).
    fn look_up(table: &[u32], place: Place) -> Option<[u8; 4]> {
        let (mut slot, mark) = hash(place);
        loop {
            slot &= table[0];
            let at = HEAD + slot as usize * 2;
            match table[at] {
                0 => return (table[1] != 0).then(|| table[2].to_le_bytes()),
                found if found == mark => return Some(table[at + 1].to_le_bytes()),
                _ => slot += 1,
            }
        }
    }

    fn many() -> PaintColors {
        let mut colors = PaintColors::new(10);
        for i in 0..5000i32 {
            colors.set([i % 40 * 1024, i / 40 * 512 - 30_000, -i], [i as u8, (i / 7) as u8, 3, 255]);
        }
        colors
    }

    #[test]
    fn the_table_of_the_gpu_finds_every_colour_and_no_other() {
        let colors = many();
        assert_eq!(colors.len(), 5000);
        for (place, color) in colors.iter() {
            assert_eq!(look_up(colors.table(), place), Some(color));
        }
        for i in 0..5000 {
            assert_eq!(look_up(colors.table(), [i, i + 1, 7]), None);
        }
        // Never more than half full: a search is short.
        assert!(colors.table().len() > colors.len() * 4);
        // A filled mesh: the same colour everywhere else.
        let mut filled = PaintColors::filled(10, Some([9, 8, 7, 6]));
        filled.set([1, 2, 3], [1; 4]);
        assert_eq!((look_up(filled.table(), [1, 2, 3]), look_up(filled.table(), [0; 3])), (Some([1; 4]), Some([9, 8, 7, 6])));
    }

    #[test]
    fn colours_survive_the_text_of_a_level() {
        let colors = many();
        let text = colors.to_text();
        assert!(text.len() < 5000 * 8, "{} characters", text.len());
        assert_eq!(PaintColors::from_text(10, None, &text).unwrap(), colors);
        assert_eq!(PaintColors::from_text(10, Some([5; 4]), "").unwrap(), PaintColors::filled(10, Some([5; 4])));
        for broken in ["?", "AAAA", &text[..text.len() / 2]] {
            assert!(PaintColors::from_text(10, None, broken).is_none(), "{broken}");
        }
    }

    #[test]
    fn colours_follow_a_model_to_another_grid() {
        let mut colors = PaintColors::new(10);
        colors.set(place_on(10, Vec3::new(0.5, -1.25, 3.0)), [1, 2, 3, 4]);
        let finer = colors.on_grid(16);
        assert_eq!(finer.get(place_on(16, Vec3::new(0.5, -1.25, 3.0))), Some([1, 2, 3, 4]));
    }

    fn app() -> App {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default())).init_asset::<Mesh>().add_systems(Update, paint_meshes);
        app
    }

    fn mesh_of(app: &App, entity: Entity) -> Handle<Mesh> {
        app.world().get::<Mesh3d>(entity).unwrap().0.clone()
    }

    #[test]
    fn a_painted_mesh_is_a_copy_and_the_original_comes_back() {
        let mut app = app();
        let cube = app.world_mut().resource_mut::<Assets<Mesh>>().add(Cuboid::from_length(1.0));
        let painted = app.world_mut().spawn(Mesh3d(cube.clone())).id();
        let other = app.world_mut().spawn(Mesh3d(cube.clone())).id();
        let mut colors = PaintColors::new(MESH_GRID);
        colors.set(place_on(MESH_GRID, Vec3::splat(0.5)), [255, 0, 0, 255]);
        app.world_mut().entity_mut(painted).insert(PaintedVertices(Arc::new(colors.clone())));
        app.update();

        let copy = mesh_of(&app, painted);
        assert_ne!(copy, cube);
        assert_eq!(mesh_of(&app, other), cube, "the other cube has its colours");
        let red = |app: &App| mesh_colors(app.world().resource::<Assets<Mesh>>().get(&copy).unwrap()).unwrap().iter().filter(|c| **c == [1.0, 0.0, 0.0, 1.0]).count();
        // A corner of a cube is three vertices, one per face.
        assert_eq!(red(&app), 3);

        // Another stroke changes the same copy.
        colors.set(place_on(MESH_GRID, Vec3::splat(-0.5)), [255, 0, 0, 255]);
        app.world_mut().entity_mut(painted).insert(PaintedVertices(Arc::new(colors)));
        app.update();
        assert_eq!(mesh_of(&app, painted), copy);
        assert_eq!(red(&app), 6);

        app.world_mut().entity_mut(painted).remove::<PaintedVertices>();
        app.update();
        assert_eq!(mesh_of(&app, painted), cube);
        assert!(!app.world().entity(painted).contains::<PaintedMesh>());
    }

    #[test]
    fn the_system_has_no_access_conflicts() {
        IntoSystem::into_system(paint_meshes).initialize(&mut World::new());
    }
}
