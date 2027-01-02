//! The objects of the scene that Patina lights, followed as they change: each one keeps the
//! same place in the list for as long as it is there, and a place says when it changed. Whoever
//! keeps something made from the list (the surface cache, the buffers on the graphics card) does
//! again only that, whatever the size of the level.

use std::sync::Arc;

use bevy::asset::AssetId;
use bevy::camera::visibility::InheritedVisibility;
use bevy::ecs::entity::{EntityHashMap, EntityHashSet};
use bevy::ecs::message::MessageCursor;
use bevy::ecs::system::SystemParam;
use bevy::mesh::skinning::SkinnedMesh;
use bevy::platform::collections::{HashMap, HashSet};
use bevy::prelude::*;
use bevy::render::RenderApp;
use bevy::render::extract_resource::ExtractResource;

use super::facet_fallback::FacetFallbackMeshes;
use super::sdf::{MeshData, MeshOf, MeshOfItem, MeshSdfLibrary, SceneMaterials, lit_mesh, meshes_in_use};
use super::sdf_fit;
use super::settings::Patina;
use super::surface_cache::PatinaCardProxy;
use crate::facet::FacetMesh3d;
use crate::material_graph::GraphMaterialAsset;
use crate::material_graph::tessellation::TessellatedMesh;
use crate::materials::CustomMaterial;
use crate::settings::RenderInternal;
use crate::water::WaterMaterial;

/// The instances with a distance field, for the render world too: what is big is shared, not copied.
#[derive(Resource, Default, Clone, ExtractResource)]
#[extract_app(RenderApp)]
pub struct SdfSceneSnapshot {
    /// The ready meshes the scene uses (shared, no copy of the data): the
    /// atlas keeps these and lets the others go, so the meshes of a level left
    /// behind do not fill it.
    pub meshes: Arc<Vec<(AssetId<Mesh>, Arc<MeshData>)>>,
    /// Changes when [`Self::meshes`] changes.
    pub library_revision: u64,
    pub places: Places,
    /// Changes when some place changes; a place has the revision of its last change.
    pub revision: u64,
    /// At least one camera uses Patina.
    pub active: bool,
    /// The size of the atlas, in layers of 64 × 64 bricks.
    pub atlas_layers: u32,
}

/// A place of the list, that of the same entity until it goes away.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Place {
    pub instance: Option<SdfInstance>,
    /// The revision in which it changed.
    pub changed: u64,
}

/// The places, shared in parts: what moves copies those next to it, not the tens of thousands of
/// a town.
#[derive(Clone, Debug, Default)]
pub struct Places(Vec<Arc<Vec<Place>>>);

/// Places in a part.
const PART: usize = 256;

impl Places {
    pub fn len(&self) -> usize {
        self.0.last().map_or(0, |last| (self.0.len() - 1) * PART + last.len())
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn get(&self, index: usize) -> Option<&Place> {
        self.0.get(index / PART)?.get(index % PART)
    }

    pub fn iter(&self) -> impl Iterator<Item = &Place> {
        self.0.iter().flat_map(|part| part.iter())
    }

    fn push(&mut self, place: Place) {
        match self.0.last_mut().filter(|last| last.len() < PART) {
            Some(last) => Arc::make_mut(last).push(place),
            None => self.0.push(Arc::new(vec![place])),
        }
    }

    fn set(&mut self, index: usize, place: Place) {
        Arc::make_mut(&mut self.0[index / PART])[index % PART] = place;
    }
}

impl std::ops::Index<usize> for Places {
    type Output = Place;

    fn index(&self, index: usize) -> &Place {
        &self.0[index / PART][index % PART]
    }
}

impl FromIterator<Place> for Places {
    fn from_iter<I: IntoIterator<Item = Place>>(places: I) -> Self {
        let mut all = Self::default();
        places.into_iter().for_each(|place| all.push(place));
        all
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SdfInstance {
    pub entity: Entity,
    pub mesh: AssetId<Mesh>,
    pub world_from_local: Mat4,
}

impl SdfSceneSnapshot {
    pub fn instances(&self) -> impl Iterator<Item = &SdfInstance> {
        self.places.iter().filter_map(|place| place.instance.as_ref())
    }

    /// The places that changed after `revision`, with their number.
    pub fn changed_since(&self, revision: u64) -> impl Iterator<Item = (usize, Option<&SdfInstance>)> {
        let places = (revision != self.revision).then_some(&self.places);
        places.into_iter().flat_map(Places::iter).enumerate().filter(move |(_, place)| place.changed > revision).map(|(index, place)| (index, place.instance.as_ref()))
    }
}

/// What is known of an entity that has a mesh with a distance field.
struct Known {
    /// Counted in [`Follower::users`].
    mesh: AssetId<Mesh>,
    /// None while it is hidden.
    place: Option<u32>,
}

/// What [`follow`] keeps from one frame to the next.
#[derive(Default)]
pub(super) struct Follower {
    known: EntityHashMap<Known>,
    free: Vec<u32>,
    /// The meshes in use and by how many entities, hidden ones included: one shown again does
    /// not load its mesh again.
    users: HashMap<AssetId<Mesh>, u32>,
    users_changed: bool,
    /// The revisions of the library and of the coarse meshes of Facet when everything was looked at.
    seen: Option<(u64, u64)>,
}

impl Follower {
    fn leave(&mut self, mesh: AssetId<Mesh>) {
        if let Some(users) = self.users.get_mut(&mesh) {
            *users -= 1;
            if *users == 0 {
                self.users.remove(&mesh);
                self.users_changed = true;
            }
        }
    }

    /// Writes what `entity` is now: its mesh, if it has one with a field, and where it is, if
    /// it is seen. `places` is copied only if something changes.
    fn set(&mut self, snapshot: &mut SdfSceneSnapshot, revision: u64, entity: Entity, now: Option<(AssetId<Mesh>, Option<Mat4>)>) {
        let before = self.known.get(&entity).map(|known| (known.mesh, known.place));
        let mesh = now.map(|(mesh, _)| mesh);
        if before.map(|(mesh, _)| mesh) != mesh {
            if let Some(mesh) = mesh {
                let users = self.users.entry(mesh).or_insert(0);
                self.users_changed |= *users == 0;
                *users += 1;
            }
            if let Some((mesh, _)) = before {
                self.leave(mesh);
            }
        }
        let instance = now.and_then(|(mesh, world_from_local)| Some(SdfInstance { entity, mesh, world_from_local: world_from_local? }));
        let mut place = before.and_then(|(_, place)| place);
        if instance.is_some() || place.is_some() {
            let write = |snapshot: &mut SdfSceneSnapshot, place: u32| {
                if snapshot.places[place as usize].instance != instance {
                    snapshot.places.set(place as usize, Place { instance, changed: revision });
                    snapshot.revision = revision;
                }
            };
            match (place, instance) {
                (Some(at), Some(_)) => write(snapshot, at),
                (Some(at), None) => {
                    write(snapshot, at);
                    self.free.push(at);
                    place = None;
                }
                (None, _) => {
                    let at = self.free.pop().unwrap_or_else(|| {
                        snapshot.places.push(Place::default());
                        snapshot.places.len() as u32 - 1
                    });
                    write(snapshot, at);
                    place = Some(at);
                }
            }
        }
        match mesh {
            Some(mesh) => {
                self.known.insert(entity, Known { mesh, place });
            }
            None => {
                self.known.remove(&entity);
            }
        }
    }
}

/// A mesh with a skin is not in Patina's scene, whose meshes keep the shape they were modelled
/// with: a character would be there in its pose at rest, arms wide, and where its node is,
/// which is not where its joints have taken it. Its surface would light itself from inside that
/// shape. The shadow of a character comes from capsules on its bones (`body_shadows.rs`).
///
/// One with morph targets and no skin stays: it is where its node says, and its shape at rest
/// is close to what is seen of it.
pub(super) type KeepsItsShape = Without<SkinnedMesh>;

type IsScene = (
    Or<(With<Mesh3d>, With<FacetMesh3d>)>,
    KeepsItsShape,
    // The internal meshes of the renderer (material preview, card proxies) are not scene.
    Without<RenderInternal>,
    Without<PatinaCardProxy>,
);

type HasChanged = Or<(
    Changed<GlobalTransform>,
    Changed<InheritedVisibility>,
    Changed<Mesh3d>,
    Changed<TessellatedMesh>,
    Changed<FacetMesh3d>,
    Changed<MeshMaterial3d<StandardMaterial>>,
    Changed<MeshMaterial3d<CustomMaterial>>,
    Changed<MeshMaterial3d<GraphMaterialAsset>>,
    Added<MeshMaterial3d<WaterMaterial>>,
)>;

/// The components that can be taken off an entity that stays, or given to it, and make it
/// another thing.
#[derive(SystemParam)]
pub(super) struct Lost<'w, 's> {
    has_skin: Query<'w, 's, Entity, Added<SkinnedMesh>>,
    skin: RemovedComponents<'w, 's, SkinnedMesh>,
    mesh: RemovedComponents<'w, 's, Mesh3d>,
    tessellated: RemovedComponents<'w, 's, TessellatedMesh>,
    facet: RemovedComponents<'w, 's, FacetMesh3d>,
    standard: RemovedComponents<'w, 's, MeshMaterial3d<StandardMaterial>>,
    custom: RemovedComponents<'w, 's, MeshMaterial3d<CustomMaterial>>,
    graph: RemovedComponents<'w, 's, MeshMaterial3d<GraphMaterialAsset>>,
}

impl Lost<'_, '_> {
    fn read(&mut self, out: &mut EntityHashSet) {
        out.extend(&self.has_skin);
        out.extend(self.skin.read());
        out.extend(self.mesh.read());
        out.extend(self.tessellated.read());
        out.extend(self.facet.read());
        out.extend(self.standard.read());
        out.extend(self.custom.read());
        out.extend(self.graph.read());
    }
}

/// The events of the materials of a kind, in a world that may not have it.
#[derive(SystemParam)]
struct Events<'w, 's, M: Material> {
    messages: Option<Res<'w, Messages<AssetEvent<M>>>>,
    cursor: Local<'s, MessageCursor<AssetEvent<M>>>,
}

/// The materials that were edited: one may have become a glass, that is not in the scene.
#[derive(SystemParam)]
pub(super) struct Edited<'w, 's> {
    standard: Events<'w, 's, StandardMaterial>,
    custom: Events<'w, 's, CustomMaterial>,
    graph: Events<'w, 's, GraphMaterialAsset>,
    of_standard: Query<'w, 's, (Entity, &'static MeshMaterial3d<StandardMaterial>)>,
    of_custom: Query<'w, 's, (Entity, &'static MeshMaterial3d<CustomMaterial>)>,
    of_graph: Query<'w, 's, (Entity, &'static MeshMaterial3d<GraphMaterialAsset>)>,
}

impl Edited<'_, '_> {
    fn read(&mut self, out: &mut EntityHashSet) {
        users_of(&mut self.standard, &self.of_standard, out);
        users_of(&mut self.custom, &self.of_custom, out);
        users_of(&mut self.graph, &self.of_graph, out);
    }
}

fn users_of<M: Material>(
    events: &mut Events<M>,
    users: &Query<(Entity, &'static MeshMaterial3d<M>)>,
    out: &mut EntityHashSet,
) {
    let Some(messages) = &events.messages else { return };
    let edited: HashSet<AssetId<M>> = events
        .cursor
        .read(messages)
        .filter_map(|event| match event {
            AssetEvent::Added { id } | AssetEvent::Modified { id } => Some(*id),
            _ => None,
        })
        .collect();
    if !edited.is_empty() {
        out.extend(users.iter().filter(|(_, material)| edited.contains(&material.id())).map(|(entity, _)| entity));
    }
}

#[allow(clippy::type_complexity, clippy::too_many_arguments)]
pub(super) fn follow(
    library: Res<MeshSdfLibrary>,
    fallbacks: Res<FacetFallbackMeshes>,
    mut snapshot: ResMut<SdfSceneSnapshot>,
    cameras: Query<(), With<Patina>>,
    instances: Query<(Entity, MeshOf, Option<&FacetMesh3d>, &GlobalTransform, &InheritedVisibility), IsScene>,
    changed: Query<Entity, (IsScene, HasChanged)>,
    mut lost: Lost,
    mut edited: Edited,
    scene_materials: SceneMaterials,
    scalability: Option<Res<crate::scalability::RenderScalability>>,
    mut follower: Local<Follower>,
) {
    let (active, layers) = (!cameras.is_empty(), sdf_fit::capacity(scalability.as_deref()).1);
    if (snapshot.active, snapshot.atlas_layers) != (active, layers) {
        (snapshot.active, snapshot.atlas_layers) = (active, layers);
    }
    let mut again = EntityHashSet::default();
    lost.read(&mut again);
    edited.read(&mut again);
    if !active {
        // Nobody looks: when a camera comes back everything is looked at again.
        follower.seen = None;
        return;
    }
    let seen = Some((library.revision, fallbacks.revision));
    let library_changed = follower.seen.map(|seen| seen.0) != Some(library.revision);
    if follower.seen != seen {
        follower.seen = seen;
        again.extend(follower.known.keys().copied());
        again.extend(instances.iter().map(|(entity, ..)| entity));
    } else {
        again.extend(&changed);
    }

    // Only what is different marks the resource as changed.
    let out = snapshot.bypass_change_detection();
    let (before, library_before) = (out.revision, out.library_revision);
    let revision = before + 1;
    for entity in again {
        let now = instances.get(entity).ok().and_then(|(_, mesh3d, facet, transform, visibility)| {
            let mesh = mesh_of(mesh3d, facet, &fallbacks)?;
            let field = library.get(mesh).is_some() && !scene_materials.is_translucent(entity);
            field.then(|| (mesh, visibility.get().then(|| transform.to_matrix())))
        });
        if now.is_some() || follower.known.contains_key(&entity) {
            follower.set(out, revision, entity, now);
        }
    }
    if std::mem::take(&mut follower.users_changed) || library_changed {
        out.meshes = Arc::new(meshes_in_use(&library, &follower.users.keys().copied().collect()));
        out.library_revision += 1;
    }
    if (out.revision, out.library_revision) != (before, library_before) {
        snapshot.set_changed();
    }
}

fn mesh_of(mesh3d: MeshOfItem, facet: Option<&FacetMesh3d>, fallbacks: &FacetFallbackMeshes) -> Option<AssetId<Mesh>> {
    lit_mesh(mesh3d).map(|mesh| mesh.id()).or_else(|| facet.and_then(|facet| fallbacks.mesh_id(facet.asset.id(), facet.mesh)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mesh(id: u128) -> AssetId<Mesh> {
        AssetId::from(bevy::asset::uuid::Uuid::from_u128(id))
    }

    #[test]
    fn systems_have_no_access_conflicts() {
        IntoSystem::into_system(follow).initialize(&mut World::new());
    }

    #[test]
    fn an_entity_keeps_its_place_and_only_what_changes_is_marked() {
        let (mut follower, mut snapshot) = (Follower::default(), SdfSceneSnapshot::default());
        let [a, b, c] = [1, 2, 3].map(|index| Entity::from_raw_u32(index).unwrap());
        let at = |x: f32| Some(Mat4::from_translation(Vec3::X * x));
        follower.set(&mut snapshot, 1, a, Some((mesh(1), at(0.0))));
        follower.set(&mut snapshot, 1, b, Some((mesh(1), at(1.0))));
        assert_eq!((snapshot.revision, snapshot.changed_since(0).count()), (1, 2));
        // Nothing is different: not even the list is copied.
        let list = snapshot.places.clone();
        follower.set(&mut snapshot, 2, a, Some((mesh(1), at(0.0))));
        assert!(snapshot.revision == 1 && Arc::ptr_eq(&list.0[0], &snapshot.places.0[0]));
        follower.set(&mut snapshot, 3, b, Some((mesh(1), at(2.0))));
        assert_eq!(snapshot.changed_since(1).map(|(place, instance)| (place, instance.unwrap().entity)).collect::<Vec<_>>(), [(1, b)]);
        // Hidden: its mesh stays in use, its place goes to the next one.
        follower.set(&mut snapshot, 4, a, Some((mesh(1), None)));
        assert_eq!(snapshot.changed_since(3).collect::<Vec<_>>(), [(0, None)]);
        follower.set(&mut snapshot, 5, c, Some((mesh(2), at(5.0))));
        assert_eq!(snapshot.places[0].instance.unwrap().entity, c);
        assert_eq!(follower.users[&mesh(1)], 2);
        follower.set(&mut snapshot, 6, a, None);
        follower.set(&mut snapshot, 6, b, None);
        assert!(!follower.users.contains_key(&mesh(1)) && follower.users_changed);
        assert_eq!(snapshot.instances().count(), 1);
    }

    #[test]
    fn one_that_moves_does_not_copy_the_others() {
        let place = |id: u32| Place { instance: Some(SdfInstance { entity: Entity::from_raw_u32(id).unwrap(), mesh: mesh(1), world_from_local: Mat4::IDENTITY }), changed: 1 };
        let mut places: Places = (1..=1000).map(place).collect();
        assert_eq!((places.len(), places.iter().count(), Places::default().len()), (1000, 1000, 0));
        assert!((0..1000).all(|index| places[index] == place(index as u32 + 1)));
        let before = places.clone();
        places.set(300, Place::default());
        assert!(places[300] == Place::default() && before[300] == place(301) && places[299] == place(300));
        let same = |part: usize| Arc::ptr_eq(&places.0[part], &before.0[part]);
        assert_eq!([0, 1, 2, 3].map(same), [true, false, true, true]);
    }

    /// The whole system, on what happens to the objects of a game.
    #[test]
    fn the_list_follows_the_scene() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<Mesh>()
            .init_asset::<StandardMaterial>()
            .init_resource::<MeshSdfLibrary>()
            .init_resource::<FacetFallbackMeshes>()
            .init_resource::<SdfSceneSnapshot>()
            .add_systems(PostUpdate, follow);
        let shape = app.world_mut().resource_mut::<Assets<Mesh>>().add(Cuboid::default());
        app.world_mut().resource_mut::<MeshSdfLibrary>().put_ready(shape.id(), Vec::new());
        let stone = app.world_mut().resource_mut::<Assets<StandardMaterial>>().add(StandardMaterial::default());
        let camera = app.world_mut().spawn(Patina::default()).id();
        let body = |x: f32| {
            (Mesh3d(shape.clone()), MeshMaterial3d(stone.clone()), GlobalTransform::from_xyz(x, 0.0, 0.0), InheritedVisibility::VISIBLE)
        };
        let [a, b] = [0.0, 1.0].map(|x| app.world_mut().spawn(body(x)).id());
        let seen = |app: &App| {
            let mut entities: Vec<Entity> = app.world().resource::<SdfSceneSnapshot>().instances().map(|instance| instance.entity).collect();
            entities.sort_unstable_by_key(|entity| entity.index_u32());
            entities
        };
        app.update();
        assert_eq!(seen(&app), [a, b]);
        let revision = |app: &App| app.world().resource::<SdfSceneSnapshot>().revision;
        app.update();
        let still = revision(&app);
        app.update();
        assert_eq!(revision(&app), still, "nothing moves");
        *app.world_mut().get_mut::<GlobalTransform>(b).unwrap() = GlobalTransform::from_xyz(3.0, 0.0, 0.0);
        app.update();
        assert_eq!(app.world().resource::<SdfSceneSnapshot>().changed_since(still).count(), 1);
        // Glass is not in the scene.
        app.world_mut().resource_mut::<Assets<StandardMaterial>>().get_mut(&stone).unwrap().alpha_mode = AlphaMode::Blend;
        app.update();
        app.update();
        assert!(seen(&app).is_empty());
        app.world_mut().resource_mut::<Assets<StandardMaterial>>().get_mut(&stone).unwrap().alpha_mode = AlphaMode::Opaque;
        app.world_mut().despawn(a);
        app.update();
        app.update();
        assert_eq!(seen(&app), [b]);
        app.world_mut().entity_mut(b).remove::<Mesh3d>();
        app.update();
        assert!(seen(&app).is_empty());
        app.world_mut().entity_mut(b).insert(Mesh3d(shape.clone()));
        app.update();
        assert_eq!(seen(&app), [b]);
        // With a skin it has the shape of its joints, not the one of its mesh.
        app.world_mut().entity_mut(b).insert(SkinnedMesh::default());
        app.update();
        assert!(seen(&app).is_empty());
        app.world_mut().entity_mut(b).remove::<SkinnedMesh>();
        app.update();
        assert_eq!(seen(&app), [b]);
        app.world_mut().entity_mut(b).remove::<Mesh3d>();
        app.update();
        // What happens while no camera looks is seen when one comes back.
        app.world_mut().entity_mut(camera).remove::<Patina>();
        app.update();
        app.world_mut().entity_mut(b).insert(Mesh3d(shape.clone()));
        app.update();
        app.update();
        app.update();
        app.world_mut().entity_mut(camera).insert(Patina::default());
        app.update();
        assert_eq!(seen(&app), [b]);
    }
}
