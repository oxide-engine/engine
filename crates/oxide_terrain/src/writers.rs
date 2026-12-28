//! What is drawn over the layers of the terrain, in its runtime virtual texture: paths and
//! roads along a spline ([`LandscapeSpline`]), meshes ([`DrawInVirtualTexture`]) and the
//! decals of the kind `Ground`. This module turns them into triangles in the space of the
//! terrain the camera is on; [`oxide_render::ground_writers`] draws them.

use crate::store::{Terrain, TerrainState, Terrains, normalize};
use crate::virtual_texture::CurrentGround;
use bevy::asset::LoadState;
use bevy::ecs::system::SystemParam;
use bevy::math::Affine3A;
use bevy::mesh::{Indices, PrimitiveTopology, VertexAttributeValues};
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use oxide_render::decals::{Decal, DecalKind, content_texture_path};
use oxide_render::ground_writers::{GroundWriter, GroundWriters, WriterLook, WriterMaterial, WriterShape, WriterVertex, graph_module};
use oxide_render::material_graph::{GraphMaterial, LayerMaterials, LayerState};
use oxide_spline::{MeasuredSpline, Spline};
use std::sync::Arc;

/// A path or a road on the terrain, along the `Spline` of the same entity: it takes the shape
/// of the ground and is drawn in its virtual texture, so the grass and the rocks near it
/// blend with it too. The width of each point of the spline counts.
#[derive(Component, Reflect, Clone, PartialEq, Debug)]
#[reflect(Component, Default, Clone, PartialEq)]
#[type_path = "oxide_terrain"]
#[require(Spline, Transform, Visibility)]
pub struct LandscapeSpline {
    /// Graph material (`.oxmat`) or instance (`.oxmatinst`) of the Content. If present, it
    /// takes the place of the textures, colour, roughness and metallic.
    pub material: String,
    /// Textures of the Content; empty: only colour, roughness and metallic.
    pub albedo: String,
    pub normal: String,
    /// Occlusion in red, roughness in green, metallic in blue.
    pub surface: String,
    /// Multiplies the albedo; its alpha is the opacity.
    pub color: Color,
    pub roughness: f32,
    pub metallic: f32,
    /// Metres of a point of the spline whose width is 1.
    pub width: f32,
    /// Metres in which it fades into the ground at its borders.
    pub falloff: f32,
    /// How ragged the borders are: 0 a clean line, 1 a trodden path.
    pub raggedness: f32,
    /// Metres covered by one repetition of the textures.
    pub tiling: f32,
    /// The plants that grow by themselves stay off it; the painted ones do not.
    pub clear_plants: bool,
    /// Where two cross, the one with the higher order is on top.
    pub order: i32,
}

impl Default for LandscapeSpline {
    fn default() -> Self {
        Self {
            material: String::new(),
            albedo: String::new(),
            normal: String::new(),
            surface: String::new(),
            color: Color::srgb(0.42, 0.34, 0.26),
            roughness: 0.95,
            metallic: 0.0,
            width: 2.0,
            falloff: 0.7,
            raggedness: 0.6,
            tiling: 2.0,
            clear_plants: true,
            order: 0,
        }
    }
}

/// The mesh of the entity is also drawn in the virtual texture of the terrain, seen from
/// above: what reads the ground (its layers, the rocks, the grass) sees it.
#[derive(Component, Reflect, Clone, Copy, PartialEq, Debug)]
#[reflect(Component, Default, Clone, PartialEq)]
#[type_path = "oxide_terrain"]
pub struct DrawInVirtualTexture {
    pub opacity: f32,
    /// Where two are in the same place, the one with the higher order is on top.
    pub order: i32,
}

impl Default for DrawInVirtualTexture {
    fn default() -> Self {
        Self { opacity: 1.0, order: 0 }
    }
}

pub(crate) fn plugin(app: &mut App) {
    app.register_type::<LandscapeSpline>().register_type::<DrawInVirtualTexture>().init_resource::<Clearings>();
}

/// The ground a path keeps free from the plants that grow by themselves.
#[derive(Clone, PartialEq, Debug, Default)]
pub(crate) struct Clearing {
    /// The middle of the path and its half width, one after the other.
    points: Vec<(Vec2, f32)>,
    bounds: Rect,
}

impl Clearing {
    fn new(road: &LandscapeSpline, spline: &Spline, place: Affine3A) -> Self {
        let curve = MeasuredSpline::new(spline, place);
        let length = curve.length();
        if !length.is_finite() || length < 1e-3 {
            return Self::default();
        }
        let steps = (length / STEP).ceil().min(100_000.0) as usize;
        let points: Vec<(Vec2, f32)> = (0..=steps)
            .map(|step| {
                let along = length * step as f32 / steps as f32;
                // Where it fades into the ground there may be some.
                let half = (spline.width_and_roll(curve.t_at(along)).0 * road.width - road.falloff) * 0.5;
                (curve.position(along).truncate(), half.max(0.0))
            })
            .collect();
        let bounds = points.iter().map(|&(at, half)| Rect::from_center_half_size(at, Vec2::splat(half))).reduce(|a, b| a.union(b)).unwrap_or_default();
        Self { points, bounds }
    }

    fn has(&self, at: Vec2) -> bool {
        self.bounds.contains(at)
            && self.points.windows(2).any(|pair| {
                let ((a, wide_a), (b, wide_b)) = (pair[0], pair[1]);
                let t = ((at - a).dot(b - a) / (b - a).length_squared().max(1e-6)).clamp(0.0, 1.0);
                at.distance(a.lerp(b, t)) < wide_a.lerp(wide_b, t)
            })
    }
}

/// The clearings of the terrain the camera is on, in its space.
#[derive(Resource, Clone, PartialEq, Default)]
pub(crate) struct Clearings {
    terrain: Option<Entity>,
    list: Arc<Vec<Clearing>>,
}

impl Clearings {
    pub fn has(&self, terrain: Entity, at: Vec2) -> bool {
        self.terrain == Some(terrain) && self.list.iter().any(|clearing| clearing.has(at))
    }

    /// Where there are plants to put or to take away, coming from `before`.
    pub fn changes(&self, before: &Self) -> Vec<(Entity, Rect)> {
        let same = |other: &Self, clearing: &Clearing| self.terrain == before.terrain && other.list.contains(clearing);
        let gone = before.list.iter().filter(|clearing| !same(self, clearing)).map(|clearing| (before.terrain, clearing.bounds));
        let new = self.list.iter().filter(|clearing| !same(before, clearing)).map(|clearing| (self.terrain, clearing.bounds));
        gone.chain(new).filter_map(|(terrain, bounds)| Some((terrain?, bounds))).collect()
    }
}

/// The side of the pieces a decal and the length of the pieces a road is cut into: each has
/// the slope of the ground under it.
const STEP: f32 = 1.0;
/// Metres of road that are drawn together.
const PART: f32 = 6.0;
/// Triangles of a mesh that is drawn in the ground, at most.
const MAX_TRIANGLES: usize = 200_000;

/// Something in the scene that draws in the ground.
#[derive(Clone, PartialEq)]
enum Source {
    Spline(LandscapeSpline, Spline),
    Decal(Decal),
    Mesh { mesh: AssetId<Mesh>, material: MeshLook, opacity: f32 },
}

#[derive(Clone, PartialEq)]
enum MeshLook {
    Graph(String),
    Standard(AssetId<StandardMaterial>),
    None,
}

/// What a writer was made of: when it is the same there is nothing to do.
#[derive(Clone, PartialEq)]
struct Made {
    source: Source,
    order: i32,
    /// From the entity to the terrain.
    place: Affine3A,
    /// The terrain, and how many times it changed.
    ground: (Entity, u64, u64),
}

pub(crate) struct Known {
    made: Made,
    shape: Arc<WriterShape>,
    clearing: Option<Clearing>,
    /// The last one whose material was there.
    writer: Option<GroundWriter>,
}

/// The scene, for [`collect_writers`].
#[derive(SystemParam)]
#[allow(clippy::type_complexity)]
pub(crate) struct Scene<'w, 's> {
    splines: Query<'w, 's, (Entity, &'static LandscapeSpline, &'static Spline, &'static GlobalTransform, &'static InheritedVisibility)>,
    decals: Query<'w, 's, (Entity, &'static Decal, &'static GlobalTransform, &'static InheritedVisibility)>,
    meshes: Query<
        'w,
        's,
        (
            Entity,
            &'static DrawInVirtualTexture,
            &'static Mesh3d,
            Option<&'static GraphMaterial>,
            Option<&'static MeshMaterial3d<StandardMaterial>>,
            &'static GlobalTransform,
            &'static InheritedVisibility,
        ),
    >,
}

/// Images by their path in the Content.
#[derive(SystemParam)]
pub(crate) struct Textures<'w, 's> {
    server: Res<'w, AssetServer>,
    known: Local<'s, HashMap<String, Handle<Image>>>,
}

impl Textures<'_, '_> {
    /// The texture, if it has a path and it is not missing.
    fn get(&mut self, path: &str) -> Option<Handle<Image>> {
        let path = path.trim();
        if path.is_empty() {
            return None;
        }
        let server = &self.server;
        let handle = self.known.entry(path.to_owned()).or_insert_with(|| server.load(content_texture_path(path))).clone();
        (!matches!(server.load_state(&handle), LoadState::Failed(_))).then_some(handle)
    }
}

/// Finds what draws in the ground of this frame.
#[allow(clippy::too_many_arguments)]
pub(crate) fn collect_writers(
    current: Res<CurrentGround>,
    terrains: Res<Terrains>,
    grounds: Query<(&Terrain, &GlobalTransform)>,
    scene: Scene,
    meshes: Res<Assets<Mesh>>,
    standard: Res<Assets<StandardMaterial>>,
    mut graphs: LayerMaterials,
    mut textures: Textures,
    mut shaders: Local<HashMap<u64, Handle<Shader>>>,
    mut known: Local<HashMap<Entity, Known>>,
    mut writers: ResMut<GroundWriters>,
    mut clearings: ResMut<Clearings>,
) {
    let ground = current.0.as_ref().filter(|ground| ground.has_pages()).and_then(|ground| {
        let (terrain, place) = grounds.get(ground.terrain).ok()?;
        Some((ground.terrain, terrains.get(&normalize(&terrain.asset))?, place.affine().inverse()))
    });
    let Some((terrain, state, from_world)) = ground else {
        if !writers.0.is_empty() {
            *writers = default();
            known.clear();
        }
        clearings.set_if_neq(default());
        return;
    };
    let here = (terrain, state.generation, state.epoch());
    let mut found: Vec<(Entity, Made)> = Vec::new();
    let mut add = |entity, source, order, place: &GlobalTransform| {
        found.push((entity, Made { source, order, place: from_world * place.affine(), ground: here }));
    };
    for (entity, road, spline, place, visible) in &scene.splines {
        if visible.get() && spline.points.len() > 1 {
            add(entity, Source::Spline(road.clone(), spline.clone()), road.order, place);
        }
    }
    for (entity, decal, place, visible) in &scene.decals {
        if visible.get() && decal.kind == DecalKind::Ground {
            add(entity, Source::Decal(decal.clone()), decal.order, place);
        }
    }
    for (entity, drawn, mesh, graph, material, place, visible) in &scene.meshes {
        if !visible.get() {
            continue;
        }
        let material = match (graph, material) {
            (Some(graph), _) => MeshLook::Graph(graph.material.clone()),
            (_, Some(material)) => MeshLook::Standard(material.0.id()),
            _ => MeshLook::None,
        };
        add(entity, Source::Mesh { mesh: mesh.0.id(), material, opacity: drawn.opacity }, drawn.order, place);
    }
    if found.is_empty() {
        if !writers.0.is_empty() {
            *writers = default();
        }
        clearings.set_if_neq(default());
        known.clear();
        return;
    }

    known.retain(|entity, _| found.iter().any(|(found, _)| found == entity));
    let mut list = Vec::with_capacity(found.len());
    for (entity, made) in found {
        let before = known.remove(&entity);
        let clearing = match (&before, &made.source) {
            (Some(before), _) if before.made == made => before.clearing.clone(),
            (_, Source::Spline(road, spline)) if road.clear_plants => Some(Clearing::new(road, spline, made.place)),
            _ => None,
        };
        let shape = match &before {
            Some(before) if before.made == made => before.shape.clone(),
            before => {
                let shape = match &made.source {
                    Source::Spline(road, spline) => road_shape(road, spline, made.place, state),
                    Source::Decal(_) => decal_shape(made.place, state),
                    Source::Mesh { mesh, .. } => match meshes.get(*mesh) {
                        Some(mesh) => mesh_shape(mesh, made.place),
                        // It is still loading.
                        None => continue,
                    },
                };
                // The same triangles stay the same ones: the ground far from an edit is not
                // drawn again.
                match before {
                    Some(before) if *before.shape == shape => before.shape.clone(),
                    _ => Arc::new(shape),
                }
            }
        };
        let look = look_of(&made.source, &standard, &mut graphs, &mut textures, &mut shaders);
        // While a material is on its way what was there stays.
        let writer = match look {
            Some((look, falloff, ragged, opacity)) => Some(GroundWriter { entity, order: made.order, shape: shape.clone(), look, falloff, ragged, opacity }),
            None => before.and_then(|before| before.writer),
        };
        list.extend(writer.clone());
        known.insert(entity, Known { made, shape, clearing, writer });
    }
    let mut cleared: Vec<(Entity, &Clearing)> = known.iter().filter_map(|(&entity, known)| Some((entity, known.clearing.as_ref()?))).collect();
    cleared.sort_by_key(|(entity, _)| *entity);
    if clearings.terrain != Some(terrain) || !clearings.list.iter().eq(cleared.iter().map(|(_, clearing)| *clearing)) {
        let list = cleared.into_iter().map(|(_, clearing)| clearing.clone()).collect();
        *clearings = Clearings { terrain: Some(terrain), list: Arc::new(list) };
    }
    // The same order at every run, for the ones that did not choose it.
    list.sort_by_key(|writer| (writer.order, writer.entity));
    if *writers.0 != list {
        writers.0 = Arc::new(list);
    }
}

/// The look of a writer with its falloff, raggedness and opacity; `None` if its material is
/// not there yet.
fn look_of(
    source: &Source,
    standard: &Assets<StandardMaterial>,
    graphs: &mut LayerMaterials,
    textures: &mut Textures,
    shaders: &mut HashMap<u64, Handle<Shader>>,
) -> Option<(WriterLook, f32, f32, f32)> {
    let mut graph = |path: &str, textures: &mut Textures| match graphs.get(path) {
        LayerState::Ready(material) => {
            // Two graphs with the same code may cut the mask at another height.
            let key = material.compiled.hash ^ u64::from(material.compiled.settings.opacity_mask_threshold.to_bits()) << 32;
            let shader = shaders
                .entry(key)
                .or_insert_with(|| graphs.shaders.add(Shader::from_wesl(graph_module(&material.compiled), format!("oxide_material_graph/g{key:016x}.wesl"))))
                .clone();
            let mut slots = material.textures.iter().map(|path| textures.get(path));
            Some(WriterLook::Graph {
                shader,
                params: material.params.v.into(),
                textures: std::array::from_fn(|_| slots.next().flatten()),
            })
        }
        LayerState::Pending | LayerState::Failed => None,
    };
    match source {
        Source::Spline(road, _) => {
            let look = if road.material.trim().is_empty() {
                WriterLook::Textures {
                    material: WriterMaterial {
                        color: road.color.to_linear().to_vec4(),
                        roughness: road.roughness,
                        metallic: road.metallic,
                        normal_strength: 1.0,
                        packed: 1.0,
                    },
                    textures: [&road.albedo, &road.normal, &road.surface].map(|path| textures.get(path)),
                }
            } else {
                graph(&road.material, textures)?
            };
            Some((look, road.falloff, road.raggedness, 1.0))
        }
        Source::Decal(decal) => {
            let look = WriterLook::Textures {
                material: WriterMaterial {
                    color: decal.color.to_linear().to_vec4(),
                    roughness: decal.roughness,
                    metallic: 0.0,
                    normal_strength: 1.0,
                    packed: 1.0,
                },
                textures: [&decal.image, &decal.normal, &decal.surface].map(|path| textures.get(path)),
            };
            Some((look, 0.0, 0.0, 1.0))
        }
        Source::Mesh { material, opacity, .. } => {
            let look = match material {
                MeshLook::Graph(path) => graph(path, textures)?,
                MeshLook::Standard(id) => standard_look(standard.get(*id)?),
                MeshLook::None => standard_look(&StandardMaterial::default()),
            };
            Some((look, 0.0, 0.0, *opacity))
        }
    }
}

fn standard_look(material: &StandardMaterial) -> WriterLook {
    WriterLook::Textures {
        material: WriterMaterial {
            color: material.base_color.to_linear().to_vec4(),
            roughness: material.perceptual_roughness,
            metallic: material.metallic,
            normal_strength: 1.0,
            packed: if material.metallic_roughness_texture.is_some() { 1.0 } else { 0.0 },
        },
        textures: [material.base_color_texture.clone(), material.normal_map_texture.clone(), material.metallic_roughness_texture.clone()],
    }
}

/// The height and the normal of the ground, also just outside of it.
fn ground_at(state: &TerrainState, at: Vec2) -> (f32, Vec3) {
    (state.height_at(at).unwrap_or(0.0), state.normal_at(at).unwrap_or(Vec3::Z))
}

/// Two triangles for each square of a grid of vertices `across` wide.
fn squares(grid: &[WriterVertex], across: usize) -> impl Iterator<Item = WriterVertex> + '_ {
    let rows = grid.len() / across;
    (0..rows.saturating_sub(1)).flat_map(move |row| {
        (0..across - 1).flat_map(move |column| {
            let a = row * across + column;
            [a, a + 1, a + across, a + 1, a + across + 1, a + across].map(|i| grid[i])
        })
    })
}

/// A decal: a unit square in the XY plane of its entity, the top of the picture towards +X
/// and its right towards +Y. It follows the slope of the ground.
fn decal_shape(place: Affine3A, state: &TerrainState) -> WriterShape {
    let right = place.transform_vector3(Vec3::Y);
    let cells = |side: Vec3| ((side.truncate().length() / STEP).ceil() as usize).clamp(1, 32);
    let (rows, columns) = (cells(place.transform_vector3(Vec3::X)), cells(right));
    let mut grid = Vec::with_capacity((rows + 1) * (columns + 1));
    for row in 0..=rows {
        for column in 0..=columns {
            let (x, y) = (row as f32 / rows as f32 - 0.5, column as f32 / columns as f32 - 0.5);
            let at = place.transform_point3(Vec3::new(x, y, 0.0));
            let (height, normal) = ground_at(state, at.truncate());
            grid.push(WriterVertex {
                position: [at.x, at.y, height],
                edge: 1.0,
                uv: [y + 0.5, 0.5 - x],
                normal: normal.into(),
                tangent: right.normalize_or(Vec3::Y).extend(-1.0).into(),
                color: [1.0; 4],
            });
        }
    }
    let mut shape = WriterShape::default();
    shape.add(squares(&grid, columns + 1));
    shape
}

/// The ribbon of a road: the pictures go along it, their top forward.
fn road_shape(road: &LandscapeSpline, spline: &Spline, place: Affine3A, state: &TerrainState) -> WriterShape {
    let curve = MeasuredSpline::new(spline, place);
    let length = curve.length();
    let mut shape = WriterShape::default();
    if !length.is_finite() || length < 1e-3 {
        return shape;
    }
    let widest = spline.points.iter().map(|point| point.width).fold(0.0, f32::max) * road.width;
    let steps = ((length / STEP.min(widest.max(0.2))).ceil() as usize).clamp(1, 100_000);
    let across = ((widest / STEP).ceil() as usize).next_multiple_of(2).clamp(2, 16) + 1;
    let tiling = road.tiling.max(0.01);
    let row = |step: usize| {
        let along = length * step as f32 / steps as f32;
        let (middle, forward) = (curve.position(along), curve.direction(along));
        let forward = forward.truncate().normalize_or(Vec2::X);
        let right = Vec2::new(-forward.y, forward.x);
        let half = spline.width_and_roll(curve.t_at(along)).0.max(0.0) * road.width * 0.5;
        (0..across).map(move |column| {
            let offset = half * (column as f32 / (across - 1) as f32 * 2.0 - 1.0);
            let at = middle.truncate() + right * offset;
            let (height, normal) = ground_at(state, at);
            WriterVertex {
                position: [at.x, at.y, height],
                edge: half - offset.abs(),
                uv: [offset / tiling + 0.5, -along / tiling],
                normal: normal.into(),
                tangent: right.extend(0.0).extend(-1.0).into(),
                color: [1.0; 4],
            }
        })
    };
    let per_part = ((PART * steps as f32 / length).ceil() as usize).max(1);
    for first in (0..steps).step_by(per_part) {
        let grid: Vec<WriterVertex> = (first..=(first + per_part).min(steps)).flat_map(row).collect();
        shape.add(squares(&grid, across));
    }
    shape
}

/// A mesh as it is.
fn mesh_shape(mesh: &Mesh, place: Affine3A) -> WriterShape {
    let mut shape = WriterShape::default();
    let (Ok(Some(VertexAttributeValues::Float32x3(positions))), PrimitiveTopology::TriangleList) =
        (mesh.try_attribute_option(Mesh::ATTRIBUTE_POSITION), mesh.primitive_topology())
    else {
        warn_once!("Draw In Virtual Texture: a mesh whose triangles are only on the GPU cannot be drawn in the ground");
        return shape;
    };
    let normals = match mesh.try_attribute_option(Mesh::ATTRIBUTE_NORMAL) {
        Ok(Some(VertexAttributeValues::Float32x3(normals))) => Some(normals),
        _ => None,
    };
    let uvs = match mesh.try_attribute_option(Mesh::ATTRIBUTE_UV_0) {
        Ok(Some(VertexAttributeValues::Float32x2(uvs))) => Some(uvs),
        _ => None,
    };
    let tangents = match mesh.try_attribute_option(Mesh::ATTRIBUTE_TANGENT) {
        Ok(Some(VertexAttributeValues::Float32x4(tangents))) => Some(tangents),
        _ => None,
    };
    let colors = match mesh.try_attribute_option(Mesh::ATTRIBUTE_COLOR) {
        Ok(Some(VertexAttributeValues::Float32x4(colors))) => Some(colors),
        _ => None,
    };
    let to_normal = place.matrix3.inverse().transpose();
    let vertex = |i: usize| {
        let at = place.transform_point3(positions[i].into());
        let normal = normals.map_or(Vec3::Z, |n| Vec3::from(to_normal * Vec3A::from(n[i])).normalize_or(Vec3::Z));
        let tangent = tangents.map_or(Vec4::new(1.0, 0.0, 0.0, 1.0), |t| Vec4::from(t[i]));
        let along = place.transform_vector3(tangent.truncate()).normalize_or(Vec3::X);
        WriterVertex {
            position: at.into(),
            edge: 1.0,
            uv: uvs.map_or([0.0; 2], |uv| uv[i]),
            normal: normal.into(),
            tangent: along.extend(tangent.w).into(),
            color: colors.map_or([1.0; 4], |color| color[i]),
        }
    };
    let count = positions.len();
    let indices: Vec<usize> = match mesh.try_indices_option() {
        Ok(Some(Indices::U16(indices))) => indices.iter().map(|&i| usize::from(i)).collect(),
        Ok(Some(Indices::U32(indices))) => indices.iter().map(|&i| i as usize).collect(),
        _ => (0..count).collect(),
    };
    if indices.len() / 3 > MAX_TRIANGLES {
        warn_once!("Draw In Virtual Texture: a mesh of {} triangles is too large to be drawn in the ground (at most {MAX_TRIANGLES})", indices.len() / 3);
        return shape;
    }
    // Only what faces up is seen from above.
    let faces_up = |triangle: &[WriterVertex; 3]| {
        let [a, b, c] = triangle.map(|v| Vec2::new(v.position[0], v.position[1]));
        (b - a).perp_dot(c - a) * place.matrix3.determinant().signum() > 0.0
    };
    let triangles = indices.as_chunks::<3>().0.iter().filter(|triangle| triangle.iter().all(|&i| i < count));
    shape.add(triangles.map(|triangle| triangle.map(vertex)).filter(faces_up).flatten());
    shape
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::data::TerrainData;
    use oxide_protocol::terrain::TerrainDef;

    #[test]
    fn the_system_starts() {
        IntoSystem::into_system(collect_writers).initialize(&mut World::new());
    }

    fn slope() -> Terrains {
        let mut terrains = Terrains::default();
        let def = TerrainDef { chunks: [2, 2], ..default() };
        let mut data = TerrainData::flat(&def);
        let scale = crate::core::Scale::new(&def);
        for y in 0..data.size.y {
            for x in 0..data.size.x {
                let i = data.index(x, y);
                data.heights[i] = scale.value(x as f32 * 0.5) as u16;
            }
        }
        terrains.insert("slope.oxterrain", def, Some(data));
        terrains
    }

    fn area(shape: &WriterShape) -> f32 {
        shape
            .vertices
            .as_chunks::<3>()
            .0
            .iter()
            .map(|triangle| {
                let [a, b, c] = triangle.map(|v| Vec2::new(v.position[0], v.position[1]));
                (b - a).perp_dot(c - a) * 0.5
            })
            .sum()
    }

    #[test]
    fn a_decal_lies_on_the_ground_the_right_way_round() {
        let terrains = slope();
        let state = terrains.get("slope.oxterrain").unwrap();
        let place = Affine3A::from_scale_rotation_translation(Vec3::new(4.0, 2.0, 1.0), Quat::IDENTITY, Vec3::new(10.0, 5.0, 0.0));
        let shape = decal_shape(place, state);
        assert!((area(&shape).abs() - 8.0).abs() < 1e-3);
        assert_eq!(shape.parts, [(0..shape.vertices.len() as u32, Rect::new(8.0, 4.0, 12.0, 6.0))]);
        for vertex in &shape.vertices {
            // The top of the picture is ahead, its right on the right.
            let (x, y) = (vertex.position[0], vertex.position[1]);
            assert!((vertex.uv[0] - (y - 4.0) / 2.0).abs() < 1e-5 && (vertex.uv[1] - (12.0 - x) / 4.0).abs() < 1e-5);
            // The ground goes up along X.
            assert!(vertex.normal[0] < -0.3 && vertex.normal[2] > 0.8, "{:?}", vertex.normal);
        }
    }

    #[test]
    fn a_road_is_as_wide_as_its_points_and_cut_in_parts() {
        let terrains = slope();
        let state = terrains.get("slope.oxterrain").unwrap();
        let mut spline = Spline::path([Vec3::new(-20.0, 0.0, 0.0), Vec3::new(20.0, 0.0, 0.0)]);
        spline.points[1].width = 2.0;
        let shape = road_shape(&LandscapeSpline::default(), &spline, Affine3A::IDENTITY, state);
        // Two metres at one end and four at the other.
        assert!((area(&shape).abs() - 120.0).abs() < 1.0, "{}", area(&shape));
        assert!(shape.parts.len() >= 6, "{} parts", shape.parts.len());
        assert!(shape.vertices.iter().all(|v| v.edge >= 0.0) && shape.vertices.iter().any(|v| v.edge > 1.9));
        assert_eq!(shape.parts.iter().map(|(range, _)| range.len()).sum::<usize>(), shape.vertices.len());
    }

    #[test]
    fn plants_stay_off_a_path() {
        let road = LandscapeSpline { width: 3.0, falloff: 1.0, ..default() };
        let spline = Spline::path([Vec3::new(-20.0, 0.0, 0.0), Vec3::new(20.0, 0.0, 0.0)]);
        let one = Clearing::new(&road, &spline, Affine3A::IDENTITY);
        assert!(one.has(Vec2::new(3.3, 0.9)) && !one.has(Vec2::new(3.3, 1.1)) && !one.has(Vec2::new(23.0, 0.0)));
        let terrain = World::new().spawn_empty().id();
        let with = |list: &[&Clearing]| Clearings { terrain: Some(terrain), list: Arc::new(list.iter().map(|&one| one.clone()).collect()) };
        assert!(with(&[&one]).has(terrain, Vec2::ZERO));
        // Only what is different is to be done again.
        let other = Clearing::new(&road, &spline, Affine3A::from_translation(Vec3::new(0.0, 50.0, 0.0)));
        assert_eq!(with(&[&one, &other]).changes(&with(&[&one])), [(terrain, other.bounds)]);
        assert_eq!(Clearings::default().changes(&with(&[&one])), [(terrain, one.bounds)]);
    }

    #[test]
    fn of_a_mesh_only_what_faces_up_is_drawn() {
        let cube = Mesh::from(Cuboid::new(2.0, 3.0, 4.0));
        let shape = mesh_shape(&cube, Affine3A::from_scale(Vec3::splat(2.0)));
        assert_eq!(shape.vertices.len(), 6, "the top of the cube");
        assert!((area(&shape) - 24.0).abs() < 1e-3);
        assert!(shape.vertices.iter().all(|v| v.position[2] == 4.0 && v.normal[2] > 0.99));
    }
}
