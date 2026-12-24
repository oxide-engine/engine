//! Meshes dense enough for Displacement, for meshes drawn without Facet.
//!
//! A graph with Displacement moves the vertices of the mesh along their
//! normal, and a plane of two triangles has four of them: the height needs
//! vertices to move. When the material of an entity asks for it (Material
//! Output › Tessellation, the longest edge in metres of the mesh), the entity
//! gets a subdivided copy of its mesh (`facet::core::tessellate`: edges cut in
//! half until short, the mesh stays closed), shared by every entity with the
//! same mesh and edge. Its bounds grow by how far the vertices can move, so the
//! displaced parts are not culled at the edges of the view.
//!
//! The edge of the material is the shortest: from afar, where it would cover
//! less than [`PIXELS`] pixels, it doubles, and doubles again. All together the
//! copies have at most `r.displacement.max_triangles` triangles in the level:
//! when they would have more, the heaviest get longer edges, and the log says
//! which. The copies are made in the background; until one is there, the entity
//! keeps the mesh that it has.
//!
//! The original stays in [`TessellatedMesh`] and comes back when the material
//! changes or goes away; a level saves the original (the copy has no path), and
//! Patina lights the original. A mesh that someone else replaces (a Shape
//! resized) is subdivided again. Meshes that cannot be read (only on the GPU,
//! compressed attributes, morph targets, not triangles) stay as they are, with
//! a warning in the log.

use std::collections::BinaryHeap;

use super::runtime::GraphMaterialAsset;
use crate::facet::core::tessellate::{self, Blend, Channel, TriangleMesh};
use crate::patina::surface_cache::PatinaInternal;
use crate::scalability::RenderScalability;
use crate::settings::RenderInternal;
use bevy::asset::AssetId;
use bevy::camera::primitives::Aabb;
use bevy::ecs::system::SystemParam;
use bevy::shape::Aabb3d;
use bevy::mesh::{Indices, MeshVertexAttribute, PrimitiveTopology, VertexAttributeValues};
use bevy::platform::collections::{HashMap, HashSet};
use bevy::prelude::*;
use bevy::tasks::{AsyncComputeTaskPool, Task, futures::check_ready};

/// At most this many triangles per subdivided mesh.
pub const MAX_TESSELLATED_TRIANGLES: usize = 2_000_000;
/// An edge shorter than this on the screen shows nothing more.
const PIXELS: f32 = 4.0;
/// How many times the edge can double.
const LEVELS: u8 = 7;
/// Copies made at the same time: a large one takes hundreds of megabytes while it is made.
const AT_ONCE: usize = 4;
/// Frames for which a copy that nobody draws is kept: who walks back finds it again.
const KEEP: u32 = 900;
/// How many meshes a message names.
const NAMED: usize = 5;

/// The mesh an entity had before its material's Displacement subdivided it.
/// Not reflected: the level saves the original mesh, never the copy.
#[derive(Component, Clone, Debug)]
pub struct TessellatedMesh {
    pub source: Handle<Mesh>,
    /// The subdivided copy in `Mesh3d`.
    pub result: Handle<Mesh>,
    /// The longest edge of the copy, in metres of the mesh.
    pub edge: f32,
}

/// The mesh of an entity without the subdivision: what stays the same while the detail
/// follows the camera.
pub fn plain_mesh<'a>(mesh: &'a Mesh3d, tessellated: Option<&'a TessellatedMesh>) -> &'a Handle<Mesh> {
    tessellated.filter(|t| t.result == mesh.0).map_or(&mesh.0, |t| &t.source)
}

/// The original mesh, the edge and the margin of the bounds (in tenths of a millimetre).
type Key = (AssetId<Mesh>, u32, u32);

enum Copy {
    Making(Task<Result<Option<Mesh>, String>>),
    /// With its triangles.
    Ready(Handle<Mesh>, u32),
    /// No edge is long enough to be cut, or the mesh cannot be subdivided.
    Original,
}

/// What an original weighs, to know the triangles of a copy before it is made.
#[derive(Clone, Copy)]
struct Weight {
    triangles: u32,
    area: f32,
}

impl Weight {
    fn of(mesh: &Mesh) -> Option<Self> {
        let VertexAttributeValues::Float32x3(positions) = mesh.try_attribute(Mesh::ATTRIBUTE_POSITION).ok()? else { return None };
        let at = |i: usize| positions.get(i).map(|p| Vec3::from_array(*p));
        let indices: Vec<usize> = match mesh.try_indices_option().ok()? {
            Some(indices) => indices.iter().collect(),
            None => (0..positions.len()).collect(),
        };
        let area = indices
            .chunks_exact(3)
            .filter_map(|t| Some((at(t[1])? - at(t[0])?).cross(at(t[2])? - at(t[0])?).length() * 0.5))
            .sum();
        Some(Self { triangles: (indices.len() / 3) as u32, area })
    }

    /// A triangle with edges between half the longest and the longest has about a fifth of
    /// the square of the longest.
    fn cut(self, edge: f32) -> u32 {
        ((self.area / (0.2 * edge * edge)) as u32).clamp(self.triangles, MAX_TESSELLATED_TRIANGLES as u32)
    }
}

/// The copies already made, and what they were chosen by.
#[derive(Default)]
pub(super) struct Cache {
    copies: HashMap<Key, Copy>,
    /// When each copy was last wanted.
    wanted: HashMap<Key, u32>,
    /// The copies: they are not subdivided again (the hidden twin of a mesh
    /// that compiles its new material starts from the copy).
    results: HashSet<AssetId<Mesh>>,
    weights: HashMap<AssetId<Mesh>, Weight>,
    warned: HashSet<AssetId<Mesh>>,
    /// The level that the camera gave to each entity.
    levels: HashMap<Entity, u8>,
    /// The meshes that the log said have longer edges.
    told: HashSet<AssetId<Mesh>>,
    frame: u32,
}

pub(super) fn build(app: &mut App) {
    app.add_systems(PostUpdate, tessellate_for_displacement.after(super::runtime::MaterialGraphSystems));
}

fn tenths(metres: f32) -> u32 {
    (metres.max(0.0) * 10_000.0).round() as u32
}

fn edge_of(edge: f32, level: u8) -> f32 {
    edge * (1u32 << level) as f32
}

/// The cameras that look at the level.
#[derive(SystemParam)]
pub(super) struct Views<'w, 's> {
    cameras: Query<
        'w,
        's,
        (&'static Camera, &'static GlobalTransform, &'static Projection),
        (With<Camera3d>, Without<RenderInternal>, Without<PatinaInternal>),
    >,
}

/// A camera: where it is, and the metres that a pixel covers (at a metre, or anywhere).
#[derive(Clone, Copy, Debug)]
struct View {
    at: Vec3,
    pixel: f32,
    perspective: bool,
}

impl Views<'_, '_> {
    fn active(&self) -> Vec<View> {
        self.cameras
            .iter()
            .filter(|(camera, ..)| camera.is_active)
            .filter_map(|(camera, transform, projection)| {
                let height = camera.physical_viewport_size()?.y.max(1) as f32;
                let (pixel, perspective) = match projection {
                    Projection::Perspective(p) => (2.0 * (p.fov * 0.5).tan() / height, true),
                    Projection::Orthographic(p) => (p.area.height().abs() / height, false),
                    Projection::Custom(_) => return Some(View { at: transform.translation(), pixel: 0.0, perspective: false }),
                };
                Some(View { at: transform.translation(), pixel, perspective })
            })
            .collect()
    }
}

/// The metres that a pixel covers on the nearest point of a mesh, in units of the mesh.
fn pixel_on(views: &[View], transform: &GlobalTransform, bounds: Option<&Aabb>) -> f32 {
    let scale = transform.scale().abs().max_element().max(1e-6);
    let nearest = |at: Vec3| {
        let Some(bounds) = bounds else { return 0.0 };
        let local = transform.affine().inverse().transform_point3(at);
        let (center, half) = (Vec3::from(bounds.center), Vec3::from(bounds.half_extents));
        let on = local.clamp(center - half, center + half);
        transform.transform_point(on).distance(at)
    };
    views
        .iter()
        .map(|view| if view.perspective { view.pixel * nearest(view.at) } else { view.pixel })
        .reduce(f32::min)
        .unwrap_or(0.0)
        / scale
}

/// How many times the edge doubles before it covers [`PIXELS`]. Once finer, a mesh goes
/// coarser again only a little further on: standing on the border changes nothing.
fn level_from(edge: f32, pixel: f32, before: Option<u8>) -> u8 {
    let doubled = (PIXELS * pixel / edge).max(1.0).log2();
    let doubled = if doubled.is_finite() { doubled } else { 0.0 };
    match before {
        Some(before) if doubled >= before as f32 && doubled < before as f32 + 1.25 => before,
        _ => (doubled as u8).min(LEVELS - 1),
    }
}

/// Raises the levels until the triangles are at most `limit`, the heaviest first.
/// `triangles(i, level)` are those of a mesh.
fn fit(levels: &mut [u8], limit: u64, triangles: impl Fn(usize, u8) -> u32) -> u64 {
    let mut total: u64 = levels.iter().enumerate().map(|(i, level)| u64::from(triangles(i, *level))).sum();
    if total <= limit {
        return total;
    }
    let mut heaviest: BinaryHeap<(u32, usize)> = levels.iter().enumerate().map(|(i, level)| (triangles(i, *level), i)).collect();
    while total > limit {
        let Some((now, i)) = heaviest.pop() else { break };
        let Some((level, lighter)) = (levels[i] + 1..LEVELS).map(|level| (level, triangles(i, level))).find(|(_, lighter)| *lighter < now) else {
            continue;
        };
        total -= u64::from(now - lighter);
        levels[i] = level;
        heaviest.push((lighter, i));
    }
    total
}

/// An entity whose material asks for the subdivision.
struct Wanted {
    entity: Entity,
    source: Handle<Mesh>,
    edge: f32,
    margin: f32,
    /// Its weight counts in the level (not the preview of a material).
    counts: bool,
}

impl Wanted {
    fn key(&self, level: u8) -> Key {
        (self.source.id(), tenths(edge_of(self.edge, level)), tenths(self.margin))
    }
}

/// Names of the meshes, for the log.
#[derive(SystemParam)]
pub(super) struct Names<'w, 's> {
    names: Query<'w, 's, &'static Name>,
    assets: Option<Res<'w, AssetServer>>,
}

impl Names<'_, '_> {
    fn of(&self, entity: Entity, mesh: AssetId<Mesh>) -> String {
        let named = self.names.get(entity).ok().map(|name| name.to_string());
        named.or_else(|| self.assets.as_ref()?.get_path(mesh).map(|path| path.to_string())).unwrap_or_else(|| "a mesh without a name".to_owned())
    }
}

/// Gives the meshes with a Displacement material their subdivided copy, and
/// the others their original back.
#[allow(clippy::type_complexity, clippy::too_many_arguments)]
pub(super) fn tessellate_for_displacement(
    mut commands: Commands,
    graph_meshes: Query<(
        Entity,
        &Mesh3d,
        &MeshMaterial3d<GraphMaterialAsset>,
        Option<&TessellatedMesh>,
        Option<&GlobalTransform>,
        Option<&Aabb>,
        Has<RenderInternal>,
    )>,
    others: Query<(Entity, &Mesh3d, &TessellatedMesh), Without<MeshMaterial3d<GraphMaterialAsset>>>,
    views: Views,
    names: Names,
    scalability: Option<Res<RenderScalability>>,
    materials: Res<Assets<GraphMaterialAsset>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut cache: Local<Cache>,
) {
    let cache = &mut *cache;
    cache.frame = cache.frame.wrapping_add(1);
    let active = views.active();
    let mut wanted: Vec<Wanted> = Vec::new();
    let mut levels: Vec<u8> = Vec::new();
    let mut before = std::mem::take(&mut cache.levels);
    for (entity, mesh, material, tessellated, transform, bounds, internal) in &graph_meshes {
        // Until the material is there, nothing changes.
        let Some(material) = materials.get(&material.0) else { continue };
        let edge = if material.extension.uses_displacement { material.extension.tessellation_edge } else { 0.0 };
        // The original: the one kept aside, unless someone replaced the copy.
        let tessellated = tessellated.filter(|t| t.result == mesh.0);
        let source = tessellated.map_or_else(|| mesh.0.clone(), |t| t.source.clone());
        if edge <= 0.0 || cache.results.contains(&source.id()) {
            if let Some(t) = tessellated {
                commands.entity(entity).insert(Mesh3d(t.source.clone())).remove::<TessellatedMesh>();
            }
            continue;
        }
        let level = match transform {
            Some(transform) if !internal => level_from(edge, pixel_on(&active, transform, bounds), before.remove(&entity)),
            _ => 0,
        };
        cache.levels.insert(entity, level);
        levels.push(level);
        wanted.push(Wanted { entity, source, edge, margin: material.extension.facet_wpo_margin, counts: !internal });
    }
    // No graph material any more: the original comes back.
    for (entity, mesh, tessellated) in &others {
        if tessellated.result == mesh.0 {
            commands.entity(entity).insert(Mesh3d(tessellated.source.clone()));
        }
        commands.entity(entity).remove::<TessellatedMesh>();
    }
    if wanted.is_empty() && cache.copies.is_empty() {
        return;
    }

    // The copies that are done.
    let Cache { copies, results, warned, weights, .. } = cache;
    for (key, copy) in copies.iter_mut() {
        let Copy::Making(task) = copy else { continue };
        let Some(made) = check_ready(task) else { continue };
        *copy = match made {
            Ok(Some(mesh)) => {
                let triangles = mesh.indices().map_or(0, |indices| indices.len() / 3) as u32;
                let handle = meshes.add(mesh);
                results.insert(handle.id());
                Copy::Ready(handle, triangles)
            }
            Ok(None) => Copy::Original,
            Err(why) => {
                if warned.insert(key.0) {
                    warn!("Displacement: the mesh cannot be subdivided ({why}): it is displaced at its own vertices");
                }
                Copy::Original
            }
        };
    }

    // All together they must fit.
    for wanted in &wanted {
        if !weights.contains_key(&wanted.source.id())
            && let Some(weight) = meshes.get(&wanted.source).and_then(Weight::of)
        {
            weights.insert(wanted.source.id(), weight);
        }
    }
    let triangles = |i: usize, level: u8| -> u32 {
        let wanted = &wanted[i];
        let own = weights.get(&wanted.source.id()).map_or(0, |weight| weight.triangles);
        match copies.get(&wanted.key(level)) {
            _ if !wanted.counts => 0,
            Some(Copy::Ready(_, triangles)) => *triangles,
            Some(Copy::Original) => own,
            _ => weights.get(&wanted.source.id()).map_or(0, |weight| weight.cut(edge_of(wanted.edge, level))),
        }
    };
    let limit = scalability.as_ref().map_or(8_000_000, |s| s.displacement.max_triangles);
    let from_afar = levels.clone();
    let total = fit(&mut levels, u64::from(limit), triangles);
    let making = copies.values().filter(|copy| matches!(copy, Copy::Making(_))).count();
    // While copies are made their triangles are a guess: the log waits for the numbers.
    if making == 0 {
        let longer: HashSet<AssetId<Mesh>> =
            (0..wanted.len()).filter(|&i| levels[i] > from_afar[i]).map(|i| wanted[i].source.id()).collect();
        if !longer.is_subset(&cache.told) {
            let asked: u64 = from_afar.iter().enumerate().map(|(i, level)| u64::from(triangles(i, *level))).sum();
            let mut heaviest: HashMap<AssetId<Mesh>, (u64, u32, Entity)> = HashMap::default();
            for (i, level) in from_afar.iter().enumerate() {
                let entry = heaviest.entry(wanted[i].source.id()).or_insert((0, 0, wanted[i].entity));
                entry.0 += u64::from(triangles(i, *level));
                entry.1 += 1;
            }
            let mut heaviest: Vec<_> = heaviest.into_iter().collect();
            heaviest.sort_unstable_by_key(|(id, (triangles, ..))| (std::cmp::Reverse(*triangles), *id));
            let list: Vec<String> = heaviest
                .iter()
                .take(NAMED)
                .map(|(id, (triangles, times, entity))| match times {
                    1 => format!("{} ({triangles} triangles)", names.of(*entity, *id)),
                    _ => format!("{} and {} like it ({triangles} triangles)", names.of(*entity, *id), times - 1),
                })
                .collect();
            warn!(
                "Displacement: the subdivided meshes would have {asked} triangles, more than r.displacement.max_triangles ({limit}): \
                 the heaviest get longer edges ({total} triangles now). A longer Tessellation Edge does the same by choice. The heaviest: {}",
                list.join(", ")
            );
            cache.told.extend(longer);
        }
    }

    // Each gets its copy, when it is there.
    let mut room = AT_ONCE.saturating_sub(making);
    for (wanted, &level) in wanted.iter().zip(&levels) {
        let key = wanted.key(level);
        cache.wanted.insert(key, cache.frame);
        let Ok((_, mesh, _, tessellated, ..)) = graph_meshes.get(wanted.entity) else { continue };
        let tessellated = tessellated.filter(|t| t.result == mesh.0);
        match copies.get(&key) {
            Some(Copy::Ready(result, _)) if *result != mesh.0 => {
                let edge = edge_of(wanted.edge, level);
                commands.entity(wanted.entity).insert((Mesh3d(result.clone()), TessellatedMesh { source: wanted.source.clone(), result: result.clone(), edge }));
            }
            Some(Copy::Original) if tessellated.is_some() => {
                commands.entity(wanted.entity).insert(Mesh3d(wanted.source.clone())).remove::<TessellatedMesh>();
            }
            Some(_) => {}
            None if room == 0 => {}
            None => match meshes.get(&wanted.source) {
                Some(original) => {
                    let (original, edge, margin) = (original.clone(), edge_of(wanted.edge, level), wanted.margin);
                    let task = AsyncComputeTaskPool::get().spawn(async move { subdivided(&original, edge, margin) });
                    copies.insert(key, Copy::Making(task));
                    room -= 1;
                }
                // Still loading.
                None => {}
            },
        }
    }

    // Copies that nobody has wanted for a while are let go (a Shape resized makes a new mesh
    // every time), those on their way too.
    let Cache { wanted: last, frame, .. } = cache;
    let drawn: HashSet<AssetId<Mesh>> = graph_meshes.iter().map(|(_, mesh, ..)| mesh.0.id()).collect();
    copies.retain(|key, copy| {
        let keep = last.get(key).is_some_and(|at| frame.wrapping_sub(*at) < KEEP) || matches!(copy, Copy::Ready(handle, _) if drawn.contains(&handle.id()));
        if !keep {
            last.remove(key);
            if let Copy::Ready(handle, _) = copy {
                results.remove(&handle.id());
            }
        }
        keep
    });
    if frame.is_multiple_of(KEEP) {
        let sources: HashSet<AssetId<Mesh>> = copies.keys().map(|key| key.0).collect();
        weights.retain(|id, _| sources.contains(id));
    }
}

/// How each attribute of a Bevy mesh is carried to the new vertices.
fn blend_of(attribute: &MeshVertexAttribute) -> Blend {
    if attribute.id == Mesh::ATTRIBUTE_NORMAL.id {
        Blend::Direction
    } else if attribute.id == Mesh::ATTRIBUTE_TANGENT.id {
        Blend::Tangent
    } else {
        Blend::Linear
    }
}

/// The subdivided copy of `mesh` (edges at most `edge` long), with bounds grown
/// by `margin`; `None` if no edge is long enough to be cut.
pub fn subdivided(mesh: &Mesh, edge: f32, margin: f32) -> Result<Option<Mesh>, String> {
    if mesh.primitive_topology() != PrimitiveTopology::TriangleList {
        return Err("not a triangle list".to_owned());
    }
    if mesh.has_morph_targets() {
        return Err("it has morph targets".to_owned());
    }
    let attributes = mesh.try_attributes().map_err(|_| "kept only on the GPU".to_owned())?;
    let mut positions = Vec::new();
    let mut channels = Vec::new();
    let mut layout = Vec::new();
    for (attribute, values) in attributes {
        if attribute.id == Mesh::ATTRIBUTE_POSITION.id {
            let VertexAttributeValues::Float32x3(values) = values else { return Err("compressed positions".to_owned()) };
            positions = values.clone();
            continue;
        }
        let (components, flat): (usize, Vec<f32>) = match values {
            VertexAttributeValues::Float32(v) => (1, v.clone()),
            VertexAttributeValues::Float32x2(v) => (2, v.iter().flatten().copied().collect()),
            VertexAttributeValues::Float32x3(v) => (3, v.iter().flatten().copied().collect()),
            VertexAttributeValues::Float32x4(v) => (4, v.iter().flatten().copied().collect()),
            _ => return Err(format!("attribute {} cannot be blended (skinned or compressed)", attribute.name)),
        };
        channels.push(Channel::new(components, blend_of(attribute), flat));
        layout.push(attribute.clone());
    }
    if positions.is_empty() {
        return Err("no positions".to_owned());
    }
    let indices: Vec<u32> = match mesh.indices() {
        Some(Indices::U16(i)) => i.iter().map(|&i| i as u32).collect(),
        Some(Indices::U32(i)) => i.clone(),
        None => (0..positions.len() as u32).collect(),
    };
    let mut triangles = TriangleMesh { positions, channels, indices };
    let result = tessellate::tessellate(&mut triangles, edge, MAX_TESSELLATED_TRIANGLES);
    if result.triangles_after == result.triangles_before {
        return Ok(None);
    }
    let mut copy = Mesh::new(PrimitiveTopology::TriangleList, mesh.asset_usage);
    copy.enable_raytracing = mesh.enable_raytracing;
    let bounds = Aabb3d::from_point_cloud(bevy::math::Isometry3d::IDENTITY, triangles.positions.iter().map(|p| Vec3::from_array(*p)));
    copy.insert_attribute(Mesh::ATTRIBUTE_POSITION, triangles.positions);
    for (attribute, channel) in layout.into_iter().zip(triangles.channels) {
        let values = match channel.components {
            1 => VertexAttributeValues::Float32(channel.values),
            2 => VertexAttributeValues::Float32x2(channel.values.chunks_exact(2).map(|v| [v[0], v[1]]).collect()),
            3 => VertexAttributeValues::Float32x3(channel.values.chunks_exact(3).map(|v| [v[0], v[1], v[2]]).collect()),
            _ => VertexAttributeValues::Float32x4(channel.values.chunks_exact(4).map(|v| [v[0], v[1], v[2], v[3]]).collect()),
        };
        copy.insert_attribute(attribute, values);
    }
    copy.insert_indices(Indices::U32(triangles.indices));
    // The displaced vertices stay inside the bounds (frustum culling).
    let grow = bevy::math::Vec3A::splat(margin.max(0.0));
    copy.final_aabb = Some(Aabb3d { min: bounds.min - grow, max: bounds.max + grow });
    Ok(Some(copy))
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::asset::RenderAssetUsages;
    use bevy::camera::primitives::MeshAabb;

    fn plane() -> Mesh {
        Plane3d::default().mesh().size(2.0, 2.0).build()
    }

    #[test]
    fn a_plane_gets_dense_and_keeps_its_attributes() {
        let source = plane().with_generated_tangents().expect("tangents");
        let copy = subdivided(&source, 0.1, 0.25).expect("readable").expect("subdivided");
        let positions = copy.attribute(Mesh::ATTRIBUTE_POSITION).expect("positions").len();
        assert!(copy.indices().expect("indices").len() / 3 > 500);
        for attribute in [Mesh::ATTRIBUTE_NORMAL, Mesh::ATTRIBUTE_UV_0, Mesh::ATTRIBUTE_TANGENT] {
            assert_eq!(copy.attribute(attribute.clone()).map(VertexAttributeValues::len), Some(positions), "{}", attribute.name);
        }
        // The bounds grow by the margin: the displaced vertices are not culled.
        let aabb = copy.get_aabb().expect("bounds");
        assert!((aabb.half_extents.y - 0.25).abs() < 1e-4, "{aabb:?}");
        // Short edges already: nothing to do.
        assert!(subdivided(&source, 5.0, 0.0).expect("readable").is_none());
    }

    #[test]
    fn meshes_that_cannot_be_blended_are_refused() {
        let lines = Mesh::new(PrimitiveTopology::LineList, RenderAssetUsages::default());
        assert!(subdivided(&lines, 0.1, 0.0).is_err());
        let mut skinned = plane();
        skinned.insert_attribute(Mesh::ATTRIBUTE_JOINT_INDEX, VertexAttributeValues::Uint16x4(vec![[0; 4]; 4]));
        assert!(subdivided(&skinned, 0.1, 0.0).is_err());
    }

    /// A world with a plane whose material asks for edges of 0.1 m.
    fn displaced() -> (World, Schedule, Entity, Handle<Mesh>) {
        AsyncComputeTaskPool::get_or_init(Default::default);
        let mut world = World::new();
        world.init_resource::<Assets<Mesh>>();
        world.init_resource::<Assets<GraphMaterialAsset>>();
        let source = world.resource_mut::<Assets<Mesh>>().add(plane());
        let material = GraphMaterialAsset {
            base: StandardMaterial::default(),
            extension: super::super::runtime::GraphShader { uses_displacement: true, tessellation_edge: 0.1, ..default() },
        };
        let material = world.resource_mut::<Assets<GraphMaterialAsset>>().add(material);
        let bounds = Aabb { center: default(), half_extents: bevy::math::Vec3A::new(1.0, 0.0, 1.0) };
        let entity = world.spawn((Mesh3d(source.clone()), MeshMaterial3d(material), GlobalTransform::default(), bounds)).id();
        let mut schedule = Schedule::default();
        schedule.add_systems(tessellate_for_displacement);
        (world, schedule, entity, source)
    }

    fn until(world: &mut World, schedule: &mut Schedule, done: impl Fn(&World) -> bool) {
        for _ in 0..2000 {
            schedule.run(world);
            if done(world) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        panic!("it never happened");
    }

    fn drawn(world: &World, entity: Entity) -> (Handle<Mesh>, usize) {
        let mesh = world.get::<Mesh3d>(entity).expect("mesh").0.clone();
        let triangles = world.resource::<Assets<Mesh>>().get(&mesh).and_then(Mesh::indices).expect("indices").len() / 3;
        (mesh, triangles)
    }

    #[test]
    fn the_copy_is_made_once_and_kept() {
        let (mut world, mut schedule, entity, source) = displaced();
        until(&mut world, &mut schedule, |world| world.get::<TessellatedMesh>(entity).is_some());
        let (copy, _) = drawn(&world, entity);
        assert_ne!(copy, source);
        let kept = world.get::<TessellatedMesh>(entity).expect("the original is kept aside");
        assert_eq!(kept.source, source);
        assert_eq!(plain_mesh(world.get::<Mesh3d>(entity).unwrap(), Some(kept)), &source);
        // Frame after frame the same copy: no new mesh each frame.
        for _ in 0..5 {
            schedule.run(&mut world);
        }
        assert_eq!(drawn(&world, entity).0, copy);
        assert_eq!(world.resource::<Assets<Mesh>>().len(), 2);
        // Without the material the original comes back.
        world.entity_mut(entity).remove::<MeshMaterial3d<GraphMaterialAsset>>();
        schedule.run(&mut world);
        assert_eq!(world.get::<Mesh3d>(entity).expect("mesh").0, source);
        assert!(world.get::<TessellatedMesh>(entity).is_none());
    }

    #[test]
    fn a_level_over_its_triangles_gets_longer_edges() {
        let (mut world, mut schedule, entity, _) = displaced();
        until(&mut world, &mut schedule, |world| world.get::<TessellatedMesh>(entity).is_some());
        let (_, fine) = drawn(&world, entity);
        let mut scalability = RenderScalability::default();
        scalability.displacement.max_triangles = fine as u32 / 2;
        world.insert_resource(scalability);
        until(&mut world, &mut schedule, |world| drawn(world, entity).1 < fine);
        let (_, coarse) = drawn(&world, entity);
        assert!(coarse <= fine / 2, "{coarse} of {fine}");
        // With room again the detail comes back.
        world.insert_resource(RenderScalability::default());
        until(&mut world, &mut schedule, |world| drawn(world, entity).1 == fine);
    }

    #[test]
    fn the_edge_doubles_with_the_distance() {
        let views = |distance: f32| [View { at: Vec3::new(0.0, distance, 0.0), pixel: 0.001, perspective: true }];
        let bounds = Aabb { center: default(), half_extents: bevy::math::Vec3A::new(50.0, 1.0, 50.0) };
        let level = |distance: f32, before| level_from(0.02, pixel_on(&views(distance), &GlobalTransform::default(), Some(&bounds)), before);
        // 4 pixels are 2 cm at 5 metres from the surface, which is at 1 metre.
        assert_eq!((level(2.0, None), level(5.5, None), level(11.5, None), level(21.5, None), level(1e6, None)), (0, 0, 1, 2, LEVELS - 1));
        // Just past the border it stays; well past it, no. Coming back it is finer at once.
        assert_eq!((level(11.5, Some(0)), level(15.0, Some(0)), level(10.5, Some(1))), (0, 1, 0));
        // Inside the bounds it is the finest, and a mesh twice as large has edges twice as long.
        assert_eq!(level(0.5, None), 0);
        let twice = GlobalTransform::from_scale(Vec3::splat(2.0));
        assert_eq!(level_from(0.02, pixel_on(&views(13.0), &twice, Some(&bounds)), None), 0);
        assert_eq!(level_from(0.02, pixel_on(&[], &GlobalTransform::default(), Some(&bounds)), None), 0);
    }

    #[test]
    fn the_heaviest_get_longer_edges_first() {
        let triangles = |i: usize, level: u8| [100_000u32, 4_000, 900][i] >> (2 * level);
        let mut levels = [0, 0, 0];
        assert_eq!(fit(&mut levels, 200_000, triangles), 104_900);
        assert_eq!(levels, [0, 0, 0]);
        assert!(fit(&mut levels, 30_000, triangles) <= 30_000);
        assert_eq!(levels, [1, 0, 0]);
        assert!(fit(&mut levels, 8_000, triangles) <= 8_000);
        assert_eq!(levels, [3, 0, 0]);
        // What cannot get lighter stays as it is, and the search ends.
        let mut levels = [0, 2];
        assert_eq!(fit(&mut levels, 0, |_, _| 5), 10);
        assert_eq!(levels, [0, 2]);
    }

    #[test]
    fn the_guess_is_near_the_count() {
        let mesh = plane();
        let weight = Weight::of(&mesh).expect("readable");
        assert_eq!(weight.triangles, 2);
        for edge in [0.3, 0.1, 0.04] {
            let copy = subdivided(&mesh, edge, 0.0).expect("readable").expect("subdivided");
            let count = copy.indices().expect("indices").len() as f32 / 3.0;
            let ratio = weight.cut(edge) as f32 / count;
            assert!((0.4..2.5).contains(&ratio), "{edge}: {} for {count}", weight.cut(edge));
        }
    }

    #[test]
    fn the_system_initializes() {
        IntoSystem::into_system(tessellate_for_displacement).initialize(&mut World::new());
    }
}
