//! The files of a large world, and what the game knows of its objects without loading them.
//!
//! The level is one file with what belongs to the whole of it and one for each square of the
//! world with something in it (`levels/city.scn.ron`, `levels/city.tiles/x512_y-256.oxtile`).
//! All of them are read when the level is opened, as text: which objects there are, what they
//! are called and where they stand is known from then on ([`oxide_mosaic::Index`]). What is in
//! the components is read when the object is loaded. A packaged game has all this in a table,
//! and reads the text of what is near from the disk ([`oxide_mosaic::ready`]).
//!
//! The text is also where an object goes back to when it leaves with changes that are not
//! saved yet, and what a save compares: only the files whose text is another one are written.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use bevy::ecs::change_detection::{CheckChangeTicks, Tick};
use bevy::ecs::component::ComponentId;
use bevy::ecs::entity::{EntityHashMap, EntityHashSet};
use bevy::platform::collections::{HashMap, HashSet};
use bevy::prelude::*;
use bevy::world_serialization::DynamicWorld;
use oxide_mosaic::ready::{self, Pieces, Ready};
use oxide_mosaic::text::{self, field};
use oxide_mosaic::{Cell, Changes, Index, Layout, Tile, Whole, grid};
use oxide_protocol::SceneSaved;
use serde::{Deserialize, Serialize};

use super::{Away, LARGE_WORLD, LargeWorld, belongs_to_the_level, stream};
use crate::assets::ProjectAssets;
use crate::numbers::{LevelObject, LevelObjects};
use crate::scene::{self, Stamp};

/// Where the tiles of a level are.
#[derive(Clone)]
pub(crate) enum Tiles {
    Folder(PathBuf),
    /// Of a packaged game.
    Packed(ProjectAssets, String),
}

impl Tiles {
    fn of(world: &World, level: &str) -> Self {
        let folder = grid::tiles_folder(level);
        match world.get_resource::<ProjectAssets>() {
            // The path of a level outside of the Content is whole, and stays as it is.
            Some(assets) => match assets.content_dir() {
                Some(content) => Self::Folder(content.join(folder)),
                None => Self::Packed(assets.clone(), folder),
            },
            None => Self::Folder(folder.into()),
        }
    }

    /// The names of the files, and how each is now.
    fn list(&self) -> std::collections::BTreeMap<String, Option<Stamp>> {
        let mut files: std::collections::BTreeMap<String, Option<Stamp>> = match self {
            Self::Folder(folder) => std::fs::read_dir(folder)
                .map(|entries| entries.flatten().map(|entry| (entry.file_name().to_string_lossy().into_owned(), entry.metadata().ok().map(|file| Stamp::from(&file)))).collect())
                .unwrap_or_default(),
            Self::Packed(assets, folder) => {
                let prefix = format!("{folder}/");
                assets.list(&prefix).into_iter().map(|path| (path[prefix.len()..].to_owned(), None)).collect()
            }
        };
        files.retain(|name, _| name.ends_with(Tile::EXTENSION));
        files
    }

    fn read(&self, name: &str) -> Result<String, String> {
        match self {
            Self::Folder(folder) => std::fs::read_to_string(folder.join(name)).map_err(|err| format!("{}: {err}", folder.join(name).display())),
            Self::Packed(assets, folder) => assets
                .read(&format!("{folder}/{name}"))
                .map_err(|err| format!("{err:#}"))
                .and_then(|bytes| String::from_utf8(bytes).map_err(|err| format!("{folder}/{name}: {err}"))),
        }
    }
}

/// The file of a level that is ready to be played, in a packaged game.
#[derive(Clone)]
struct Packed {
    assets: ProjectAssets,
    file: Arc<str>,
    pieces: Pieces,
}

impl Packed {
    /// `None`: the game is packaged with the files of the level as they are.
    fn open(tiles: &Tiles, level: &str) -> Result<Option<(Self, Ready)>, String> {
        let file = ready::file_of(level);
        let Tiles::Packed(assets, _) = tiles else { return Ok(None) };
        if !assets.contains(&file) {
            return Ok(None);
        }
        let read = |len: u64| assets.read_range(&file, 0, len).map_err(|err| format!("{file}: {err}"));
        let end = ready::table_end(&read(ready::HEAD as u64)?).map_err(|err| format!("{file}: {err}"))?;
        let opened = ready::open(&read(end)?).map_err(|err| format!("{file}: {err}"))?;
        let packed = Self { assets: assets.clone(), file: file.as_str().into(), pieces: opened.pieces.clone() };
        Ok(Some((packed, opened)))
    }

    fn read(&self, piece: u32) -> Result<String, String> {
        let place = self.pieces.place(piece).ok_or_else(|| format!("{}: there is no piece {piece}", self.file))?;
        let bytes = self.assets.read_range(&self.file, place.start, place.end - place.start).map_err(|err| format!("{}: {err}", self.file))?;
        self.pieces.text(piece, &bytes).map_err(|err| format!("{}: {err}", self.file))
    }
}

/// The text of some objects. In a packaged game it is still to be read: on any thread.
pub(crate) struct TextOf {
    here: Vec<(u64, String)>,
    /// By piece: the objects, and where each is in it.
    there: std::collections::BTreeMap<u32, Vec<(u64, std::ops::Range<u32>)>>,
    packed: Option<Packed>,
}

impl TextOf {
    /// As the text of a level.
    pub(crate) fn get(self) -> Result<String, String> {
        let mut bodies = self.here;
        for (piece, objects) in self.there {
            let text = self.packed.as_ref().ok_or("the level is not packaged")?.read(piece)?;
            for (number, range) in objects {
                let body = text.get(range.start as usize..range.end as usize).ok_or("a piece is of another level")?;
                bodies.push((number, body.to_owned()));
            }
        }
        Ok(text::join("{}", bodies.iter().map(|(number, body)| (*number, body.as_str()))))
    }
}

/// When an object was last the same as its text.
#[derive(Clone, Copy, Debug)]
struct Clean {
    at: Tick,
    /// Which components it had, of those that are written.
    kind: u64,
}

/// A file as it was last read or written.
#[derive(Clone)]
struct OnDisk {
    text: Arc<str>,
    /// `None`: it is not known whether it is still so.
    stamp: Option<Stamp>,
}

/// The large world that is open.
#[derive(Resource)]
pub struct Mosaic {
    pub(crate) level: String,
    pub(crate) settings: LargeWorld,
    pub(crate) index: Index,
    disk: HashMap<Option<Tile>, OnDisk>,
    /// In a packaged game: where the text of the objects is.
    packed: Option<Packed>,
    /// Files beside the level that go with the next save: what was in them is written elsewhere,
    /// or is not in the level any more.
    odd: Vec<String>,
    tile_size: f32,
    /// Every object is in the file of the place it stands in. Of a level that has just been
    /// opened it is not known: it may have been in one file, or changed by hand.
    laid_out: bool,
    /// How far from its origin a model goes, in metres along the ground.
    radii: HashMap<String, f32>,
    actors: HashMap<String, KnownActor>,
    /// The hierarchies that stand in each cell, by the number of their first object.
    pub(crate) cells: HashMap<Cell, Vec<u64>>,
    pub(crate) cell_of: HashMap<u64, Cell>,
    /// The hierarchies that play took to another cell, and the one they were placed in.
    pub(crate) moved: HashMap<u64, Cell>,
    clean: HashMap<u64, Clean>,
    /// The objects that were loaded at least once: the editor may name them.
    seen: HashSet<u64>,
    pub(crate) stream: stream::Stream,
    /// What is known of the objects changed, for who shows a list of them.
    pub(crate) revision: u64,
}

impl Mosaic {
    /// Every object of the level, loaded or not.
    pub fn index(&self) -> &Index {
        &self.index
    }

    /// What makes a hierarchy belong to the whole level, if something does.
    pub(crate) fn whole_because(&self, root: u64) -> Option<(u64, &str)> {
        self.index.whole_because(root, &Whole { component: &belongs_to_the_level, actor: &|actor| self.actors.get(actor).is_some_and(|actor| actor.whole) })
    }

    /// [`Index::change`] of a level that has tiles of this size.
    fn change(&mut self, changes: Changes, side: Option<f32>, all: bool) -> Result<(), String> {
        let actors = &self.actors;
        let whole = Whole { component: &belongs_to_the_level, actor: &|actor| actors.get(actor).is_some_and(|actor| actor.whole) };
        self.index.change(changes, &Layout { side, whole }, all).map(|_| ()).map_err(|err| err.to_string())
    }

    /// How far from its origin an object goes with all that hangs from it, along the ground.
    fn radius(&self, root: u64) -> f32 {
        let model = |model: &str| self.radii.get(model).copied().unwrap_or(0.0);
        self.index.reach(root, &model, &|actor| self.actors.get(actor).map_or(0.0, |actor| actor.radius))
    }

    /// A hierarchy changed: it may be in another cell now, and is seen another way from afar.
    fn settle(&mut self, root: u64) {
        #[cfg(feature = "render")]
        let before = self.cell_of.get(&root).copied();
        self.find_cell(root);
        #[cfg(feature = "render")]
        for cell in before.into_iter().chain(self.cell_of.get(&root).copied()) {
            self.stream.far.changed(cell);
        }
    }

    /// Finds the cell of a hierarchy again. It has none when it is always loaded, or gone.
    fn find_cell(&mut self, root: u64) {
        self.moved.remove(&root);
        if let Some(cell) = self.cell_of.remove(&root)
            && let Some(roots) = self.cells.get_mut(&cell)
        {
            roots.retain(|other| *other != root);
            if roots.is_empty() {
                self.cells.remove(&cell);
            }
        }
        let Some(object) = self.index.get(root) else { return };
        if self.index.root_of(root) != root || self.whole_because(root).is_some() {
            return;
        }
        let at = [object.place.translation[0], object.place.translation[1]];
        let cell = Cell::of(at, self.radius(root), self.settings.cell_size);
        self.cells.entry(cell).or_default().push(root);
        self.cell_of.insert(root, cell);
    }

    pub(crate) fn settle_all(&mut self) {
        self.cells.clear();
        self.cell_of.clear();
        self.moved.clear();
        let roots: Vec<u64> = self.index.roots().map(|root| root.number).collect();
        for root in roots {
            self.find_cell(root);
        }
    }

    /// The objects that are always there.
    fn whole(&self) -> Vec<u64> {
        let of_the_level = |root: &&oxide_mosaic::Object| !self.cell_of.contains_key(&root.number);
        self.index.roots().filter(of_the_level).flat_map(|root| self.index.with_descendants(root.number)).collect()
    }

    /// These objects, as the text of a level.
    pub(crate) fn text_of(&self, numbers: &[u64]) -> TextOf {
        let mut text = TextOf { here: Vec::new(), there: default(), packed: self.packed.clone() };
        for object in numbers.iter().filter_map(|number| self.index.get(*number)) {
            match object.piece {
                Some(piece) => text.there.entry(piece).or_default().push((object.number, object.body.clone())),
                None => text.here.push((object.number, self.index.body(object).to_owned())),
            }
        }
        text
    }

    /// The objects of a cell, each after the one it hangs from.
    pub(crate) fn objects_of(&self, cell: Cell) -> Vec<u64> {
        self.cells.get(&cell).into_iter().flatten().flat_map(|root| self.index.with_descendants(*root)).collect()
    }

    /// The objects are as their text says from here on.
    pub(crate) fn is_clean(&mut self, world: &mut World, objects: impl IntoIterator<Item = (u64, Entity)>, kinds: &mut Kinds) {
        let at = world.change_tick();
        for (number, entity) in objects {
            if let Ok(entity) = world.get_entity(entity) {
                self.clean.insert(number, Clean { at, kind: kinds.of(world, entity).1 });
                self.seen.insert(number);
            }
        }
        // What somebody changes from here on, also in this same system, is newer.
        world.increment_change_tick();
    }

    pub(crate) fn forget_clean(&mut self, number: u64) {
        self.clean.remove(&number);
    }

    /// Where the level puts an object.
    #[cfg(any(feature = "render", feature = "net"))]
    pub(crate) fn place_of(&self, number: u64) -> Option<Transform> {
        let place = self.index.place(self.index.get(number)?);
        Some(Transform { translation: place.translation.into(), rotation: Quat::from_array(place.rotation).normalize(), scale: place.scale.into() })
    }

    /// Whether an object is to be loaded with its cell. One that has no entity was destroyed.
    pub(crate) fn is_missing(&self, world: &World, number: u64) -> bool {
        world.resource::<LevelObjects>().entity(number).is_some_and(|entity| world.get::<Away>(entity).is_some())
    }

    /// A hierarchy that moved while playing stands in this cell now. Its text does not know.
    pub(crate) fn stands_in(&mut self, root: u64, cell: Cell) {
        if let Some(old) = self.cell_of.insert(root, cell) {
            if let Some(roots) = self.cells.get_mut(&old) {
                roots.retain(|other| *other != root);
                if roots.is_empty() {
                    self.cells.remove(&old);
                }
            }
            if *self.moved.entry(root).or_insert(old) == cell {
                self.moved.remove(&root);
            }
        }
        self.cells.entry(cell).or_default().push(root);
    }

    /// The cell a hierarchy was placed in, wherever it is now. `None`: it is always loaded.
    pub(crate) fn home_of(&self, root: u64) -> Option<Cell> {
        self.moved.get(&root).or_else(|| self.cell_of.get(&root)).copied()
    }

    /// The cell of a hierarchy whose first object is at this point.
    pub(crate) fn cell_at(&self, root: u64, at: [f32; 2]) -> Cell {
        Cell::of(at, self.radius(root), self.settings.cell_size)
    }

    fn is_touched(&self, world: &World, number: u64, entity: EntityRef<'_>, kinds: &mut Kinds) -> bool {
        // What an instance changes is in the objects of its actor.
        if entity.contains::<crate::actors::Actor>() {
            return true;
        }
        let Some(clean) = self.clean.get(&number) else { return true };
        let now = world.read_change_tick();
        let (components, kind) = kinds.of(world, entity);
        *kind != clean.kind || components.iter().any(|id| entity.get_change_ticks_by_id(*id).is_none_or(|ticks| ticks.changed.is_newer_than(clean.at, now)))
    }
}

/// The components that are written, for every combination of them.
#[derive(Default)]
pub(crate) struct Kinds(HashMap<bevy::ecs::archetype::ArchetypeId, (Vec<ComponentId>, u64)>);

impl Kinds {
    fn of(&mut self, world: &World, entity: EntityRef<'_>) -> &(Vec<ComponentId>, u64) {
        use std::hash::{Hash, Hasher};
        self.0.entry(entity.archetype().id()).or_insert_with(|| {
            let registry = world.resource::<AppTypeRegistry>().read();
            let written = |id: &ComponentId| {
                let Some(type_id) = world.components().get_info(*id).and_then(|info| info.type_id()) else { return false };
                if type_id == std::any::TypeId::of::<Mesh3d>() || type_id == std::any::TypeId::of::<MeshMaterial3d<StandardMaterial>>() {
                    return true;
                }
                registry.get(type_id).map(|registration| registration.type_info().type_path()).is_some_and(|path| scene::is_authoring(path) && path != scene::CHILDREN)
            };
            let mut components: Vec<ComponentId> = entity.archetype().iter_components().filter(written).collect();
            components.sort_unstable();
            let mut hasher = std::hash::DefaultHasher::new();
            components.hash(&mut hasher);
            (components, hasher.finish())
        })
    }
}

/// What the level has to know of an actor to place its instances.
#[derive(Clone, Copy, Debug, Default)]
struct KnownActor {
    /// Something in it belongs to the whole level: a player, a sun.
    whole: bool,
    /// How far from its origin it goes, along the ground (m).
    radius: f32,
}

fn know_actor(world: &mut World, actor: &str) -> KnownActor {
    // Who says that it cannot be read is who makes the instance.
    let Ok(definition) = crate::actors::definition::get(world, actor) else { return KnownActor::default() };
    let assets = world.get_resource::<ProjectAssets>();
    let mut known = KnownActor::default();
    let mut places: HashMap<Entity, GlobalTransform> = HashMap::default();
    for (index, object) in definition.objects.iter().enumerate() {
        let components = definition.components(index);
        known.whole |= components.iter().any(|component| belongs_to_the_level(component.reflect_type_path()));
        let own = crate::actors::definition::find::<Transform>(components).unwrap_or_default();
        // The root stands where the instance does.
        let place = object.parent.map_or(GlobalTransform::IDENTITY, |parent| places.get(&parent).copied().unwrap_or_default() * own);
        places.insert(object.entity, place);
        let model = crate::actors::definition::find::<crate::instances::AssetInstance>(components).map_or(0.0, |instance| radius_of(assets, &instance.path));
        let shape = crate::actors::definition::find::<crate::primitives::Shape>(components).map_or(0.0, crate::primitives::Shape::reach);
        let (scale, _, at) = place.to_scale_rotation_translation();
        known.radius = known.radius.max(at.truncate().length() + model.max(shape) * scale.abs().max_element());
    }
    known
}

fn know_actors(world: &mut World, actors: &mut HashMap<String, KnownActor>, names: impl IntoIterator<Item = String>) {
    for name in names {
        if !actors.contains_key(&name) {
            let known = know_actor(world, &name);
            actors.insert(name, known);
        }
    }
}

fn radius_of(assets: Option<&ProjectAssets>, model: &str) -> f32 {
    let bounds = || {
        let bytes = assets?.read(model).ok()?;
        oxide_project::gltf::bounds(&oxide_project::gltf::parse_document(&bytes).ok()?)
    };
    let (low, high) = bounds().unwrap_or_default();
    low[0].abs().max(high[0].abs()).hypot(low[1].abs().max(high[1].abs()))
}

/// Reads the files of a level. `None`: it is a level like the others, all in `text`.
///
/// A file that cannot be read stops everything: a level opened without some of its objects
/// would be saved without them.
pub(crate) fn read(world: &mut World, text: &str, level: &str) -> Result<Option<Mosaic>, String> {
    if !text.contains(LARGE_WORLD) {
        return Ok(None);
    }
    let tiles = Tiles::of(world, level);
    read_from(world, text, level, Some(tiles), None)
}

/// `on_disk`: the text of the file of the level. `tiles`: where the others are, unless it is
/// the whole level. Those that are in the copy are as they are there, and not on disk.
fn read_from(world: &mut World, on_disk: &str, level: &str, tiles: Option<Tiles>, copy: Option<&LevelCopy>) -> Result<Option<Mosaic>, String> {
    let nothing = LevelCopy::default();
    let copied = copy.unwrap_or(&nothing);
    let text = copied.files.get("").map_or(on_disk, String::as_str);
    let (packed, mut index, mut reach) = match tiles.as_ref().map(|tiles| Packed::open(tiles, level)).transpose()?.flatten() {
        Some((packed, ready)) => (Some(packed), ready.index, ready.radii),
        None => (None, Index::default(), default()),
    };
    index.set(None, text.into()).map_err(|err| format!("{level}: {err}"))?;
    let settings = match index.objects().find(|object| index.has(object, LARGE_WORLD)) {
        Some(settings) => settings_in(index.body(settings)),
        // It was about to be a level like the others when it was copied, and goes on from there.
        None => match copy {
            Some(copy) => LargeWorld { tile_size: copy.tile_size, ..default() },
            None => return Ok(None),
        },
    };
    let tile_size = grid::fit(settings.tile_size);
    let mut odd = Vec::new();
    let mut disk: HashMap<Option<Tile>, OnDisk> = HashMap::default();
    let known = |text: &str, stamp: Option<Stamp>| OnDisk { text: text.into(), stamp: stamp.filter(|stamp| stamp.is_of(text)) };
    if !on_disk.is_empty() {
        disk.insert(None, known(on_disk, Stamp::of(&scene::level_file(world, level))));
    }
    let there = tiles.as_ref().filter(|_| packed.is_none()).map(Tiles::list).unwrap_or_default();
    if copied.left_out > 0 && !there.keys().any(|name| !copied.files.contains_key(name)) {
        return Err(format!("{level}: the files in {} are not there any more", grid::tiles_folder(level)));
    }
    let names: std::collections::BTreeSet<&String> = there.keys().chain(copied.files.keys().filter(|name| !name.is_empty())).collect();
    for name in names {
        let was = match (there.get(name), &tiles) {
            (Some(stamp), Some(tiles)) => Some((tiles.read(name)?, *stamp)),
            _ => None,
        };
        if let (Some(tile), Some((was, stamp))) = (Tile::from_file(name, tile_size), &was) {
            disk.insert(Some(tile), known(was, *stamp));
        }
        let Some(text) = copied.files.get(name).cloned().or(was.map(|(text, _)| text).filter(|_| !copied.deleted.contains(name))) else { continue };
        let Some(tile) = Tile::from_file(name, tile_size) else {
            odd.push((name.clone(), text));
            continue;
        };
        let twice = index.set(Some(tile), text.into()).map_err(|err| format!("{}/{name}: {err}", grid::tiles_folder(level)))?;
        for number in twice {
            let name_of = |number: u64| index.get(number).and_then(|object| object.name.clone()).unwrap_or_default();
            warn!("{level}: {} ({number}) is also in {name}: the first one stays", name_of(number));
        }
    }
    // A merge can take an object away from under another.
    let mut behind: Vec<&str> = index.left_behind().map(|object| object.name.as_deref().unwrap_or("an object without a name")).collect();
    if !behind.is_empty() {
        behind.sort_unstable();
        let more = behind.len().saturating_sub(5);
        let more = if more > 0 { format!(" and {more} more") } else { String::new() };
        warn!("{level}: what they hang from is not in the level any more, and they are on their own: {}{more}", behind[..behind.len().min(5)].join(", "));
    }
    // The same text is kept once.
    for tile in index.tiles().map(Some).chain([None]) {
        if let (Some(old), Some(text)) = (disk.get_mut(&tile), index.text(tile))
            && old.text == *text
        {
            old.text = text.clone();
        }
    }
    let mut mosaic = Mosaic {
        level: level.to_owned(),
        tile_size,
        laid_out: false,
        settings: LargeWorld { cell_size: grid::fit(settings.cell_size), ..settings },
        index,
        disk,
        packed,
        odd: Vec::new(),
        radii: HashMap::default(),
        actors: HashMap::default(),
        cells: HashMap::default(),
        cell_of: HashMap::default(),
        moved: HashMap::default(),
        clean: HashMap::default(),
        seen: HashSet::default(),
        stream: stream::Stream::default(),
        revision: 1,
    };
    for (name, text) in odd {
        warn!("{level}: {name} is of tiles of another size, what is in it moves to the right ones");
        let blocks = text::split(&text).map_err(|err| format!("{}/{name}: {err}", grid::tiles_folder(level)))?;
        let written: Vec<(u64, String)> = blocks.objects.iter().filter(|block| mosaic.index.get(block.number).is_none()).map(|block| (block.number, block.body.to_owned())).collect();
        know_actors(world, &mut mosaic.actors, written.iter().filter_map(|(_, body)| oxide_mosaic::actor_in(body)));
        let side = Some(mosaic.tile_size);
        mosaic.change(Changes { written, removed: Vec::new() }, side, false).map_err(|err| format!("{}/{name}: {err}", grid::tiles_folder(level)))?;
        mosaic.odd.push(name);
    }
    let actors: HashSet<u32> = mosaic.index.objects().filter_map(|object| object.actor).collect();
    let actors: Vec<String> = actors.into_iter().map(|actor| mosaic.index.word(actor).to_owned()).collect();
    know_actors(world, &mut mosaic.actors, actors);
    let assets = world.get_resource::<ProjectAssets>();
    let models: HashSet<u32> = mosaic.index.objects().filter_map(|object| object.model).collect();
    let models = models.into_iter().map(|model| mosaic.index.word(model).to_owned());
    mosaic.radii = models.map(|model| (reach.remove(&model).unwrap_or_else(|| radius_of(assets, &model)), model)).map(|(radius, model)| (model, radius)).collect();
    mosaic.settle_all();
    #[cfg(feature = "render")]
    mosaic.stream.far.again(mosaic.cells.keys().copied());
    Ok(Some(mosaic))
}

/// The settings as they are written: what is missing or cannot be read is as usual.
fn settings_in(body: &str) -> LargeWorld {
    let usual = LargeWorld::default();
    let components = text::components(body).unwrap_or_default();
    let value = components.iter().find(|(path, _)| *path == LARGE_WORLD).map_or("", |(_, value)| value);
    let number = |name: &str, usual: f32| field(value, name).and_then(|text| text.trim().parse().ok()).unwrap_or(usual);
    LargeWorld {
        loading_range: number("loading_range", usual.loading_range),
        look_ahead: number("look_ahead", usual.look_ahead),
        cell_size: number("cell_size", usual.cell_size),
        tile_size: number("tile_size", usual.tile_size),
    }
}

/// The text of what is always there: the rest comes with the cells.
pub(crate) fn whole_text(mosaic: &Mosaic) -> Result<String, String> {
    mosaic.text_of(&mosaic.whole()).get()
}

/// The level that was open is not any more: nothing of it stays, not even the entities of what
/// was away.
pub(crate) fn close(world: &mut World) {
    if let Some(mosaic) = world.remove_resource::<Mosaic>()
        && mosaic.stream.left.is_some()
    {
        // The game goes to another level: this one is still the one that is edited.
        let known = world.resource::<LevelObjects>();
        let entities = mosaic.index.objects().filter_map(|object| Some((object.number, known.entity(object.number)?))).collect();
        world.insert_resource(Edited { mosaic, entities });
    }
    #[cfg(feature = "render")]
    super::far::clear(world);
    #[cfg(feature = "net")]
    super::names::forget(world);
    // It may have been closed while it was opening: nobody waits for it any more.
    #[cfg(feature = "physics")]
    {
        let settings: Vec<Entity> = world.query_filtered::<Entity, With<LargeWorld>>().iter(world).collect();
        if let Some(mut waits) = world.get_resource_mut::<oxide_physics::PhysicsWaits>() {
            settings.into_iter().for_each(|settings| waits.arrived(settings));
        }
    }
    let away: Vec<Entity> = world.query_filtered::<Entity, With<Away>>().iter(world).collect();
    for entity in away {
        world.despawn(entity);
    }
}

/// The large world that was edited when Play began, after the game opened another level.
#[derive(Resource)]
struct Edited {
    mosaic: Mosaic,
    /// Which entity each of its objects was.
    entities: Vec<(u64, Entity)>,
}

/// Play is over: the large world that was being edited is open again, if the game had left it.
/// Returns which entity every object was, and which one it is.
pub(crate) fn reopen(world: &mut World) -> Result<Option<Vec<(u64, u64)>>, String> {
    let Some(Edited { mut mosaic, entities }) = world.remove_resource::<Edited>() else { return Ok(None) };
    mosaic.stream = stream::Stream::default();
    mosaic.clean.clear();
    mosaic.settle_all();
    #[cfg(feature = "render")]
    mosaic.stream.far.again(mosaic.cells.keys().copied());
    let level = mosaic.level.clone();
    scene::replace_with(world, None, Some(mosaic), &level)?;
    let known = world.resource::<LevelObjects>();
    Ok(Some(entities.into_iter().filter_map(|(number, was)| Some((was.to_bits(), known.entity(number)?.to_bits()))).collect()))
}

/// What is always there may name objects that are not: they get their entity before it is put
/// in the world, or it would name nobody.
pub(crate) fn name_away(world: &mut World, mosaic: &Mosaic, scene: &mut DynamicWorld) -> EntityHashMap<Entity> {
    let mut named: EntityHashSet = EntityHashSet::default();
    for component in scene.entities.iter_mut().flat_map(|object| &mut object.components) {
        crate::actors::value::each_entity(&mut **component, &mut |entity| {
            if *entity != Entity::PLACEHOLDER {
                named.insert(*entity);
            }
        });
    }
    let away = named.into_iter().filter(|key| mosaic.cell_of.contains_key(&mosaic.index.root_of(key.to_bits())));
    away.filter_map(|key| Some((key, entity_of(world, mosaic, key.to_bits())?))).collect()
}

/// The entity of an object of a level that is being opened. `None`: there is no such object.
fn entity_of(world: &mut World, mosaic: &Mosaic, number: u64) -> Option<Entity> {
    if let Some(entity) = world.resource::<LevelObjects>().entity(number) {
        return Some(entity);
    }
    mosaic.index.get(number)?;
    Some(world.spawn((LevelObject(number), Away)).id())
}

/// The level is open and what is always there is in the world.
pub(crate) fn open(world: &mut World, mut mosaic: Mosaic) {
    let whole = mosaic.whole();
    let objects: Vec<(u64, Entity)> = {
        let known = world.resource::<LevelObjects>();
        whole.iter().filter_map(|number| Some((*number, known.entity(*number)?))).collect()
    };
    mosaic.is_clean(world, objects, &mut Kinds::default());
    // All of its objects are somebody from the start, for who edits the level and for who plays.
    let known = world.resource::<LevelObjects>();
    let away: Vec<(LevelObject, Away)> =
        mosaic.index.objects().filter(|object| known.entity(object.number).is_none()).map(|object| (LevelObject(object.number), Away)).collect();
    world.spawn_batch(away);
    #[cfg(feature = "net")]
    super::names::learn(world, &mosaic);
    info!("large world {}: {} objects, {} always loaded, {} cells", mosaic.level, mosaic.index.len(), whole.len(), mosaic.cells.len());
    world.insert_resource(mosaic);
}

/// A level that was in one file has become a large world: everything is loaded, and what is
/// far leaves.
pub(crate) fn adopt(world: &mut World) -> Result<(), String> {
    let (text, _) = scene::serialize(world)?;
    let level = world.get_resource::<oxide_remote::CurrentLevel>().and_then(|level| level.path.clone()).unwrap_or_default();
    // All of it is in the text. If it was a large world before, its tiles are of how it was then.
    let Some(mut mosaic) = read_from(world, &text, &level, None, None)? else { return Ok(()) };
    mosaic.odd = if level.is_empty() { Vec::new() } else { Tiles::of(world, &level).list().into_keys().collect() };
    // On disk it is still what it was, and all of it is to be written.
    mosaic.disk.clear();
    if let Some(stamp) = Stamp::of(&scene::level_file(world, &level)) {
        mosaic.disk.insert(None, OnDisk { text: "".into(), stamp: Some(stamp) });
    }
    let objects: Vec<(u64, Entity)> = {
        let known = world.resource::<LevelObjects>();
        mosaic.index.objects().filter_map(|object| Some((object.number, known.entity(object.number)?))).collect()
    };
    mosaic.is_clean(world, objects, &mut Kinds::default());
    mosaic.stream.all_in(mosaic.cells.keys().copied());
    stream::keep_models(world, &mut mosaic);
    info!("{level} is a large world now: {} objects in {} cells", mosaic.index.len(), mosaic.cells.len());
    world.insert_resource(mosaic);
    Ok(())
}

/// The changes made to the loaded objects go in the index. `only`: to these alone, which are
/// about to leave.
pub(crate) fn take_in(world: &mut World, mosaic: &mut Mosaic, only: Option<&[u64]>) -> Result<Vec<String>, String> {
    let mut kinds = Kinds::default();
    let mut removed = Vec::new();
    let loaded: Vec<(u64, Entity)> = match only {
        Some(numbers) => {
            let known = world.resource::<LevelObjects>();
            removed.extend(numbers.iter().copied().filter(|number| known.entity(*number).is_none() && mosaic.clean.contains_key(number)));
            numbers.iter().filter_map(|number| Some((*number, known.entity(*number)?))).filter(|(_, entity)| world.get::<Away>(*entity).is_none()).collect()
        }
        None => {
            let entities = scene::scene_entities(world);
            crate::numbers::give(world, &entities);
            let known = world.resource::<LevelObjects>();
            let lost: Vec<u64> = mosaic.index.objects().map(|object| object.number).filter(|number| known.entity(*number).is_none()).collect();
            for number in lost {
                // Only what was loaded can have been deleted.
                if mosaic.clean.contains_key(&number) {
                    removed.push(number);
                } else {
                    let name = mosaic.index.get(number).and_then(|object| object.name.clone()).unwrap_or_default();
                    error!("large world: {name} ({number}) was not loaded and its entity is gone: it stays in the level");
                    world.spawn((LevelObject(number), Away));
                }
            }
            // Whatever somebody put on one that is not loaded, its text is what it is.
            entities.into_iter().filter(|entity| world.get::<Away>(*entity).is_none()).filter_map(|entity| Some((world.get::<LevelObject>(entity)?.0, entity))).collect()
        }
    };
    let touched: Vec<(u64, Entity)> =
        loaded.into_iter().filter(|(number, entity)| world.get_entity(*entity).is_ok_and(|entity| mosaic.is_touched(world, *number, entity, &mut kinds))).collect();
    let mut skipped = Vec::new();
    let mut written = Vec::new();
    if !touched.is_empty() {
        let entities = touched.iter().map(|(_, entity)| *entity).collect();
        let (text, saved) = scene::write_entities(world, entities, &EntityHashSet::default(), scene::Keys::Numbers)?;
        skipped = saved.skipped_components;
        for block in text::split(&text).map_err(|err| err.to_string())?.objects {
            if mosaic.index.get(block.number).is_none_or(|object| !text::is_same(mosaic.index.body(object), block.body)) {
                written.push((block.number, block.body.to_owned()));
            }
        }
    }
    mosaic.is_clean(world, touched, &mut kinds);
    for number in &removed {
        mosaic.clean.remove(number);
    }
    if written.is_empty() && removed.is_empty() {
        return Ok(skipped);
    }
    let roots: HashSet<u64> = written.iter().map(|(number, _)| *number).chain(removed.iter().copied()).map(|number| mosaic.index.root_of(number)).collect();
    let numbers: Vec<u64> = written.iter().map(|(number, _)| *number).collect();
    know_actors(world, &mut mosaic.actors, written.iter().filter_map(|(_, body)| oxide_mosaic::actor_in(body)));
    let side = Some(mosaic.tile_size);
    mosaic.change(Changes { written, removed }, side, false)?;
    let assets = world.get_resource::<ProjectAssets>();
    for number in &numbers {
        if let Some(model) = mosaic.index.get(*number).and_then(|object| object.model) {
            let model = mosaic.index.word(model);
            if !mosaic.radii.contains_key(model) {
                mosaic.radii.insert(model.to_owned(), radius_of(assets, model));
            }
        }
    }
    let after: HashSet<u64> = numbers.iter().map(|number| mosaic.index.root_of(*number)).collect();
    let all: HashSet<u64> = roots.into_iter().chain(after).collect();
    for root in &all {
        mosaic.settle(*root);
    }
    let cells = &mosaic.cell_of;
    mosaic.stream.moved(all.into_iter().filter_map(|root| Some((root, *cells.get(&root)?))));
    mosaic.revision += 1;
    Ok(skipped)
}

/// Play begins: the texts are the level as it is now, and what changes from here on is not
/// of the level.
pub(crate) fn play_started(world: &mut World) -> Result<(), String> {
    let Some(mut mosaic) = world.remove_resource::<Mosaic>() else { return Ok(()) };
    let taken = take_in(world, &mut mosaic, None);
    #[cfg(feature = "net")]
    super::names::learn(world, &mosaic);
    mosaic.stream.left = Some(HashSet::default());
    world.insert_resource(mosaic);
    taken.map(|_| ())
}

/// Writes the level: of all its files, those that are different from what is on disk.
pub(crate) fn save(world: &mut World, path: &Path) -> Result<SceneSaved, String> {
    let Some(mut mosaic) = world.remove_resource::<Mosaic>() else { return Err("the level is not a large world".to_owned()) };
    let saved = save_open(world, &mut mosaic, path);
    world.insert_resource(mosaic);
    saved
}

fn save_open(world: &mut World, mosaic: &mut Mosaic, path: &Path) -> Result<SceneSaved, String> {
    let skipped_components = take_in(world, mosaic, None)?;
    let name = |tile: &Tile, side: f32| tile.file(side);
    let mut old: HashSet<String> = mosaic.disk.keys().flatten().map(|tile| name(tile, mosaic.tile_size)).chain(mosaic.odd.iter().cloned()).collect();
    let settings = world.query::<&LargeWorld>().iter(world).next().cloned();
    let side = settings.as_ref().map(|settings| grid::fit(settings.tile_size));
    if side != Some(mosaic.tile_size) || !mosaic.laid_out {
        // Tiles of another size, a level in one file until now, or in one file again.
        if side.is_some_and(|side| side != mosaic.tile_size) {
            mosaic.disk.retain(|tile, _| tile.is_none());
        }
        mosaic.tile_size = side.unwrap_or(mosaic.tile_size);
        mosaic.change(Changes::default(), side, true)?;
        mosaic.laid_out = side.is_some();
    }
    let level = scene::content_path(world, &path.to_string_lossy());
    let folder = PathBuf::from(grid::tiles_folder(&path.to_string_lossy()));
    let there = Tiles::Folder(folder.clone()).list();
    if level != mosaic.level {
        // Under another name all of its files are new, and those that are there of another
        // level.
        mosaic.disk.clear();
        mosaic.level = level;
        old = there.keys().cloned().collect();
    }
    let root = Stamp::of(path);
    let mut waiting = Vec::new();
    let files: Vec<(Option<Tile>, Arc<str>)> = mosaic.index.tiles().map(Some).chain([None]).filter_map(|tile| Some((tile, mosaic.index.text(tile)?.clone()))).collect();
    let io = |path: &Path, err: std::io::Error| format!("{}: {err}", path.display());
    for (tile, text) in &files {
        let file = tile.as_ref().map_or_else(|| path.to_owned(), |tile| folder.join(name(tile, mosaic.tile_size)));
        let now = tile.as_ref().map_or(root, |tile| there.get(&name(tile, mosaic.tile_size)).copied().flatten());
        let known = mosaic.disk.get(tile);
        let same = known.is_some_and(|known| Arc::ptr_eq(&known.text, text) || known.text == *text);
        // One that somebody else has changed, and is as it was here, is theirs.
        if same && now.is_some() {
            continue;
        }
        if now.is_some() && known.is_some_and(|known| known.stamp != now) {
            warn!("{} was changed here and by another program: it is as it is here", file.display());
        }
        if let Some(parent) = file.parent().filter(|parent| !parent.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent).map_err(|err| io(parent, err))?;
        }
        // Each is written whole beside the old one, and takes its place when all are there:
        // an object that goes from a file to another is never in neither.
        let new = file.with_extension("new");
        std::fs::write(&new, text.as_bytes()).map_err(|err| io(&new, err))?;
        waiting.push((*tile, text.clone(), new, file));
    }
    let wrote = waiting.len();
    for (tile, text, new, file) in waiting {
        std::fs::rename(&new, &file).map_err(|err| io(&file, err))?;
        mosaic.disk.insert(tile, OnDisk { text, stamp: Stamp::of(&file) });
    }
    // A tile that nobody here has read is of somebody else.
    let ours: HashSet<String> = files.iter().filter_map(|(tile, _)| Some(name(tile.as_ref()?, mosaic.tile_size))).collect();
    let gone: Vec<&String> = old.iter().filter(|old| !ours.contains(*old) && there.contains_key(*old)).collect();
    let deleted = delete_tiles(&folder, &gone)?;
    mosaic.odd.clear();
    let still: HashSet<Option<Tile>> = files.iter().map(|(tile, _)| *tile).collect();
    mosaic.disk.retain(|tile, _| still.contains(tile));
    info!("large world saved to {}: {} objects, {wrote} files written, {deleted} deleted", path.display(), mosaic.index.len());
    Ok(SceneSaved { entities: mosaic.index.len(), skipped_components })
}

fn delete_tiles(folder: &Path, names: &[&String]) -> Result<usize, String> {
    for name in names {
        std::fs::remove_file(folder.join(name)).map_err(|err| format!("{}: {err}", folder.join(name).display()))?;
    }
    if !names.is_empty() {
        // Only when nothing else is in it.
        let _ = std::fs::remove_dir(folder);
    }
    Ok(names.len())
}

/// The level is in one file, and was perhaps a large world until now: there are no tiles
/// beside it.
pub(crate) fn no_tiles(level: &Path) -> Result<(), String> {
    let folder = PathBuf::from(grid::tiles_folder(&level.to_string_lossy()));
    let there = Tiles::Folder(folder.clone()).list();
    delete_tiles(&folder, &there.keys().collect::<Vec<_>>()).map(|_| ())
}

/// The names of the files of the open level that on disk are not as they were last read or
/// written: changed, added or deleted by somebody else. The level itself is the empty one.
pub(crate) fn changed_on_disk(world: &World, mosaic: &mut Mosaic) -> Vec<String> {
    let tiles = Tiles::of(world, &mosaic.level);
    let Tiles::Folder(folder) = &tiles else { return Vec::new() };
    if mosaic.level.is_empty() {
        return Vec::new();
    }
    let path = scene::level_file(world, &mosaic.level);
    let mut there: std::collections::BTreeMap<String, Option<Stamp>> = tiles.list();
    there.extend(Stamp::of(&path).map(|stamp| (String::new(), Some(stamp))));
    let side = mosaic.tile_size;
    let mut changed = Vec::new();
    for (tile, known) in &mut mosaic.disk {
        let name = tile.map_or_else(String::new, |tile| tile.file(side));
        let Some(now) = there.remove(&name) else {
            changed.push(name);
            continue;
        };
        if now == known.stamp && now.is_some() {
            continue;
        }
        // It may have been written again as it was.
        let file = if name.is_empty() { path.clone() } else { folder.join(&name) };
        match std::fs::read_to_string(file) {
            Ok(text) if text == *known.text => known.stamp = now,
            _ => changed.push(name),
        }
    }
    changed.extend(there.into_keys().filter(|name| !mosaic.odd.contains(name)));
    changed.sort();
    changed
}

/// What a level has that its files on disk do not, for the editor to put it back when the game
/// starts again. Of a hundred thousand objects, those that were changed.
#[derive(Default, Serialize, Deserialize)]
pub(crate) struct LevelCopy {
    /// The first field: it tells this copy from that of a level in one file.
    large_world: String,
    tile_size: f32,
    /// By name; the file of the whole level has none.
    files: std::collections::BTreeMap<String, String>,
    deleted: Vec<String>,
    /// How many are only on disk, because they are the same there.
    left_out: usize,
    /// The entities the editor may have named, and the numbers of their objects.
    entities: Vec<(u64, u64)>,
}

impl LevelCopy {
    /// `None`: it is the copy of a level like the others.
    pub(crate) fn from_text(text: &str) -> Option<Self> {
        text.starts_with("{\"large_world\"").then(|| serde_json::from_str(text).ok()).flatten()
    }
}

pub(crate) fn copy(world: &mut World) -> Result<String, String> {
    let Some(mut mosaic) = world.remove_resource::<Mosaic>() else { return Err("the level is not a large world".to_owned()) };
    let taken = take_in(world, &mut mosaic, None);
    let copy = {
        let known = world.resource::<LevelObjects>();
        let name = |tile: Option<Tile>| tile.map_or_else(String::new, |tile| tile.file(mosaic.tile_size));
        // Of a level that has no file, or not any more, all is here.
        let has_a_file = !mosaic.level.is_empty() && Stamp::of(&scene::level_file(world, &mosaic.level)).is_some();
        let same = |tile: Option<Tile>, text: &Arc<str>| has_a_file && mosaic.disk.get(&tile).is_some_and(|known| Arc::ptr_eq(&known.text, text) || known.text == *text);
        let tiles: Vec<Tile> = mosaic.index.tiles().collect();
        let changed = |tile: Option<Tile>| mosaic.index.text(tile).filter(|text| !same(tile, text)).map(|text| (name(tile), text.to_string()));
        let files: std::collections::BTreeMap<String, String> = tiles.iter().copied().map(Some).chain([None]).filter_map(changed).collect();
        LevelCopy {
            large_world: mosaic.level.clone(),
            tile_size: mosaic.tile_size,
            deleted: mosaic.disk.keys().filter(|tile| mosaic.index.text(**tile).is_none()).map(|tile| name(*tile)).chain(mosaic.odd.iter().cloned()).collect(),
            left_out: tiles.len() - files.keys().filter(|name| !name.is_empty()).count(),
            files,
            entities: mosaic.seen.iter().filter_map(|number| Some((known.entity(*number)?.to_bits(), *number))).collect(),
        }
    };
    world.insert_resource(mosaic);
    taken?;
    serde_json::to_string(&copy).map_err(|err| err.to_string())
}

/// The level as it was when it was copied. `named`: what a match calls it.
pub(crate) fn open_copy(world: &mut World, copy: &LevelCopy, named: &str) -> Result<usize, String> {
    let level = &copy.large_world;
    let file = scene::level_file(world, level);
    let on_disk = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        // All that there was of it is in the copy.
        Err(_) if copy.files.contains_key("") && copy.left_out == 0 => String::new(),
        Err(err) => return Err(format!("{}: {err}", file.display())),
    };
    let tiles = Tiles::of(world, level);
    let beside = if on_disk.is_empty() && !level.is_empty() { tiles.list().into_keys().collect() } else { Vec::new() };
    let tiles = (!on_disk.is_empty()).then_some(tiles);
    let Some(mut mosaic) = read_from(world, &on_disk, level, tiles, Some(copy))? else { return Err(format!("{level} is not a large world")) };
    mosaic.odd.extend(beside);
    scene::replace_with(world, None, Some(mosaic), named)
}

/// The level as it was when it was copied. Returns which entity each of the old ones is now.
pub(crate) fn recover(world: &mut World, copy: &LevelCopy) -> Result<EntityHashMap<Entity>, String> {
    open_copy(world, copy, &copy.large_world)?;
    let known = world.resource::<LevelObjects>();
    Ok(copy.entities.iter().filter_map(|(old, number)| Some((Entity::try_from_bits(*old)?, known.entity(*number)?))).collect())
}

/// Assets that have another path now: the objects that are not loaded name them too.
pub(crate) fn follow_moves(world: &mut World, moved: &[(String, String)]) {
    let Some(mut mosaic) = world.remove_resource::<Mosaic>() else { return };
    let files: Vec<Option<Tile>> = mosaic.index.tiles().map(Some).chain([None]).collect();
    let mut changed = Vec::new();
    for tile in files {
        let Some(text) = mosaic.index.text(tile).cloned() else { continue };
        let mut new = text.to_string();
        for (from, to) in moved {
            new = new.replace(&format!("\"{from}\""), &format!("\"{to}\"")).replace(&format!("\"{from}#"), &format!("\"{to}#"));
        }
        if new != *text {
            changed.push((tile, Arc::<str>::from(new)));
        }
    }
    for (tile, text) in changed {
        // Who moved the asset has written the file too.
        let same = mosaic.index.text(tile).zip(mosaic.disk.get(&tile)).is_some_and(|(here, there)| *here == there.text);
        if let Err(err) = mosaic.index.set(tile, text.clone()) {
            error!("large world: {err}");
        } else if same {
            mosaic.disk.insert(tile, OnDisk { text, stamp: None });
        }
    }
    // The level itself: its files are where they were put, as they were.
    if let Some((_, to)) = moved.iter().find(|(from, _)| *from == mosaic.level) {
        mosaic.level = to.clone();
    }
    changed_on_disk(world, &mut mosaic);
    // What was being read has the old names in it.
    stream::read_again(world, &mut mosaic);
    for (from, to) in moved {
        if let Some(radius) = mosaic.radii.remove(from) {
            mosaic.radii.insert(to.clone(), radius);
        }
    }
    mosaic.revision += 1;
    world.insert_resource(mosaic);
}

/// Bevy brings back the ticks that are too old to be told from new ones.
pub(crate) fn keep_ticks(check: On<CheckChangeTicks>, mosaic: Option<ResMut<Mosaic>>) {
    if let Some(mut mosaic) = mosaic {
        for clean in mosaic.bypass_change_detection().clean.values_mut() {
            clean.at.check_tick(*check);
        }
    }
}
