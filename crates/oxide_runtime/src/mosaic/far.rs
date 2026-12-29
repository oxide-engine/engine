//! The world seen from afar: whatever stands in it is drawn, loaded or not.
//!
//! An object that is not loaded has no entity that draws it. What it looks like is known from
//! its text: a model, and where it stands. The copies of each mesh in a square of half a
//! kilometre are one entity with [`FacetInstances`]: a few bytes each on the graphics card, and
//! nothing for the rest of the game; Facet draws them with as few triangles as are enough.
//!
//! When the objects of a cell are there and are drawn by themselves their copies are hidden, and
//! they are back before the objects go away. So nothing appears or disappears at the end of what
//! is loaded, and who goes faster than the world can arrive sees it all the same.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;

use bevy::ecs::system::SystemState;
use bevy::math::Affine3A;
use bevy::mesh::skinning::SkinnedMesh;
use bevy::platform::time::Instant;
use bevy::prelude::*;
use bevy::reflect::PartialReflect;
use bevy::tasks::{AsyncComputeTaskPool, Task, block_on, futures_lite::future};
use oxide_mosaic::{Cell, Object, text};
use oxide_remote::EditorOnly;
use oxide_render::facet::{BulkInstance, FacetAsset, FacetInstances, FacetMesh3d, FacetUse, FarCopies, OnGround};
use oxide_render::material_graph::{GraphMaterial, GraphMaterialAsset, GraphMaterials, MaterialState};

use super::level::Mosaic;
use super::stream::MosaicSettings;
use crate::instances::AssetInstance;
use crate::material::ModelMaterials;
use crate::numbers::LevelObjects;
use crate::primitives::{BaseColor, Shape};
use crate::scene;

/// The copies of a square of this step (8 of the smallest cells wide) are made together; what
/// stands in a larger cell is with those of its own size.
const BLOCK: u8 = 3;
/// What making them takes of a frame.
const BUDGET: Duration = Duration::from_millis(2);
/// A model that is not whole by now is taken as it is, in seconds.
const WAIT: f32 = 20.0;
/// Frames in which nothing of a model changes, before it is taken.
const CALM: u32 = 3;
/// The objects of a cell are drawn by now, whatever became of them, in seconds.
const DRAWN: f32 = 2.0;
/// How many times its own radius away an object is still seen: there it is two pixels wide on a
/// screen of 1440 lines.
const SEEN: f32 = 1200.0;
/// What is smaller throws no shadow from afar, in metres.
const SHADOW: f32 = 0.75;

/// The components that make what an object looks like: those of [`oxide_mosaic::index::LOOK`].
fn is_of_the_look(path: &str) -> bool {
    [AssetInstance::type_path(), Shape::type_path(), ModelMaterials::type_path(), BaseColor::type_path(), GraphMaterial::type_path()].contains(&path)
}

/// What some objects look like.
#[derive(Clone, PartialEq, Eq, Hash)]
enum Look {
    /// The components it comes from, as they are written: one of the words of the index.
    Text(u32),
    /// An object of an actor, by its place among them.
    OfActor(String, usize),
}

/// A mesh with its material, where it is in the object.
struct Piece {
    local: Affine3A,
    asset: Handle<FacetAsset>,
    mesh: u32,
    material: Handle<StandardMaterial>,
    graph: Option<Handle<GraphMaterialAsset>>,
    radius: f32,
}

/// A mesh without virtual geometry of its own gets one.
enum Made {
    Now(Task<Option<FacetAsset>>),
    Done(Option<Handle<FacetAsset>>),
}

enum Model {
    /// A hidden copy, from which its pieces are taken.
    Waiting { copy: Entity, since: f32, made: HashMap<Entity, Made>, calm: (usize, u32) },
    Ready(Arc<[Piece]>),
}

/// A hidden copy of a model.
#[derive(Component)]
struct FarModel;

/// The copies of a mesh in a square of the world.
#[derive(Component)]
struct FarList;

struct Placed {
    cell: Cell,
    number: u64,
    look: usize,
    at: Affine3A,
}

struct List {
    entity: Entity,
    /// The copies of the objects of each cell are one after the other.
    cells: Vec<(Cell, Range<u32>)>,
    /// The object of each copy.
    numbers: Vec<u64>,
    hidden: Vec<Range<u32>>,
}

#[derive(Default)]
struct Block {
    /// What stands in it, until all of its models are ready.
    placed: Option<Vec<Placed>>,
    lists: HashMap<(usize, usize), List>,
}

/// What a large world looks like from afar.
#[derive(Default)]
pub(crate) struct Far {
    /// `None`: not asked yet.
    draws: Option<bool>,
    looks: HashMap<Look, usize>,
    models: Vec<Model>,
    /// The looks of an actor and where they are in it, by its word.
    actors: HashMap<u32, Arc<[(usize, Affine3A)]>>,
    blocks: HashMap<Cell, Block>,
    /// Squares to make, or to make again.
    stale: HashSet<Cell>,
    /// Cells whose objects are drawn by themselves.
    near: HashSet<Cell>,
    /// Since when the objects of a cell are there, and are not drawn yet.
    arrived: HashMap<Cell, f32>,
    /// While playing: objects that are not where the level puts them, or not at all.
    apart: HashSet<u64>,
    /// What is hidden is to be looked at again everywhere.
    unsure: bool,
}

fn block_of(cell: Cell) -> Cell {
    let up = BLOCK.saturating_sub(cell.step);
    Cell { step: cell.step + up, x: cell.x >> up, y: cell.y >> up }
}

impl Far {
    /// What stands in this cell changed.
    pub(crate) fn changed(&mut self, cell: Cell) {
        self.stale.insert(block_of(cell));
    }

    /// Everything is made again: other cells, or models read again.
    pub(crate) fn again(&mut self, cells: impl IntoIterator<Item = Cell>) {
        self.stale.extend(self.blocks.keys().copied());
        self.stale.extend(cells.into_iter().map(block_of));
    }

    /// The game is over: every object is where the level puts it.
    pub(crate) fn all_back(&mut self) {
        self.apart.clear();
        self.unsure = true;
    }

    /// The game changed these objects, and they are not loaded.
    pub(crate) fn set_apart(&mut self, numbers: impl IntoIterator<Item = u64>) {
        self.apart.extend(numbers);
        self.unsure = true;
    }

    /// How many objects are drawn from afar when they are not there.
    pub(crate) fn count(&self) -> usize {
        let lists = self.blocks.values().flat_map(|block| block.lists.values());
        lists.flat_map(|list| list.numbers.iter().copied()).collect::<HashSet<u64>>().len()
    }

    fn look(&mut self, world: &mut World, look: Look, components: impl FnOnce(&mut World) -> Vec<Box<dyn PartialReflect>>) -> usize {
        if let Some(known) = self.looks.get(&look) {
            return *known;
        }
        let components = components(world);
        let copy = world.spawn((Name::new("Far Model"), EditorOnly, FarModel, Transform::default(), Visibility::Hidden)).id();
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
        self.models.push(Model::Waiting { copy, since, made: HashMap::new(), calm: (0, 0) });
        self.looks.insert(look, self.models.len() - 1);
        self.models.len() - 1
    }
}

/// Nothing is left of what was seen from afar.
pub(crate) fn clear(world: &mut World) {
    let ours: Vec<Entity> = world.query_filtered::<Entity, Or<(With<FarList>, With<FarModel>)>>().iter(world).collect();
    for entity in ours {
        if let Ok(entity) = world.get_entity_mut(entity) {
            entity.despawn();
        }
    }
}

/// The models of the level may be others, they were imported again: the copies stay until there
/// are the new ones.
pub(crate) fn models_changed(world: &mut World) {
    let copies: Vec<Entity> = world.query_filtered::<Entity, With<FarModel>>().iter(world).collect();
    let Some(mut mosaic) = world.get_resource_mut::<Mosaic>() else { return };
    let far = &mut mosaic.stream.far;
    far.looks.clear();
    far.actors.clear();
    far.models.clear();
    for block in far.blocks.values_mut() {
        block.placed = None;
    }
    far.again([]);
    for copy in copies {
        world.despawn(copy);
    }
}

pub(crate) fn follow(world: &mut World, mosaic: &mut Mosaic) {
    let mut far = std::mem::take(&mut mosaic.stream.far);
    let draws = *far.draws.get_or_insert_with(|| draws(world)) && world.resource::<MosaicSettings>().far;
    if !draws {
        if !far.blocks.is_empty() || !far.models.is_empty() {
            clear(world);
            far = Far { draws: far.draws, ..default() };
            far.again(mosaic.cells.keys().copied());
        }
        mosaic.stream.far = far;
        return;
    }
    let now = world.resource::<Time<Real>>().elapsed_secs();
    take_models(world, &mut far, now);
    make_blocks(world, mosaic, &mut far);
    follow_cells(world, mosaic, &mut far, now);
    mosaic.stream.far = far;
}

/// Whether Facet draws in this game.
fn draws(world: &mut World) -> bool {
    world.contains_resource::<Assets<FacetAsset>>() && SystemState::<FacetUse>::new(world).get(world).is_ok_and(|facet| facet.is_on())
}

/// The pieces of the models that are ready.
fn take_models(world: &mut World, far: &mut Far, now: f32) {
    if !far.models.iter().any(|model| matches!(model, Model::Waiting { .. })) {
        return;
    }
    let mut facet_use = SystemState::<FacetUse>::new(world);
    for model in &mut far.models {
        let Model::Waiting { copy, since, made, calm } = model else { continue };
        let late = now - *since > WAIT;
        let pieces = {
            let Ok(facet) = facet_use.get(world) else { continue };
            pieces_of(world, &facet, *copy, made)
        };
        // Those made now become assets.
        for made in made.values_mut() {
            if let Made::Now(task) = made
                && let Some(done) = block_on(future::poll_once(task))
            {
                *made = Made::Done(done.map(|asset| world.resource_mut::<Assets<FacetAsset>>().add(asset)));
            }
        }
        let pieces = match pieces {
            Some(pieces) => {
                // What a frame puts on the parts of a model (their materials) comes a little
                // after them.
                *calm = if calm.0 == pieces.len() { (calm.0, calm.1 + 1) } else { (pieces.len(), 0) };
                if (pieces.is_empty() || calm.1 < CALM) && !late {
                    continue;
                }
                pieces
            }
            None if late => Vec::new(),
            None => continue,
        };
        let copy = *copy;
        *model = Model::Ready(pieces.into());
        if let Ok(copy) = world.get_entity_mut(copy) {
            copy.despawn();
        }
    }
}

/// What the copy of a model is made of. `None`: something of it is still on its way.
fn pieces_of(world: &World, facet: &FacetUse, copy: Entity, made: &mut HashMap<Entity, Made>) -> Option<Vec<Piece>> {
    let assets = world.resource::<Assets<FacetAsset>>();
    let meshes = world.get_resource::<Assets<Mesh>>();
    let graphs = world.get_resource::<Assets<GraphMaterialAsset>>();
    let standard = world.get_resource::<Assets<StandardMaterial>>();
    let mut pieces = Vec::new();
    let mut all = vec![copy];
    let mut whole = true;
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
                whole &= status.is_some_and(|status| status.state == MaterialState::Failed);
                continue;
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
            (None, Some(mesh)) if facet.will_replace(&mesh.0) => {
                whole = false;
                continue;
            }
            (None, Some(mesh)) => match made.get(&entity) {
                Some(Made::Done(Some(asset))) => (asset.clone(), 0),
                Some(Made::Done(None)) => continue,
                Some(Made::Now(_)) => {
                    whole = false;
                    continue;
                }
                None => {
                    whole = false;
                    if let Some(mesh) = meshes.and_then(|meshes| meshes.get(&mesh.0)).cloned() {
                        made.insert(entity, Made::Now(AsyncComputeTaskPool::get().spawn(async move { FacetAsset::from_mesh(&mesh) })));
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
        pieces.push(Piece { local, asset, mesh: index, material, graph, radius: reach });
    }
    whole.then_some(pieces)
}

fn longest(at: &Affine3A) -> f32 {
    at.matrix3.x_axis.length().max(at.matrix3.y_axis.length()).max(at.matrix3.z_axis.length())
}

/// The squares that changed, the nearest to somebody first.
fn make_blocks(world: &mut World, mosaic: &mut Mosaic, far: &mut Far) {
    if far.stale.is_empty() {
        return;
    }
    let begun = Instant::now();
    let side = mosaic.settings.cell_size;
    let around: Vec<[f32; 2]> = mosaic.stream.around.iter().map(|around| around.source.at).collect();
    let distance = |block: &Cell| around.iter().map(|at| block.distance(*at, side)).fold(f32::INFINITY, f32::min);
    let mut stale: Vec<Cell> = far.stale.iter().copied().collect();
    stale.sort_by(|a, b| distance(a).total_cmp(&distance(b)).then(a.cmp(b)));
    let mut cells: HashMap<Cell, Vec<Cell>> = HashMap::new();
    for cell in mosaic.cells.keys() {
        let block = block_of(*cell);
        if far.stale.contains(&block) {
            cells.entry(block).or_default().push(*cell);
        }
    }
    let mut first = true;
    for key in stale {
        if !std::mem::take(&mut first) && begun.elapsed() > BUDGET {
            break;
        }
        let mut block = far.blocks.remove(&key).unwrap_or_default();
        let placed = match block.placed.take() {
            Some(placed) => placed,
            None => {
                let mut cells = cells.remove(&key).unwrap_or_default();
                cells.sort();
                cells.into_iter().flat_map(|cell| gather(world, mosaic, far, cell)).collect()
            }
        };
        if placed.iter().all(|placed| matches!(far.models[placed.look], Model::Ready(_))) {
            make(world, far, &mut block, &placed);
            far.stale.remove(&key);
        } else {
            // It is worth more to know what the others need than to wait here.
            block.placed = Some(placed);
        }
        if block.placed.is_some() || !block.lists.is_empty() {
            far.blocks.insert(key, block);
        }
    }
}

/// What stands in a cell and can be seen from afar.
fn gather(world: &mut World, mosaic: &Mosaic, far: &mut Far, cell: Cell) -> Vec<Placed> {
    let mut placed = Vec::new();
    for number in mosaic.objects_of(cell) {
        let index = mosaic.index();
        let Some(object) = index.get(number) else { continue };
        if (object.look.is_none() && object.actor.is_none()) || is_hidden(mosaic, object) {
            continue;
        }
        let place = index.place(object);
        let at = Transform { translation: place.translation.into(), rotation: Quat::from_array(place.rotation).normalize(), scale: place.scale.into() }.compute_affine();
        if let Some(word) = object.actor {
            for (look, local) in looks_of_actor(world, mosaic, far, word).iter() {
                placed.push(Placed { cell, number, look: *look, at: at * *local });
            }
            continue;
        }
        let Some(word) = object.look else { continue };
        let look = far.look(world, Look::Text(word), |world| {
            let (registry, server) = (world.resource::<AppTypeRegistry>().clone(), world.get_resource::<AssetServer>().cloned());
            let scene = scene::deserialize_with(&registry, server, &text::join("{}", [(1, index.word(word))]));
            scene.map(|scene| scene.entities.into_iter().flat_map(|object| object.components).collect()).unwrap_or_default()
        });
        placed.push(Placed { cell, number, look, at });
    }
    placed
}

fn is_hidden(mosaic: &Mosaic, object: &Object) -> bool {
    let mut object = Some(object);
    // A chain that closes on itself does not hang the game.
    for _ in 0..64 {
        let Some(this) = object else { break };
        if let Some(shown) = this.shown {
            return !shown;
        }
        object = this.parent.and_then(|parent| mosaic.index().get(parent));
    }
    false
}

fn looks_of_actor(world: &mut World, mosaic: &Mosaic, far: &mut Far, word: u32) -> Arc<[(usize, Affine3A)]> {
    use crate::actors::definition::{self, find};
    if let Some(known) = far.actors.get(&word) {
        return known.clone();
    }
    let mut looks = Vec::new();
    if let Ok(definition) = definition::get(world, mosaic.index().word(word)) {
        let mut places: HashMap<Entity, (Affine3A, bool)> = HashMap::new();
        for (index, object) in definition.objects.iter().enumerate() {
            let components = definition.components(index);
            let own = find::<Transform>(components).unwrap_or_default().compute_affine();
            let above = object.parent.and_then(|parent| places.get(&parent).copied());
            let (local, shown) = match (above, object.parent) {
                (Some((above, shown)), _) => (above * own, shown),
                // The root stands where the instance does.
                (None, _) => (Affine3A::IDENTITY, true),
            };
            let shown = match find::<Visibility>(components) {
                Some(Visibility::Hidden) => false,
                Some(Visibility::Visible) => true,
                _ => shown,
            };
            places.insert(object.entity, (local, shown));
            let has_a_look = components.iter().any(|component| [AssetInstance::type_path(), Shape::type_path()].contains(&component.reflect_type_path()));
            if has_a_look && shown {
                let of_the_look = || components.iter().filter(|component| is_of_the_look(component.reflect_type_path())).filter_map(|component| component.to_dynamic().ok()).collect();
                looks.push((far.look(world, Look::OfActor(definition.actor.clone(), index), |_| of_the_look()), local));
            }
        }
    }
    let looks: Arc<[(usize, Affine3A)]> = looks.into();
    far.actors.insert(word, looks.clone());
    looks
}

/// The lists of a square; those that were there already change what is in them.
fn make(world: &mut World, far: &Far, block: &mut Block, placed: &[Placed]) {
    #[derive(Default)]
    struct New {
        copies: Vec<BulkInstance>,
        cells: Vec<(Cell, Range<u32>)>,
        numbers: Vec<u64>,
        casts: bool,
    }
    let mut lists: HashMap<(usize, usize), New> = HashMap::new();
    for Placed { cell, number, look, at } in placed {
        let Model::Ready(pieces) = &far.models[*look] else { continue };
        for (index, piece) in pieces.iter().enumerate() {
            let list = lists.entry((*look, index)).or_default();
            let world_from_local = *at * piece.local;
            let radius = piece.radius * longest(&world_from_local);
            let place = list.copies.len() as u32;
            match list.cells.last_mut() {
                Some((last, range)) if last == cell => range.end = place + 1,
                _ => list.cells.push((*cell, place..place + 1)),
            }
            list.copies.push(BulkInstance { world_from_local, draw_distance: radius * SEEN, foot: default() });
            list.numbers.push(*number);
            list.casts |= radius > SHADOW;
        }
    }
    block.lists.retain(|key, list| {
        let stays = lists.contains_key(key);
        if !stays && let Ok(entity) = world.get_entity_mut(list.entity) {
            entity.despawn();
        }
        stays
    });
    for ((look, index), new) in lists {
        let Model::Ready(pieces) = &far.models[look] else { continue };
        let piece = &pieces[index];
        let instances = FacetInstances {
            asset: piece.asset.clone(),
            mesh: piece.mesh,
            material: piece.material.clone(),
            graph_material: piece.graph.clone(),
            instances: Arc::new(new.copies),
            cast_shadows: new.casts,
            wind: 0.0,
            color_variation: 0.0,
            subsurface: 0.0,
            on_ground: OnGround::default(),
        };
        let mut list = List { entity: Entity::PLACEHOLDER, cells: new.cells, numbers: new.numbers, hidden: Vec::new() };
        list.hidden = hidden(&list, far);
        let copies = FarCopies { hidden: list.hidden.clone() };
        let there = block.lists.get(&(look, index)).map(|list| list.entity).filter(|entity| world.get_entity(*entity).is_ok());
        list.entity = there.unwrap_or_else(|| world.spawn((Name::new("Far Objects"), EditorOnly, FarList, Transform::default(), Visibility::default())).id());
        world.entity_mut(list.entity).insert((instances, copies));
        block.lists.insert((look, index), list);
    }
}

/// What is not drawn of a list: the objects that are there, and those that are not where they
/// were any more.
fn hidden(list: &List, far: &Far) -> Vec<Range<u32>> {
    let mut hidden: Vec<Range<u32>> = Vec::new();
    let mut hide = |range: Range<u32>| match hidden.last_mut() {
        Some(last) if last.end == range.start => last.end = range.end,
        _ => hidden.push(range),
    };
    for (cell, range) in &list.cells {
        if far.near.contains(cell) {
            hide(range.clone());
        } else if !far.apart.is_empty() {
            range.clone().filter(|copy| far.apart.contains(&list.numbers[*copy as usize])).for_each(|copy| hide(copy..copy + 1));
        }
    }
    hidden
}

/// The copies of a cell give way to its objects, and take their place again.
fn follow_cells(world: &mut World, mosaic: &Mosaic, far: &mut Far, now: f32) {
    let mut changed: HashSet<Cell> = if std::mem::take(&mut far.unsure) { far.blocks.keys().copied().collect() } else { HashSet::new() };
    let there: Vec<Cell> = mosaic.stream.those_in().collect();
    far.arrived.retain(|cell, _| mosaic.stream.is_in(*cell));
    for cell in there {
        if far.near.contains(&cell) {
            continue;
        }
        let since = *far.arrived.entry(cell).or_insert(now);
        if now - since > DRAWN || is_drawn(world, mosaic, far, cell) {
            far.arrived.remove(&cell);
            far.near.insert(cell);
            changed.insert(block_of(cell));
        }
    }
    let leaving: Vec<Cell> = far.near.iter().filter(|cell| !mosaic.stream.is_in(**cell)).copied().collect();
    let played = !super::stream::is_edited(world);
    for cell in leaving {
        far.near.remove(&cell);
        changed.insert(block_of(cell));
        if played {
            set_apart(world, mosaic, far, cell);
        }
    }
    for key in changed {
        let Some(mut block) = far.blocks.remove(&key) else { continue };
        for list in block.lists.values_mut() {
            let hidden = hidden(list, far);
            if hidden != list.hidden
                && let Ok(mut entity) = world.get_entity_mut(list.entity)
            {
                entity.insert(FarCopies { hidden: hidden.clone() });
                list.hidden = hidden;
            }
        }
        far.blocks.insert(key, block);
    }
}

/// As many meshes are drawn of the objects of a cell as there are copies of them.
fn is_drawn(world: &World, mosaic: &Mosaic, far: &Far, cell: Cell) -> bool {
    let Some(block) = far.blocks.get(&block_of(cell)) else { return true };
    let copies: usize = block.lists.values().filter_map(|list| list.cells.iter().find(|(other, _)| *other == cell)).map(|(_, range)| range.len()).sum();
    if copies == 0 {
        return true;
    }
    let known = world.resource::<LevelObjects>();
    let mut all: Vec<Entity> = mosaic.cells.get(&cell).into_iter().flatten().filter_map(|root| known.entity(*root)).collect();
    let mut drawn = 0;
    while let Some(entity) = all.pop() {
        let Ok(entity) = world.get_entity(entity) else { continue };
        all.extend(entity.get::<Children>().into_iter().flat_map(|children| children.iter()));
        drawn += usize::from(entity.contains::<FacetMesh3d>() || (entity.contains::<Mesh3d>() && !entity.contains::<crate::lods::LowerLod>()));
    }
    drawn >= copies
}

/// The objects of a cell that is about to go away and were changed by the game: what the level
/// says of them is not true any more.
fn set_apart(world: &World, mosaic: &Mosaic, far: &mut Far, cell: Cell) {
    let known = world.resource::<LevelObjects>();
    for number in mosaic.objects_of(cell) {
        let Some(object) = mosaic.index().get(number) else { continue };
        if object.look.is_none() && object.actor.is_none() {
            continue;
        }
        let place = mosaic.index().place(object);
        let is_the_same = known.entity(number).and_then(|entity| world.get_entity(entity).ok()).is_some_and(|entity| {
            let shown = entity.get::<Visibility>() != Some(&Visibility::Hidden);
            shown && entity.get::<GlobalTransform>().is_some_and(|at| at.translation().distance(place.translation.into()) < 0.05)
        });
        if is_the_same {
            far.apart.remove(&number);
        } else {
            far.apart.insert(number);
        }
    }
}

/// The object whose copy a ray meets first, and how far. So in the editor one selects, and
/// loads, what is seen in the distance.
pub(super) fn cast(world: &World, ray: Ray3d) -> Option<(Entity, f32)> {
    let mosaic = world.get_resource::<Mosaic>()?;
    let assets = world.get_resource::<Assets<FacetAsset>>()?;
    let known = world.resource::<LevelObjects>();
    let side = mosaic.settings.cell_size;
    let mut met: Vec<(f32, &FacetInstances, usize, u64)> = Vec::new();
    for (key, block) in &mosaic.stream.far.blocks {
        // Its objects stand in it, and can stick out by a quarter of it.
        let (low, high) = key.bounds(side);
        let out = key.side(side) / 4.0;
        let (low, high) = (Vec3::new(low[0] - out, low[1] - out, -1e6), Vec3::new(high[0] + out, high[1] + out, 1e6));
        if enters(ray.origin, *ray.direction, low, high).is_none() {
            continue;
        }
        for list in block.lists.values() {
            let Some(copies) = world.get::<FacetInstances>(list.entity) else { continue };
            let Some(mesh) = assets.get(&copies.asset).and_then(|asset| asset.meshes.get(copies.mesh as usize)) else { continue };
            let (low, high) = (Vec3::from(mesh.aabb_min), Vec3::from(mesh.aabb_max));
            let (middle, radius) = ((low + high) / 2.0, low.distance(high) / 2.0);
            for (place, copy) in copies.instances.iter().enumerate() {
                let at = copy.world_from_local.transform_point3(middle) - ray.origin;
                let along = at.dot(*ray.direction);
                let reach = radius * longest(&copy.world_from_local);
                if along < -reach || at.length_squared() - along * along > reach * reach || list.hidden.iter().any(|range| range.contains(&(place as u32))) {
                    continue;
                }
                let local = copy.world_from_local.inverse();
                if let Some(distance) = enters(local.transform_point3(ray.origin), local.transform_vector3(*ray.direction), low, high) {
                    met.push((distance, copies, place, list.numbers[place]));
                }
            }
        }
    }
    met.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut nearest: Option<(Entity, f32)> = None;
    for (enters, copies, place, number) in met {
        if nearest.is_some_and(|(_, distance)| distance <= enters) {
            break;
        }
        let Some(mesh) = assets.get(&copies.asset).and_then(|asset| asset.meshes.get(copies.mesh as usize)) else { continue };
        let local = copies.instances[place].world_from_local.inverse();
        let (origin, direction) = (local.transform_point3(ray.origin), local.transform_vector3(*ray.direction));
        let corner = |index: u32| Vec3::from(mesh.fallback.positions[index as usize]);
        let hit = mesh.fallback.indices.chunks_exact(3).filter_map(|t| crosses(origin, direction, [corner(t[0]), corner(t[1]), corner(t[2])])).fold(f32::INFINITY, f32::min);
        if hit.is_finite()
            && nearest.is_none_or(|(_, distance)| hit < distance)
            && let Some(entity) = known.entity(number)
        {
            nearest = Some((entity, hit));
        }
    }
    nearest
}

/// How many times `direction` from `origin` a line enters a box: 0 from inside.
fn enters(origin: Vec3, direction: Vec3, low: Vec3, high: Vec3) -> Option<f32> {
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
    fn the_index_knows_the_types_by_name() {
        use oxide_mosaic::index;
        assert_eq!(index::LOOK, [AssetInstance::type_path(), Shape::type_path(), ModelMaterials::type_path(), BaseColor::type_path(), GraphMaterial::type_path()]);
        assert!(index::LOOK.into_iter().all(is_of_the_look));
        assert_eq!(index::VISIBILITY, Visibility::type_path());
        #[cfg(feature = "gameplay")]
        assert_eq!(index::SAVEABLE, oxide_gameplay::save::Saveable::type_path());
        #[cfg(feature = "physics")]
        assert_eq!([index::COLLIDER, index::BODY], [oxide_physics::Collider::type_path(), oxide_physics::RigidBody::type_path()]);
    }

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
    fn a_cell_is_in_the_square_that_contains_it() {
        let side = 64.0;
        for point in [[0.0, 0.0], [-0.5, 700.0], [1500.0, -3000.0]] {
            for step in 0..6 {
                let cell = Cell::of(point, side * 0.25 * f32::from(1u16 << step), side);
                let (block, (low, high)) = (block_of(cell), cell.bounds(side));
                let (block_low, block_high) = block.bounds(side);
                assert!(block.step >= BLOCK && block.step >= cell.step);
                assert!((0..2).all(|axis| block_low[axis] <= low[axis] && high[axis] <= block_high[axis]), "{cell} in {block}");
            }
        }
    }

    #[test]
    fn what_is_there_is_not_drawn_twice() {
        let cell = |x: i32| Cell { step: 0, x, y: 0 };
        let list = List { entity: Entity::PLACEHOLDER, cells: vec![(cell(0), 0..3), (cell(1), 3..5), (cell(2), 5..9)], numbers: (10..19).collect(), hidden: Vec::new() };
        let mut far = Far::default();
        assert_eq!(hidden(&list, &far), []);
        far.near.extend([cell(0), cell(1)]);
        assert_eq!(hidden(&list, &far), [0..5]);
        far.near.remove(&cell(0));
        far.apart.extend([11, 12, 17]);
        assert_eq!(hidden(&list, &far), [1..5, 7..8]);
    }
}
