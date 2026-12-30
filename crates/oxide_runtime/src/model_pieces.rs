//! What a model looks like, for who draws many copies of it without an entity for each: the
//! meshes it is made of, with their materials and where they are in it, as Facet draws them.
//!
//! They are taken from a hidden copy of the model, so its materials, its virtual geometry and
//! what an import changes are those of any object of the level.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use bevy::ecs::system::SystemState;
use bevy::math::Affine3A;
use bevy::mesh::skinning::SkinnedMesh;
use bevy::prelude::*;
use bevy::reflect::PartialReflect;
use bevy::tasks::{AsyncComputeTaskPool, Task, block_on, futures_lite::future};
use oxide_remote::EditorOnly;
use oxide_render::facet::core::format::MeshData;
use oxide_render::facet::{BulkInstance, FacetAsset, FacetInstances, FacetMesh3d, FacetUse, OnGround, StaysMesh};
use oxide_render::material_graph::{GraphMaterial, GraphMaterialAsset, GraphMaterials, MaterialState};

/// A model with nothing left to read that is not whole by now is taken as it is, in seconds.
const WAIT: f32 = 20.0;
/// Frames in which nothing of a model changes, before it is taken.
const CALM: u32 = 3;

/// A mesh with its material, where it is in the object.
pub(crate) struct Piece {
    pub local: Affine3A,
    asset: Handle<FacetAsset>,
    mesh: u32,
    material: Handle<StandardMaterial>,
    graph: Option<Handle<GraphMaterialAsset>>,
    /// The part of the hidden copy it was taken from, when its material is made with nodes: who
    /// edits it makes another.
    edited: Option<Entity>,
    radius: f32,
}

impl Piece {
    /// Somebody edited its material, and the hidden copy has another one by now.
    fn is_another(&self, world: &World) -> bool {
        let Some(part) = self.edited.and_then(|part| world.get_entity(part).ok()) else { return false };
        match (part.get::<MeshMaterial3d<GraphMaterialAsset>>(), part.get::<MeshMaterial3d<StandardMaterial>>()) {
            (Some(graph), _) => self.graph.as_ref() != Some(&graph.0),
            (None, Some(material)) => self.graph.is_some() || self.material != material.0,
            // It is about to have one.
            (None, None) => false,
        }
    }

    /// How far it reaches from its origin, when that is there.
    pub fn radius_at(&self, at: &Affine3A) -> f32 {
        self.radius * longest(at)
    }

    /// Many of them, drawn as one entity.
    pub fn copies(&self, copies: Vec<BulkInstance>, cast_shadows: bool) -> FacetInstances {
        FacetInstances {
            asset: self.asset.clone(),
            mesh: self.mesh,
            material: self.material.clone(),
            graph_material: self.graph.clone(),
            instances: Arc::new(copies),
            cast_shadows,
            wind: 0.0,
            color_variation: 0.0,
            subsurface: 0.0,
            on_ground: OnGround::default(),
        }
    }
}

/// A mesh without virtual geometry of its own gets one.
enum Made {
    Now(Task<Option<FacetAsset>>),
    Done(Option<Handle<FacetAsset>>),
}

enum Model {
    /// A hidden copy, from which its pieces are taken.
    Waiting { copy: Entity, since: f32, made: HashMap<Entity, Made>, calm: (usize, u32) },
    /// The copy is still there when a piece can become another ([`Piece::edited`]).
    Ready { pieces: Arc<[Piece]>, copy: Option<Entity> },
}

/// Some models and their pieces, by number.
#[derive(Default)]
pub(crate) struct ModelPieces(Vec<Model>);

/// Whether Facet draws in this game: without it there are no copies of anything.
pub(crate) fn are_drawn(world: &mut World) -> bool {
    world.contains_resource::<Assets<FacetAsset>>() && SystemState::<FacetUse>::new(world).get(world).is_ok_and(|facet| facet.is_on())
}

impl ModelPieces {
    /// The number of a new model, an object that has these components. Until its pieces are
    /// known there is a hidden copy of it, with `mark`.
    pub fn add(&mut self, world: &mut World, mark: impl Bundle, components: Vec<Box<dyn PartialReflect>>) -> usize {
        let copy = world.spawn((Name::new("Model Copy"), EditorOnly, mark, Transform::default(), Visibility::Hidden)).id();
        #[cfg(feature = "physics")]
        world.entity_mut(copy).insert(oxide_physics::NoCollision);
        let registry = world.resource::<AppTypeRegistry>().clone();
        let registry = registry.read();
        for component in components {
            let info = component.get_represented_type_info();
            if let Some(insert) = info.and_then(|info| registry.get_type_data::<ReflectComponent>(info.type_id())) {
                insert.insert(&mut world.entity_mut(copy), &*component, &registry);
            }
        }
        let since = world.resource::<Time<Real>>().elapsed_secs();
        self.0.push(Model::Waiting { copy, since, made: HashMap::new(), calm: (0, 0) });
        self.0.len() - 1
    }

    /// The pieces of a model, none when it cannot be drawn. `None`: they are not known yet.
    pub fn of(&self, model: usize) -> Option<&Arc<[Piece]>> {
        match &self.0[model] {
            Model::Ready { pieces, .. } => Some(pieces),
            Model::Waiting { .. } => None,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Takes the pieces of the models that are ready. Whether one that was ready is another now:
    /// who draws its pieces does it again when they are there.
    pub fn follow(&mut self, world: &mut World) -> bool {
        let now = world.resource::<Time<Real>>().elapsed_secs();
        let mut others = false;
        for model in &mut self.0 {
            if let Model::Ready { pieces, copy: Some(copy) } = model
                && pieces.iter().any(|piece| piece.is_another(world))
            {
                *model = Model::Waiting { copy: *copy, since: now, made: HashMap::new(), calm: (0, 0) };
                others = true;
            }
        }
        if !self.0.iter().any(|model| matches!(model, Model::Waiting { .. })) {
            return others;
        }
        let mut facet_use = SystemState::<FacetUse>::new(world);
        for model in &mut self.0 {
            let Model::Waiting { copy, since, made, calm } = model else { continue };
            let Look { pieces, whole, comes } = {
                let Ok(facet) = facet_use.get(world) else { continue };
                look_at(world, &facet, *copy, made)
            };
            // With many of them at once, one can wait a long time for its turn.
            if comes || is_being_read(world, *copy) {
                *since = now;
            }
            let late = now - *since > WAIT;
            // Those made now become assets.
            for made in made.values_mut() {
                if let Made::Now(task) = made
                    && let Some(done) = block_on(future::poll_once(task))
                {
                    *made = Made::Done(done.map(|asset| world.resource_mut::<Assets<FacetAsset>>().add(asset)));
                }
            }
            if whole {
                // What a frame puts on the parts of a model (their materials) comes a little
                // after them.
                *calm = if calm.0 == pieces.len() { (calm.0, calm.1 + 1) } else { (pieces.len(), 0) };
            }
            if (!whole || pieces.is_empty() || calm.1 < CALM) && !late {
                continue;
            }
            let copy = *copy;
            let stays = pieces.iter().any(|piece| piece.edited.is_some());
            *model = Model::Ready { pieces: pieces.into(), copy: stays.then_some(copy) };
            if !stays && let Ok(copy) = world.get_entity_mut(copy) {
                copy.despawn();
            }
        }
        others
    }
}

/// The file of the model, or one that it names, has not arrived yet.
fn is_being_read(world: &World, copy: Entity) -> bool {
    use bevy::asset::RecursiveDependencyLoadState::{Loading, NotLoaded};
    let Some(server) = world.get_resource::<AssetServer>() else { return false };
    let model = world.get::<bevy::world_serialization::WorldAssetRoot>(copy);
    model.is_some_and(|model| matches!(server.get_recursive_dependency_load_state(&model.0), Some(Loading | NotLoaded)))
}

/// What the copy of a model is made of.
struct Look {
    pieces: Vec<Piece>,
    /// Those are all.
    whole: bool,
    /// Something of it is on its way.
    comes: bool,
}

fn look_at(world: &World, facet: &FacetUse, copy: Entity, made: &mut HashMap<Entity, Made>) -> Look {
    let assets = world.resource::<Assets<FacetAsset>>();
    let meshes = world.get_resource::<Assets<Mesh>>();
    let graphs = world.get_resource::<Assets<GraphMaterialAsset>>();
    let standard = world.get_resource::<Assets<StandardMaterial>>();
    let mut pieces = Vec::new();
    let mut all = vec![copy];
    let (mut whole, mut comes) = (true, false);
    while let Some(entity) = all.pop() {
        let Ok(part) = world.get_entity(entity) else { continue };
        all.extend(part.get::<Children>().into_iter().flat_map(|children| children.iter()));
        let (drawn, mesh) = (part.get::<FacetMesh3d>(), part.get::<Mesh3d>());
        if (drawn.is_none() && mesh.is_none()) || part.contains::<crate::lods::LowerLod>() || part.contains::<SkinnedMesh>() || part.contains::<oxide_render::settings::RenderInternal>() {
            continue;
        }
        let graph = match (part.get::<GraphMaterial>(), part.get::<MeshMaterial3d<GraphMaterialAsset>>()) {
            (None, _) => None,
            (Some(_), Some(graph)) => match graphs.and_then(|graphs| graphs.get(graph.id())) {
                Some(asset) if asset.extension.facet_shader.is_some() => Some(graph.0.clone()),
                // Something one sees through: Facet does not draw it.
                Some(_) => continue,
                None => {
                    whole = false;
                    continue;
                }
            },
            (Some(source), None) => {
                let status = world.get_resource::<GraphMaterials>().and_then(|graphs| graphs.status(&source.material));
                match status.map(|status| &status.state) {
                    // It has the material of what is broken, as from near.
                    Some(MaterialState::Failed) => None,
                    state => {
                        whole = false;
                        comes |= matches!(state, Some(MaterialState::Pending));
                        continue;
                    }
                }
            }
        };
        let Some(material) = part.get::<MeshMaterial3d<StandardMaterial>>().map(|material| material.0.clone()).or_else(|| graph.as_ref().map(|_| Handle::default())) else {
            whole = false;
            continue;
        };
        if graph.is_none() {
            match standard.and_then(|materials| materials.get(&material)) {
                Some(material) if !matches!(material.alpha_mode, AlphaMode::Opaque | AlphaMode::Mask(_)) => continue,
                Some(_) => {}
                None => {
                    whole = false;
                    continue;
                }
            }
        }
        let (asset, index) = match (drawn, mesh) {
            (Some(drawn), _) => (drawn.asset.clone(), drawn.mesh),
            (None, Some(mesh)) if facet.will_replace(&mesh.0) && !part.contains::<StaysMesh>() => {
                (whole, comes) = (false, true);
                continue;
            }
            (None, Some(mesh)) => match made.get(&entity) {
                Some(Made::Done(Some(asset))) => (asset.clone(), 0),
                Some(Made::Done(None)) => continue,
                Some(Made::Now(_)) => {
                    (whole, comes) = (false, true);
                    continue;
                }
                None => {
                    whole = false;
                    if let Some(mesh) = meshes.and_then(|meshes| meshes.get(&mesh.0)).cloned() {
                        let solid = standard.and_then(|materials| materials.get(&material)).is_some_and(|material| !material.double_sided);
                        made.insert(entity, Made::Now(AsyncComputeTaskPool::get().spawn(async move { FacetAsset::from_mesh(&mesh, solid) })));
                    }
                    continue;
                }
            },
            (None, None) => continue,
        };
        let Some(data) = assets.get(&asset).and_then(|asset| asset.meshes.get(index as usize)) else {
            whole = false;
            continue;
        };
        let local = part.get::<GlobalTransform>().map(GlobalTransform::affine).unwrap_or_default();
        let reach = Vec3::from(data.aabb_min).abs().max(Vec3::from(data.aabb_max).abs()).length();
        let edited = part.contains::<GraphMaterial>().then_some(entity);
        pieces.push(Piece { local, asset, mesh: index, material, graph, edited, radius: reach });
    }
    Look { pieces, whole, comes }
}

fn longest(at: &Affine3A) -> f32 {
    at.matrix3.x_axis.length().max(at.matrix3.y_axis.length()).max(at.matrix3.z_axis.length())
}

/// Some copies, what is hidden of them, and what they are for who asks.
pub(crate) type Copies<'a, T> = (Entity, &'a [Range<u32>], T);

/// The copy that a ray meets first among those of some lists: what its list is, its place there
/// and how far it is.
pub(crate) fn hit<T: Copy>(world: &World, ray: Ray3d, lists: &[Copies<T>]) -> Option<(T, usize, f32)> {
    let assets = world.get_resource::<Assets<FacetAsset>>()?;
    let copies = lists.iter().filter_map(|(entity, hidden, what)| {
        let copies = world.get::<FacetInstances>(*entity)?;
        let mesh = assets.get(&copies.asset)?.meshes.get(copies.mesh as usize)?;
        let shown = copies.instances.iter().enumerate().map(move |(place, copy)| ((*what, place), copy.world_from_local, &**mesh));
        Some((shown, *hidden))
    });
    let is_shown = |hidden: &[Range<u32>], place: usize| !hidden.iter().any(|range| range.contains(&(place as u32)));
    let shown = copies.flat_map(|(shown, hidden)| shown.filter(move |((_, place), ..)| is_shown(hidden, *place)));
    first(ray, shown, |_| true).map(|((what, place), distance)| (what, place, distance))
}

/// The mesh with virtual geometry, on an entity of its own, that a ray meets first among those
/// that `counts` accepts, and how far it is. Bevy's own ray does not find them: they have no `Mesh`.
pub(crate) fn hit_mesh(world: &World, ray: Ray3d, counts: impl Fn(Entity) -> bool) -> Option<(Entity, f32)> {
    let assets = world.get_resource::<Assets<FacetAsset>>()?;
    let mut meshes = world.try_query::<(Entity, &FacetMesh3d, &GlobalTransform, &InheritedVisibility)>()?;
    let shown = meshes.iter(world).filter(|(.., visible)| visible.get()).filter_map(|(entity, mesh, at, _)| {
        let mesh = assets.get(&mesh.asset)?.meshes.get(mesh.mesh as usize)?;
        Some((entity, at.affine(), &**mesh))
    });
    first(ray, shown, |entity| counts(*entity))
}

/// Of some meshes, each with where it stands, the one that a ray meets first and how far it is.
/// `counts` is asked only for those near the ray.
fn first<'a, T>(ray: Ray3d, meshes: impl Iterator<Item = (T, Affine3A, &'a MeshData)>, counts: impl Fn(&T) -> bool) -> Option<(T, f32)> {
    let mut met = Vec::new();
    for (what, at, mesh) in meshes {
        let (low, high) = (Vec3::from(mesh.aabb_min), Vec3::from(mesh.aabb_max));
        // The sphere around it before the box, which wants the inverse.
        let middle = at.transform_point3((low + high) / 2.0) - ray.origin;
        let along = middle.dot(*ray.direction);
        let reach = low.distance(high) / 2.0 * longest(&at);
        if along < -reach || middle.length_squared() - along * along > reach * reach || !counts(&what) {
            continue;
        }
        let local = at.inverse();
        let (origin, direction) = (local.transform_point3(ray.origin), local.transform_vector3(*ray.direction));
        if let Some(distance) = enters(origin, direction, low, high) {
            met.push((distance, what, origin, direction, mesh));
        }
    }
    met.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut nearest: Option<(T, f32)> = None;
    for (enters, what, origin, direction, mesh) in met {
        if nearest.as_ref().is_some_and(|(_, distance)| *distance <= enters) {
            break;
        }
        let corner = |index: u32| Vec3::from(mesh.fallback.positions[index as usize]);
        let hit = mesh.fallback.indices.chunks_exact(3).filter_map(|t| crosses(origin, direction, [corner(t[0]), corner(t[1]), corner(t[2])])).fold(f32::INFINITY, f32::min);
        if hit.is_finite() && nearest.as_ref().is_none_or(|(_, distance)| hit < *distance) {
            nearest = Some((what, hit));
        }
    }
    nearest
}

/// How many times `direction` from `origin` a line enters a box: 0 from inside.
pub(crate) fn enters(origin: Vec3, direction: Vec3, low: Vec3, high: Vec3) -> Option<f32> {
    let (a, b) = ((low - origin) / direction, (high - origin) / direction);
    // Along a side the division gives no number, and that side does not count.
    let pick = |a: f32, b: f32, or: f32, best: fn(f32, f32) -> f32| if a.is_nan() || b.is_nan() { or } else { best(a, b) };
    let near = (0..3).map(|axis| pick(a[axis], b[axis], f32::NEG_INFINITY, f32::min)).fold(0.0, f32::max);
    let far = (0..3).map(|axis| pick(a[axis], b[axis], f32::INFINITY, f32::max)).fold(f32::INFINITY, f32::min);
    (near <= far).then_some(near)
}

/// How many times `direction` from `origin` a line crosses a triangle, from either side.
fn crosses(origin: Vec3, direction: Vec3, [a, b, c]: [Vec3; 3]) -> Option<f32> {
    let (ab, ac) = (b - a, c - a);
    let across = direction.cross(ac);
    let volume = ab.dot(across);
    if volume.abs() < 1e-12 {
        return None;
    }
    let from = origin - a;
    let u = from.dot(across) / volume;
    let around = from.cross(ab);
    let v = direction.dot(around) / volume;
    let at = ac.dot(around) / volume;
    (u >= 0.0 && v >= 0.0 && u + v <= 1.0 && at > 0.0).then_some(at)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_meets_a_box_and_a_triangle() {
        let (low, high) = (Vec3::new(1.0, -1.0, -1.0), Vec3::new(3.0, 1.0, 1.0));
        assert_eq!(enters(Vec3::ZERO, Vec3::X, low, high), Some(1.0));
        assert_eq!(enters(Vec3::X * 2.0, Vec3::X, low, high), Some(0.0), "from inside");
        assert_eq!(enters(Vec3::X * 5.0, Vec3::X, low, high), None, "behind");
        assert_eq!(enters(Vec3::Y * 1.5, Vec3::X, low, high), None);
        assert_eq!(enters(Vec3::Y, Vec3::X, low, high), Some(1.0), "along a side");
        let triangle = [Vec3::new(2.0, -1.0, -1.0), Vec3::new(2.0, 3.0, -1.0), Vec3::new(2.0, -1.0, 3.0)];
        assert_eq!(crosses(Vec3::ZERO, Vec3::X * 2.0, triangle), Some(1.0));
        assert_eq!(crosses(Vec3::new(4.0, 0.0, 0.0), Vec3::NEG_X, triangle), Some(2.0), "from behind");
        assert_eq!(crosses(Vec3::new(0.0, 2.0, 2.0), Vec3::X, triangle), None);
    }

    #[test]
    fn a_material_that_somebody_edits_is_another() {
        let mut world = World::new();
        let mut materials = Assets::<StandardMaterial>::default();
        let [one, other] = [0.1, 0.9].map(|roughness| materials.add(StandardMaterial { perceptual_roughness: roughness, ..default() }));
        let part = world.spawn(MeshMaterial3d(one.clone())).id();
        let piece = |edited| Piece { local: Affine3A::IDENTITY, asset: Handle::default(), mesh: 0, material: one.clone(), graph: None, edited, radius: 1.0 };
        let (edited, plain) = (piece(Some(part)), piece(None));
        assert!(!edited.is_another(&world));
        // While the new one is made there is none.
        world.entity_mut(part).remove::<MeshMaterial3d<StandardMaterial>>();
        assert!(!edited.is_another(&world));
        world.entity_mut(part).insert(MeshMaterial3d(other));
        assert!(edited.is_another(&world) && !plain.is_another(&world));
        world.despawn(part);
        assert!(!edited.is_another(&world));
    }

    #[test]
    fn a_ray_finds_what_has_no_mesh() {
        let mut world = World::new();
        let mut assets = Assets::<FacetAsset>::default();
        let asset = assets.add(FacetAsset::from_mesh(&Sphere::new(1.0).mesh().uv(32, 18).into(), true).unwrap());
        world.insert_resource(assets);
        let mut ball = |x: f32, size: f32, shown: InheritedVisibility| {
            let place = GlobalTransform::from(Transform::from_xyz(x, 0.0, 0.0).with_scale(Vec3::splat(size)));
            world.spawn((FacetMesh3d { asset: asset.clone(), mesh: 0 }, place, shown)).id()
        };
        let hidden = ball(10.0, 1.0, InheritedVisibility::HIDDEN);
        let (near, far) = (ball(20.0, 2.0, InheritedVisibility::VISIBLE), ball(30.0, 1.0, InheritedVisibility::VISIBLE));
        let ray = Ray3d::new(Vec3::new(0.0, 0.1, 0.1), Dir3::X);
        let (found, distance) = hit_mesh(&world, ray, |_| true).unwrap();
        assert!(found == near && (distance - 18.0).abs() < 1.0, "{found} at {distance}, not {hidden}");
        assert_eq!(hit_mesh(&world, ray, |entity| entity != near).map(|(entity, _)| entity), Some(far));
        assert_eq!(hit_mesh(&world, Ray3d::new(Vec3::Z * 1.5, Dir3::X), |entity| entity != near), None, "over them");
    }
}
