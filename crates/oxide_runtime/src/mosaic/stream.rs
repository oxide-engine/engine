//! What of a large world is in the game, and when it comes and goes.
//!
//! Every tenth of a second it is worked out which cells should be there
//! ([`oxide_mosaic::plan`]): those near a player or a camera, and those on the way of who
//! moves fast. The text of a cell is read on another thread; its objects are put in the world
//! a few at a time, within the milliseconds of `mosaic.budget_ms`, the nearest cell first. A
//! frame never waits for a cell: what can wait is the simulation of who has no ground yet.
//!
//! In the editor what leaves with changes goes back to its text, in memory: it is in the next
//! save, and it is as it was when it comes back.

use bevy::ecs::entity::{EntityHashMap, EntityHashSet};
use bevy::platform::collections::{HashMap, HashSet};
use bevy::platform::time::Instant;
use bevy::prelude::*;
use bevy::reflect::PartialReflect;
use bevy::tasks::{AsyncComputeTaskPool, ComputeTaskPool, Task, block_on, futures_lite::future};
use bevy::world_serialization::{DynamicEntity, DynamicWorld, WorldInstance, WorldInstanceSpawner};
use oxide_cvar::{CvarAppExt, CvarHelp};
use oxide_mosaic::plan::{Cells, Rules, Source, Want, plan, why};
use oxide_mosaic::{Cell, grid};
use oxide_remote::EditorOnly;
use oxide_remote::editor::{EditorCamera, EditorState, GizmoDrag};
use std::time::Duration;

use super::level::{self, Kinds, Mosaic};
use super::pace::Pace;
use super::{Away, LargeWorld, StreamingSource};
use crate::numbers::{LevelObject, LevelObjects};
use crate::scene;

/// When the world around the players comes and goes.
#[derive(SystemSet, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MosaicSystems {
    /// In `PreUpdate`: the cells that arrive are there for the whole frame.
    Stream,
}

/// How much the game may do for the world around the players.
#[derive(Resource, Reflect, Clone, Debug)]
#[reflect(Resource)]
pub struct MosaicSettings {
    /// Milliseconds of every frame for the objects that arrive and leave, at least: as long as
    /// the frames stay short there is more (`pace`).
    #[reflect(@CvarHelp("Milliseconds of every frame for the objects of a large world that arrive and leave, at least: more, as long as the frames stay short."))]
    pub budget_ms: f32,
    /// Loaded objects beyond which the range is made shorter.
    #[reflect(@CvarHelp("Loaded objects of a large world beyond which less is loaded around the players; 0 for no limit."))]
    pub max_objects: u32,
    /// How far the editor loads around its camera, in metres; 0 as far as the game.
    #[reflect(@CvarHelp("How far the editor loads a large world around its camera, in metres; 0: as far as the game."))]
    pub editor_range: f32,
    /// How many cells are read at the same time.
    #[reflect(@CvarHelp("How many cells of a large world are read at the same time."))]
    pub readers: u32,
    /// What is not loaded is drawn all the same, from afar.
    #[reflect(@CvarHelp("Draws what a large world has not loaded, as it is seen from afar."))]
    pub far: bool,
}

impl Default for MosaicSettings {
    fn default() -> Self {
        Self { budget_ms: 1.5, max_objects: 60_000, editor_range: 0.0, readers: 8, far: true }
    }
}

pub(crate) fn plugin(app: &mut App) {
    app.init_resource::<MosaicSettings>()
        .register_cvars::<MosaicSettings>("mosaic")
        .insert_resource(oxide_remote::Bring(bring_to_edit))
        .add_observer(level::keep_ticks)
        .add_systems(PreUpdate, stream.in_set(MosaicSystems::Stream));
    // What is seen from afar is selected with a click too.
    #[cfg(feature = "render")]
    app.world_mut().get_resource_or_init::<oxide_remote::editor::SurfaceRaycasts>().0.push(super::far::cast);
}

/// How often it is looked at which cells should be there (s).
const EVERY: f32 = 0.1;
/// How long what an edit asked for stays, although nobody is near (s).
const PINNED: f32 = 10.0;
/// The milliseconds of a frame while the level opens: nobody plays yet.
const OPENING_MS: f32 = 40.0;
/// Cells that are there because something in them is selected, or is what an edit is about: who
/// selects the whole world does not load it.
const A_FEW: usize = 64;
/// Objects read together, when thousands are needed at once.
const READ_TOGETHER: usize = 256;
/// Objects put in the world between two looks at the clock.
const AT_ONCE: usize = 8;

/// An object read from its text, and the numbers of the others it names.
pub(super) type Read = (DynamicEntity, Vec<Entity>);

pub(super) enum State {
    Reading(Task<Result<Vec<Read>, String>>),
    Arriving(std::vec::IntoIter<Read>),
    In,
    /// The hierarchies that are still there.
    Leaving(Vec<u64>),
}

/// Something the world is loaded around, and what it is.
#[derive(Clone, Debug)]
pub(crate) struct Around {
    pub entity: Entity,
    pub name: String,
    pub source: Source,
    /// One of the places of [`Stream::keep`], and nobody.
    pub kept: bool,
}

#[derive(Default)]
pub(crate) struct Stream {
    pub(super) states: HashMap<Cell, State>,
    pub(crate) around: Vec<Around>,
    /// Where the sources were, and how fast they went.
    was: EntityHashMap<(Vec3, Vec2)>,
    /// Real seconds.
    planned: Option<f32>,
    wanted: Vec<(Cell, Want)>,
    /// Hierarchies that are loaded and stand in a cell that is not.
    strays: Vec<u64>,
    pinned: HashMap<Cell, f32>,
    /// Places that who edits wants loaded, wherever the camera is.
    kept: Vec<[f32; 2]>,
    /// The level has just been opened.
    opening: bool,
    /// Something could not leave, and it was said.
    stuck: bool,
    /// How many objects of the level had an entity at the last look.
    known: usize,
    pace: Pace,
    /// What the range is multiplied by, when there would be too much.
    pub(crate) squeeze: f32,
    /// The models of the level, which stay loaded.
    models: Vec<UntypedHandle>,
    /// In Play: the objects that went away at least once since it began.
    pub(crate) left: Option<HashSet<u64>>,
    #[cfg(feature = "gameplay")]
    pub(super) untold: super::ground::Untold,
    #[cfg(feature = "render")]
    pub(super) far: super::far::Far,
    #[cfg(feature = "net")]
    pub(super) told: super::online::Told,
    /// What was made during play and hung from objects that are not there now.
    #[cfg(feature = "net")]
    pub(super) hung: Vec<Entity>,
}

impl Stream {
    /// These hierarchies changed cell: if theirs is not there, they are alone.
    pub(crate) fn moved(&mut self, roots: impl Iterator<Item = (u64, Cell)>) {
        self.strays.extend(roots.filter(|(_, cell)| !self.states.contains_key(cell)).map(|(root, _)| root));
    }

    /// The world is all there: whoever is far leaves.
    pub(crate) fn all_in(&mut self, cells: impl Iterator<Item = Cell>) {
        self.states = cells.map(|cell| (cell, State::In)).collect();
        self.squeeze = 1.0;
    }

    #[cfg(any(feature = "render", feature = "net"))]
    pub(super) fn those_in(&self) -> impl Iterator<Item = Cell> {
        self.states.iter().filter(|(_, state)| matches!(state, State::In)).map(|(cell, _)| *cell)
    }

    pub(crate) fn is_in(&self, cell: Cell) -> bool {
        matches!(self.states.get(&cell), Some(State::In))
    }

    /// Cells that are in, on their way and going away.
    pub(crate) fn count(&self) -> (usize, usize, usize) {
        let mut count = (0, 0, 0);
        for state in self.states.values() {
            match state {
                State::In => count.0 += 1,
                State::Reading(_) | State::Arriving(_) => count.1 += 1,
                State::Leaving(_) => count.2 += 1,
            }
        }
        count
    }

    /// 0 not there, 1 on its way, 2 there, 3 going away.
    pub(crate) fn state(&self, cell: Cell) -> u8 {
        match self.states.get(&cell) {
            None => 0,
            Some(State::Reading(_) | State::Arriving(_)) => 1,
            Some(State::In) => 2,
            Some(State::Leaving(_)) => 3,
        }
    }

    pub(crate) fn is_opening(&self) -> bool {
        self.opening
    }

    /// The last plan was for where everybody is, and all of it was done.
    #[cfg(test)]
    pub(crate) fn is_settled(&self) -> bool {
        self.planned.is_some() && self.wanted.is_empty() && self.strays.is_empty()
    }

    /// Keeps loaded what is around a point while the level is edited.
    pub(crate) fn keep(&mut self, at: [f32; 2]) -> Result<(), String> {
        /// Each is as much as there is around a camera.
        const MOST: usize = 8;
        if self.kept.len() >= MOST {
            return Err(format!("{MOST} places are kept loaded already: let one of them go first"));
        }
        self.kept.push(at);
        self.planned = None;
        Ok(())
    }

    /// Lets go the nearest of the places that are kept, if it is within `range`.
    pub(crate) fn let_go(&mut self, at: [f32; 2], range: f32) -> bool {
        let away = |place: &[f32; 2]| Vec2::from(*place).distance(at.into());
        let nearest = self.kept.iter().enumerate().map(|(index, place)| (index, away(place))).min_by(|a, b| a.1.total_cmp(&b.1));
        let Some((index, _)) = nearest.filter(|(_, away)| *away <= range) else { return false };
        self.kept.remove(index);
        self.planned = None;
        true
    }

    pub(crate) fn is_pinned(&self, cell: Cell) -> bool {
        self.pinned.contains_key(&cell)
    }

    fn pin(&mut self, cell: Cell, until: f32) {
        let pinned = self.pinned.entry(cell).or_insert(until);
        *pinned = pinned.max(until);
    }
}

/// The level is edited, and not played: what changes is of the level.
pub(crate) fn is_edited(world: &World) -> bool {
    world.get_resource::<EditorState>().is_some_and(|state| !state.playing)
}

fn stream(world: &mut World) {
    run(world);
    if world.contains_resource::<EditorState>() {
        let away = world.query_filtered::<(), With<Away>>().iter(world).len();
        let objects = world.resource::<LevelObjects>().len();
        let settings = world.query_filtered::<Entity, With<LargeWorld>>().iter(world).next().map(Entity::to_bits);
        // Who was deleted is not one of the objects any more.
        let poll = world.get_resource_mut::<Mosaic>().map(|mut mosaic| {
            if mosaic.stream.known != objects {
                mosaic.stream.known = objects;
                mosaic.revision += 1;
            }
            oxide_protocol::mosaic::WorldPoll {
                settings,
                revision: mosaic.revision,
                objects,
                loaded: objects.saturating_sub(away),
                arriving: mosaic.stream.count().1 + mosaic.stream.wanted.len(),
                squeezed: mosaic.stream.squeeze < 0.99,
            }
        });
        world.resource_mut::<EditorState>().large_world = poll;
    }
}

fn run(world: &mut World) {
    let settings = world.query::<&LargeWorld>().iter(world).next().cloned();
    let Some(mut mosaic) = world.remove_resource::<Mosaic>() else {
        if settings.is_some()
            && is_edited(world)
            && let Err(err) = level::adopt(world)
        {
            error!("the level cannot become a large world: {err}");
        }
        return;
    };
    let now = world.resource::<Time<Real>>().elapsed_secs();
    if let Some(settings) = &settings {
        follow_settings(world, &mut mosaic, settings);
    }
    if mosaic.stream.squeeze == 0.0 {
        mosaic.stream.squeeze = 1.0;
        mosaic.stream.opening = true;
        keep_models(world, &mut mosaic);
    }
    find_around(world, &mut mosaic, now, settings.is_none());
    make_plan(world, &mut mosaic, now, settings.is_none());
    let begun = Instant::now();
    let limits = world.resource::<MosaicSettings>().clone();
    let frame = world.resource::<Time<Real>>().delta_secs() * 1000.0;
    let (_, coming, going) = mosaic.stream.count();
    let pace = mosaic.stream.pace.next(frame, coming + going > 0, limits.budget_ms.max(0.1));
    let budget = if mosaic.stream.opening { OPENING_MS } else { pace };
    let end = begun + Duration::from_secs_f32(budget / 1000.0);
    read(world, &mut mosaic, limits.readers.max(1) as usize);
    arrive(world, &mut mosaic, end);
    // What is about to go away is seen from afar before it does.
    #[cfg(feature = "render")]
    super::far::follow(world, &mut mosaic);
    leave(world, &mut mosaic, end);
    #[cfg(feature = "net")]
    super::online::follow(world, &mut mosaic);
    if mosaic.stream.opening && mosaic.stream.planned.is_some() && !mosaic.stream.around.is_empty() && mosaic.stream.wanted.is_empty() && mosaic.stream.count().1 == 0 {
        mosaic.stream.opening = false;
        info!("large world: the cells around the player are there ({})", mosaic.stream.count().0);
    }
    #[cfg(feature = "physics")]
    {
        hold(world, &mosaic);
        if mosaic.stream.planned == Some(now) {
            hold_bodies(world, &mosaic);
        }
    }
    #[cfg(feature = "gameplay")]
    super::ground::tell(world, &mut mosaic);
    if settings.is_none() && mosaic.cells.keys().all(|cell| mosaic.stream.is_in(*cell)) && is_edited(world) {
        info!("{} is a level like the others again", mosaic.level);
        #[cfg(feature = "render")]
        super::far::clear(world);
        #[cfg(feature = "net")]
        super::names::forget(world);
        // Everything around everybody is there.
        #[cfg(feature = "physics")]
        {
            let held: Vec<Entity> = world.query_filtered::<Entity, With<oxide_physics::Held>>().iter(world).collect();
            for entity in held {
                world.entity_mut(entity).remove::<oxide_physics::Held>();
            }
        }
        return;
    }
    world.insert_resource(mosaic);
}

/// The settings changed in the editor.
fn follow_settings(world: &mut World, mosaic: &mut Mosaic, settings: &LargeWorld) {
    let cell_size = grid::fit(settings.cell_size);
    let resized = cell_size != mosaic.settings.cell_size;
    mosaic.settings = LargeWorld { cell_size, ..settings.clone() };
    if !resized {
        return;
    }
    mosaic.settle_all();
    #[cfg(feature = "render")]
    mosaic.stream.far.again(mosaic.cells.keys().copied());
    mosaic.stream.pinned.clear();
    look_again(world, mosaic);
}

fn loaded_roots(world: &World, mosaic: &Mosaic) -> HashSet<u64> {
    let known = world.resource::<LevelObjects>();
    mosaic.cell_of.keys().copied().filter(|root| known.entity(*root).is_some_and(|entity| world.get::<Away>(entity).is_none())).collect()
}

/// The models of the level stay in memory while it is open: they are few, and they come back
/// all the time.
pub(crate) fn keep_models(world: &mut World, mosaic: &mut Mosaic) {
    #[cfg(feature = "physics")]
    {
        let models: HashSet<u32> = mosaic.index.objects().filter_map(|object| object.model).collect();
        crate::collision::ahead(world, models.into_iter().map(|model| mosaic.index.word(model).to_owned()));
    }
    let (Some(server), assets) = (world.get_resource::<AssetServer>(), world.get_resource::<crate::assets::ProjectAssets>()) else { return };
    let models: HashSet<u32> = mosaic.index.objects().filter_map(|object| object.model).collect();
    let path = |model: &str| assets.map_or_else(|| model.to_owned(), |assets| assets.versioned(model));
    let scene = |model: u32| server.load::<bevy::world_serialization::WorldAsset>(bevy::gltf::GltfAssetLabel::Scene(0).from_asset(path(mosaic.index.word(model)))).untyped();
    let handles = models.into_iter().filter(|model| crate::instances::is_instantiable(mosaic.index.word(*model))).map(scene).collect();
    mosaic.stream.models = handles;
}

type Cameras = (With<Camera3d>, Without<EditorOnly>, Without<EditorCamera>);

/// The cameras of the game that draw on the window.
fn game_cameras(world: &mut World) -> Vec<(Entity, String, Vec3)> {
    world
        .query_filtered::<(Entity, &Camera, &GlobalTransform, Option<&bevy::camera::RenderTarget>, Option<&Name>), Cameras>()
        .iter(world)
        .filter(|(_, camera, _, target, _)| camera.is_active && target.is_none_or(|target| matches!(target, bevy::camera::RenderTarget::Window(_))))
        .map(|(entity, _, at, _, called)| (entity, called.map_or_else(|| "Camera".to_owned(), |name| name.as_str().to_owned()), at.translation()))
        .collect()
}

/// Where the world is looked at from: the camera of the editor, or those of the game.
#[cfg(feature = "terrain")]
pub(crate) fn viewers(world: &mut World) -> Vec<Vec3> {
    if world.get_resource::<EditorState>().is_some_and(|state| !state.playing || state.ejected) {
        return world.query_filtered::<&Transform, With<EditorCamera>>().iter(world).map(|at| at.translation).collect();
    }
    game_cameras(world).into_iter().map(|(.., at)| at).collect()
}

/// Who the world is loaded around now. `all`: the level is about to be one like the others,
/// and all of it is wanted.
fn find_around(world: &mut World, mosaic: &mut Mosaic, now: f32, all: bool) {
    let mut found: Vec<(Entity, String, Vec3, f32)> = Vec::new();
    let range = mosaic.settings.loading_range.max(0.0);
    let from_the_editor = world.get_resource::<EditorState>().is_some_and(|state| !state.playing || state.ejected);
    if from_the_editor {
        let wider = world.resource::<MosaicSettings>().editor_range;
        let range = if all { 1.0e6 } else if wider > 0.0 { wider } else { range };
        found.extend(world.query_filtered::<(Entity, &Transform), With<EditorCamera>>().iter(world).map(|(entity, at)| (entity, "Editor Camera".to_owned(), at.translation, range)));
    } else {
        let name = |name: Option<&Name>, or: &str| name.map_or_else(|| or.to_owned(), |name| name.as_str().to_owned());
        found.extend(game_cameras(world).into_iter().map(|(entity, called, at)| (entity, called, at, range)));
        #[cfg(feature = "gameplay")]
        found.extend(
            world
                // Of those who play at another machine that one takes care, and the server.
                .query_filtered::<(Entity, &GlobalTransform, Option<&Name>), (With<oxide_gameplay::flow::PlayerPawn>, Without<oxide_net::Copied>)>()
                .iter(world)
                .map(|(entity, at, called)| (entity, name(called, "Player"), at.translation(), range)),
        );
        found.extend(
            world
                .query_filtered::<(Entity, &GlobalTransform, &StreamingSource, Option<&Name>), Without<EditorOnly>>()
                .iter(world)
                .map(|(entity, at, source, called)| (entity, name(called, "Streaming Source"), at.translation(), if source.range > 0.0 { source.range } else { range })),
        );
    }
    let elapsed = world.resource::<Time<Real>>().delta_secs();
    let mut was = EntityHashMap::default();
    let squeeze = mosaic.stream.squeeze;
    let mut around: Vec<Around> = found
        .into_iter()
        .map(|(entity, name, at, range)| {
            let before = mosaic.stream.was.get(&entity).copied();
            let velocity = match before {
                Some((before, velocity)) if elapsed > 0.0 => {
                    let moved = (at - before).truncate();
                    // Who jumps elsewhere is not going there fast.
                    if moved.length() > 50.0f32.max(velocity.length() * elapsed * 4.0) { Vec2::ZERO } else { velocity.lerp(moved / elapsed, 0.2) }
                }
                Some((_, velocity)) => velocity,
                None => Vec2::ZERO,
            };
            // Somebody who jumped is looked at again at once.
            if before.is_none_or(|(before, _)| before.distance(at) > 50.0) {
                mosaic.stream.planned = None;
            }
            was.insert(entity, (at, velocity));
            Around { entity, name, source: Source { at: [at.x, at.y], velocity: velocity.into(), range: range * squeeze }, kept: false }
        })
        .collect();
    // After the camera: the first is who looks.
    if from_the_editor {
        let places = mosaic.stream.kept.iter().zip(1..);
        around.extend(places.map(|(at, number)| Around {
            entity: Entity::PLACEHOLDER,
            name: format!("Kept Loaded {number}"),
            source: Source { at: *at, velocity: [0.0; 2], range: range * squeeze },
            kept: true,
        }));
    }
    mosaic.stream.around = around;
    mosaic.stream.was = was;
    mosaic.stream.pinned.retain(|_, until| *until > now);
}

fn rules(mosaic: &Mosaic) -> Rules {
    Rules { side: mosaic.settings.cell_size, ahead: mosaic.settings.look_ahead.clamp(0.0, 10.0), ..Rules::default() }
}

struct Existing<'a>(&'a HashMap<Cell, Vec<u64>>);

impl Cells for Existing<'_> {
    fn has(&self, cell: Cell) -> bool {
        self.0.contains_key(&cell)
    }

    fn count(&self) -> usize {
        self.0.len()
    }

    fn each(&self, look: &mut dyn FnMut(Cell)) {
        self.0.keys().copied().for_each(look);
    }
}

fn make_plan(world: &mut World, mosaic: &mut Mosaic, now: f32, all: bool) {
    if mosaic.stream.planned.is_some_and(|planned| now >= planned && now - planned < EVERY) {
        return;
    }
    mosaic.stream.planned = Some(now);
    let limit = world.resource::<MosaicSettings>().max_objects as usize;
    let loaded_objects = world.resource::<LevelObjects>().len().saturating_sub(world.query_filtered::<(), With<Away>>().iter(world).len());
    let stream = &mut mosaic.stream;
    // The range gives way a little at a time, and comes back when there is room.
    stream.squeeze = if all || limit == 0 {
        1.0
    } else if loaded_objects > limit {
        (stream.squeeze * 0.97).max(0.1)
    } else if loaded_objects < limit * 4 / 5 {
        (stream.squeeze * 1.01).min(1.0)
    } else {
        stream.squeeze
    };
    let rules = rules(mosaic);
    let sources: Vec<Source> = mosaic.stream.around.iter().map(|around| around.source).collect();
    let loaded: std::collections::HashMap<Cell, ()> =
        mosaic.stream.states.iter().filter(|(_, state)| !matches!(state, State::Leaving(_))).map(|(cell, _)| (*cell, ())).collect();
    let steps = mosaic.cells.keys().map(|cell| cell.step + 1).max().unwrap_or(0);
    let mut plan = plan(&sources, &rules, &Existing(&mosaic.cells), steps, &loaded);
    // Nobody to load around: what is there stays. So does what the gizmo is moving.
    let dragged = world.get_resource::<GizmoDrag>().is_some_and(GizmoDrag::is_active);
    if sources.is_empty() || dragged {
        plan.unload.clear();
    }
    let mut kept: HashSet<Cell> = mosaic.stream.pinned.keys().copied().collect();
    if is_edited(world) {
        // What is selected does not go away under the hands of who works on it.
        let selected = &world.resource::<EditorState>().selection;
        let numbers = selected.iter().rev().filter_map(|entity| owner(world, *entity));
        let cells = numbers.filter_map(|number| mosaic.cell_of.get(&mosaic.index.root_of(number)).copied());
        let mut selected: Vec<Cell> = Vec::new();
        for cell in cells {
            if selected.len() >= A_FEW {
                break;
            }
            if !selected.contains(&cell) {
                selected.push(cell);
            }
        }
        kept.extend(selected);
    }
    #[cfg(feature = "net")]
    kept.extend(super::online::kept(world, mosaic, now));
    for cell in &kept {
        if mosaic.cells.contains_key(cell) && !loaded.contains_key(cell) && !plan.load.iter().any(|(other, _)| other == cell) {
            // After what is near somebody.
            plan.load.push((*cell, Want { source: 0, distance: 0.0, urgency: f32::MAX }));
        }
    }
    plan.unload.retain(|cell| !kept.contains(cell));
    // A cell that is no longer in the level: its objects moved or were deleted.
    let gone: Vec<Cell> = loaded.keys().filter(|cell| !mosaic.cells.contains_key(*cell)).copied().collect();
    for cell in plan.unload.into_iter().chain(gone) {
        #[allow(unused_mut)]
        let mut roots = mosaic.cells.get(&cell).cloned().unwrap_or_default();
        #[cfg(feature = "net")]
        super::online::keep_guests(world, mosaic, &mut roots);
        mosaic.stream.states.insert(cell, State::Leaving(roots));
    }
    mosaic.stream.wanted = plan.load;
    if !dragged {
        leave_alone(world, mosaic, &kept);
    }
}

/// Hierarchies that are there without their cell go away, unless the cell is about to come.
fn leave_alone(world: &mut World, mosaic: &mut Mosaic, kept: &HashSet<Cell>) {
    let wanted: HashSet<Cell> = mosaic.stream.wanted.iter().map(|(cell, _)| *cell).collect();
    let mut alone = Vec::new();
    let mut strays = std::mem::take(&mut mosaic.stream.strays);
    strays.retain(|root| {
        // With its cell it comes and goes as the others do.
        let Some(cell) = mosaic.cell_of.get(root).filter(|cell| !mosaic.stream.states.contains_key(*cell)) else { return false };
        let is_there = world.resource::<LevelObjects>().entity(*root).is_some_and(|entity| world.get::<Away>(entity).is_none());
        let stays = wanted.contains(cell) || kept.contains(cell);
        if is_there && !stays {
            alone.push(*root);
        }
        is_there && stays
    });
    mosaic.stream.strays = strays;
    if !alone.is_empty() {
        unload(world, mosaic, &alone);
    }
}

/// The object of the level that `entity` is, or is a piece of.
pub(crate) fn owner(world: &World, entity: Entity) -> Option<u64> {
    let mut entity = entity;
    for _ in 0..64 {
        if let Some(number) = world.get::<LevelObject>(entity) {
            return Some(number.0);
        }
        entity = world.get::<ChildOf>(entity)?.parent();
    }
    None
}

/// The most urgent cells are read, on other threads.
fn read(world: &World, mosaic: &mut Mosaic, readers: usize) {
    let mut reading = mosaic.stream.states.values().filter(|state| matches!(state, State::Reading(_))).count();
    // Those read and not in the world yet: more would only take up memory.
    let arriving = mosaic.stream.states.values().filter(|state| matches!(state, State::Arriving(_))).count();
    let mut wanted = std::mem::take(&mut mosaic.stream.wanted);
    wanted.retain(|(cell, _)| {
        // What is going away comes back when it is all gone.
        if mosaic.stream.states.contains_key(cell) || reading >= readers || arriving + reading >= readers * 4 {
            return true;
        }
        let missing: Vec<u64> = mosaic.objects_of(*cell).into_iter().filter(|number| mosaic.is_missing(world, *number)).collect();
        let state = if missing.is_empty() {
            State::In
        } else {
            reading += 1;
            State::Reading(read_objects(world, mosaic.text_of(&missing), missing))
        };
        mosaic.stream.states.insert(*cell, state);
        false
    });
    mosaic.stream.wanted = wanted;
}

/// `order`: each object after the one it hangs from.
pub(super) fn read_objects(world: &World, text: level::TextOf, order: Vec<u64>) -> Task<Result<Vec<Read>, String>> {
    let (registry, server) = (world.resource::<AppTypeRegistry>().clone(), world.get_resource::<AssetServer>().cloned());
    AsyncComputeTaskPool::get().spawn(async move { read_text(&registry, server, &text.get()?, &order) })
}

fn read_text(registry: &AppTypeRegistry, server: Option<AssetServer>, text: &str, order: &[u64]) -> Result<Vec<Read>, String> {
    let scene = scene::deserialize_with(registry, server, text)?;
    let places: HashMap<u64, usize> = order.iter().enumerate().map(|(place, number)| (*number, place)).collect();
    let mut objects: Vec<Read> = scene
        .entities
        .into_iter()
        .map(|mut object| {
            let mut named = Vec::new();
            for component in &mut object.components {
                crate::actors::value::each_entity(&mut **component as &mut dyn PartialReflect, &mut |entity| {
                    if *entity != Entity::PLACEHOLDER {
                        named.push(*entity);
                    }
                });
            }
            (object, named)
        })
        .collect();
    objects.sort_by_key(|(object, _)| places.get(&object.entity.to_bits()).copied().unwrap_or(usize::MAX));
    Ok(objects)
}

/// The objects that were read are put in the world, those of the nearest cell first.
fn arrive(world: &mut World, mosaic: &mut Mosaic, end: Instant) {
    let rules = rules(mosaic);
    let sources: Vec<Source> = mosaic.stream.around.iter().map(|around| around.source).collect();
    let mut cells: Vec<(Cell, f32)> = Vec::new();
    for (cell, state) in &mut mosaic.stream.states {
        if let State::Reading(task) = state
            && let Some(read) = block_on(future::poll_once(task))
        {
            *state = match read {
                Ok(objects) => State::Arriving(objects.into_iter()),
                Err(err) => {
                    // Its text was good when the level was opened.
                    error!("large world: the cell {cell} cannot be read: {err}");
                    State::In
                }
            };
        }
        if matches!(state, State::Arriving(_)) {
            cells.push((*cell, why(*cell, &sources, &rules).map_or(f32::MAX, |want| want.urgency)));
        }
    }
    if cells.is_empty() {
        return;
    }
    cells.sort_by(|(a, x), (b, y)| x.total_cmp(y).then(a.cmp(b)));
    let mut kinds = Kinds::default();
    for (cell, _) in cells {
        loop {
            if Instant::now() >= end {
                return;
            }
            let Some(State::Arriving(objects)) = mosaic.stream.states.get_mut(&cell) else { break };
            let some: Vec<Read> = objects.by_ref().take(AT_ONCE).collect();
            if some.is_empty() {
                mosaic.stream.states.insert(cell, State::In);
                break;
            }
            put(world, mosaic, some, &mut kinds);
        }
    }
}

pub(super) fn put(world: &mut World, mosaic: &mut Mosaic, objects: Vec<Read>, kinds: &mut Kinds) {
    let mut map: EntityHashMap<Entity> = EntityHashMap::default();
    let mut scene = DynamicWorld::default();
    let known = world.resource::<LevelObjects>();
    for (object, named) in objects {
        // One that is nobody any more was deleted, or destroyed by play: neither its cell nor
        // who names it brings it back.
        let Some(entity) = known.entity(object.entity.to_bits()) else { continue };
        map.insert(object.entity, entity);
        map.extend(named.into_iter().filter_map(|key| Some((key, known.entity(key.to_bits())?))));
        scene.entities.push(object);
    }
    let registry = world.resource::<AppTypeRegistry>().clone();
    if let Err(err) = scene.write_to_world_with(world, &mut map, &registry.read()) {
        error!("large world: some objects cannot be loaded: {err}");
    }
    let objects: Vec<(u64, Entity)> = scene.entities.iter().map(|object| (object.entity.to_bits(), map[&object.entity])).collect();
    for (_, entity) in &objects {
        world.entity_mut(*entity).remove::<Away>();
    }
    scene::link_children(world, &scene, &map);
    place(world, &objects);
    #[cfg(feature = "physics")]
    for (_, entity) in &objects {
        // What it stands on may come after it.
        let moves = world.get::<oxide_physics::RigidBody>(*entity) == Some(&oxide_physics::RigidBody::Dynamic);
        if moves || world.get::<oxide_physics::CharacterController>(*entity).is_some() {
            world.entity_mut(*entity).insert(oxide_physics::Held);
        }
    }
    #[cfg(feature = "net")]
    crate::net::name_objects_of_the_level(world, &mosaic.level, &objects);
    for (_, entity) in &objects {
        if world.get::<crate::actors::Actor>(*entity).is_some()
            && let Err(err) = crate::actors::instance::make(world, *entity)
        {
            error!("large world: {err}");
        }
    }
    #[cfg(feature = "gameplay")]
    if !is_edited(world) {
        #[cfg(feature = "net")]
        crate::net::name_parts(world);
        // What play did to them before they went away.
        #[allow(unused_mut)]
        let mut all: Vec<Entity> = objects.iter().flat_map(|(_, entity)| with_its_pieces(world, *entity)).collect();
        #[cfg(feature = "net")]
        if objects.iter().any(|(_, entity)| world.get::<crate::actors::Actor>(*entity).is_some()) {
            crate::net::take_gone_pieces(world, &mut all);
        }
        if oxide_gameplay::save::arrive(world, &all) > 0 {
            place(world, &objects);
        }
    }
    #[cfg(feature = "net")]
    super::hung::hang_back(world, &mut mosaic.stream.hung);
    mosaic.is_clean(world, objects, kinds);
}

/// Whoever looks before the end of the frame finds them where they are. Each comes after the
/// one it hangs from.
fn place(world: &mut World, objects: &[(u64, Entity)]) {
    for (_, entity) in objects {
        let parent = world.get::<ChildOf>(*entity).and_then(|parent| world.get::<GlobalTransform>(parent.parent()).copied()).unwrap_or_default();
        if let Some(at) = world.get::<Transform>(*entity).copied()
            && let Some(mut place) = world.get_mut::<GlobalTransform>(*entity)
        {
            *place = parent * at;
        }
    }
}

/// An object of the level, and what hangs from it that is not one.
#[cfg(feature = "gameplay")]
fn with_its_pieces(world: &World, object: Entity) -> Vec<Entity> {
    let mut all = vec![object];
    let mut next = 0;
    while next < all.len() {
        let children = world.get::<Children>(all[next]).into_iter().flat_map(|children| children.iter());
        all.extend(children.filter(|child| world.get::<LevelObject>(*child).is_none()));
        next += 1;
    }
    all
}

/// The cells nobody is near any more are emptied, a few objects at a time.
fn leave(world: &mut World, mosaic: &mut Mosaic, end: Instant) {
    let leaving: Vec<Cell> = mosaic.stream.states.iter().filter(|(_, state)| matches!(state, State::Leaving(_))).map(|(cell, _)| *cell).collect();
    for cell in leaving {
        loop {
            // At least some every frame, however busy it is: memory is given back too.
            let Some(State::Leaving(roots)) = mosaic.stream.states.get_mut(&cell) else { break };
            let some = roots.split_off(roots.len().saturating_sub(AT_ONCE));
            if some.is_empty() {
                mosaic.stream.states.remove(&cell);
                break;
            }
            unload(world, mosaic, &some);
            if Instant::now() >= end {
                return;
            }
        }
    }
}

/// Takes these hierarchies out of the world. In the editor their changes stay.
fn unload(world: &mut World, mosaic: &mut Mosaic, roots: &[u64]) {
    // Of a match that is somebody else's nothing is remembered: the server says how it is when
    // one is back.
    #[cfg(feature = "net")]
    if super::online::is_a_client(world) {
        empty(world, mosaic, roots, false);
        return;
    }
    let mut roots = roots.to_vec();
    if is_edited(world) {
        // What was put under them since the level was last looked at goes along with them.
        let known = world.resource::<LevelObjects>();
        let below: Vec<Entity> = with_all_below(world, roots.iter().filter_map(|root| known.entity(*root)).collect());
        let below: Vec<Entity> = below.into_iter().filter(|entity| scene::is_scene_entity(world, *entity)).collect();
        crate::numbers::give(world, &below);
        let below = below.into_iter().filter_map(|entity| Some(world.get::<LevelObject>(entity)?.0));
        let numbers: HashSet<u64> = roots.iter().flat_map(|root| mosaic.index.with_descendants(*root)).chain(below).collect();
        let numbers: Vec<u64> = numbers.into_iter().collect();
        if let Err(err) = level::take_in(world, mosaic, Some(&numbers)) {
            // Better too much in the world than a change lost.
            if !std::mem::replace(&mut mosaic.stream.stuck, true) {
                error!("large world: some objects stay loaded, their changes cannot be written: {err}");
            }
            mosaic.stream.strays.extend(roots);
            return;
        }
    } else {
        // Who walked or was pushed away is where it is now, and not where it was placed.
        for root in &roots {
            let Some(at) = world.resource::<LevelObjects>().entity(*root).and_then(|entity| world.get::<GlobalTransform>(entity)) else { continue };
            let cell = mosaic.cell_at(*root, at.translation().truncate().into());
            if mosaic.cell_of.get(root) != Some(&cell) {
                mosaic.stands_in(*root, cell);
            }
        }
    }
    // What is in a cell that is there stays there, and what somebody is near to stays with them
    // also where the level has nothing: its cell comes now.
    let played = !is_edited(world);
    let (rules, sources) = (rules(mosaic), mosaic.stream.around.iter().map(|around| around.source).collect::<Vec<_>>());
    let stream = &mut mosaic.stream;
    roots.retain(|root| {
        let Some(cell) = mosaic.cell_of.get(root) else { return false };
        match stream.states.get(cell) {
            Some(State::In | State::Arriving(_) | State::Reading(_)) => false,
            None if played && why(*cell, &sources, &rules).is_some() => {
                stream.strays.push(*root);
                false
            }
            _ => true,
        }
    });
    #[cfg(feature = "render")]
    if played {
        super::far::leave(world, mosaic, &roots);
    }
    empty(world, mosaic, &roots, played);
    if played && !remembers(world) {
        // Nobody knows where they had gone: they are where the level has them, and there it
        // may be somebody's turn to see them.
        let mut there = HashSet::default();
        for root in roots {
            #[cfg(feature = "render")]
            mosaic.index.with_descendants(root).into_iter().for_each(|number| mosaic.stream.far.is_back(number));
            let Some(home) = mosaic.home_of(root).filter(|home| mosaic.cell_of.get(&root) != Some(home)) else { continue };
            mosaic.stands_in(root, home);
            if mosaic.stream.is_in(home) {
                there.insert(home);
            }
        }
        if let (_, Some(err)) = bring_cells(world, mosaic, there) {
            error!("large world: some objects are not back in their place: {err}");
        }
    }
}

/// Whether what play did to an object that leaves is there when it comes back.
fn remembers(world: &World) -> bool {
    #[cfg(feature = "gameplay")]
    return oxide_gameplay::save::remembers(world);
    #[cfg(not(feature = "gameplay"))]
    {
        let _ = world;
        false
    }
}

/// These entities and all that hangs from them, each after the one it hangs from.
pub(super) fn with_all_below(world: &World, mut entities: Vec<Entity>) -> Vec<Entity> {
    let mut next = 0;
    while next < entities.len() {
        entities.extend(world.get::<Children>(entities[next]).into_iter().flat_map(|children| children.iter()));
        next += 1;
    }
    entities
}

/// These hierarchies are not there any more: of each of their objects the entity stays.
/// `remember`: what play did to them is kept for when they come back.
pub(super) fn empty(world: &mut World, mosaic: &mut Mosaic, roots: &[u64], remember: bool) {
    let known = world.resource::<LevelObjects>();
    #[allow(unused_mut)]
    let mut all = with_all_below(world, roots.iter().filter_map(|root| known.entity(*root)).collect());
    #[cfg(feature = "net")]
    if remember {
        super::hung::let_go(world, mosaic, &mut all);
    }
    #[cfg(feature = "gameplay")]
    if remember {
        #[cfg(all(feature = "net", feature = "tarsia"))]
        crate::net::scripts::write_down(world, Some(&all));
        oxide_gameplay::save::leave(world, &all);
    }
    let _ = remember;
    #[cfg(feature = "render")]
    let edited = is_edited(world);
    // The match does not take away what nobody is near.
    #[cfg(feature = "net")]
    crate::net::replacing(world, true);
    let mut instances = Vec::new();
    let mut pieces = Vec::new();
    // From the leaves: who loses its children first does not take them along.
    for entity in all.into_iter().rev() {
        instances.extend(world.get::<WorldInstance>(entity).map(|instance| **instance));
        match world.get::<LevelObject>(entity).copied() {
            Some(object) => {
                world.entity_mut(entity).clear();
                world.entity_mut(entity).insert((object, Away));
                mosaic.forget_clean(object.0);
                if let Some(left) = &mut mosaic.stream.left {
                    left.insert(object.0);
                }
                #[cfg(feature = "render")]
                if edited {
                    mosaic.stream.far.is_back(object.0);
                }
            }
            None => pieces.push(entity),
        }
    }
    if let Some(mut spawner) = world.remove_resource::<WorldInstanceSpawner>() {
        for instance in instances {
            spawner.despawn_instance_sync(world, &instance);
        }
        world.insert_resource(spawner);
    }
    for piece in pieces {
        if let Ok(piece) = world.get_entity_mut(piece) {
            piece.despawn();
        }
    }
    #[cfg(feature = "net")]
    crate::net::replacing(world, false);
}

/// What the editor names in a request, or drags, is there when it is needed.
fn bring_to_edit(world: &mut World, entities: &[Entity]) {
    if is_edited(world)
        && let Err(err) = bring(world, entities)
    {
        error!("large world: an object that is needed cannot be loaded: {err}");
    }
}

/// These objects are needed now, by an edit: they are loaded before going on. What is in their
/// cells comes with them and stays for a while; but of objects in every corner of the world
/// they alone come, and leave when the edit is over. Returns how many objects arrived.
pub(crate) fn bring(world: &mut World, entities: &[Entity]) -> Result<usize, String> {
    let away: Vec<u64> = entities.iter().filter(|entity| world.get::<Away>(**entity).is_some()).filter_map(|entity| Some(world.get::<LevelObject>(*entity)?.0)).collect();
    if away.is_empty() {
        return Ok(0);
    }
    let Some(mut mosaic) = world.remove_resource::<Mosaic>() else { return Ok(0) };
    let roots: HashSet<u64> = away.iter().map(|number| mosaic.index.root_of(*number)).collect();
    let mut cells: HashSet<Cell> = roots.iter().filter_map(|root| mosaic.cell_of.get(root).copied()).collect();
    let mut alone = Vec::new();
    // Those of the last edits count too: a value written in a thousand objects is a thousand edits.
    let others = mosaic.stream.pinned.keys().filter(|cell| !cells.contains(*cell)).count();
    if cells.len() + others <= A_FEW {
        let now = world.resource::<Time<Real>>().elapsed_secs();
        for cell in &cells {
            mosaic.stream.pin(*cell, now + PINNED);
        }
    } else {
        // The cells that are on their way arrive whole.
        cells.retain(|cell| mosaic.stream.states.contains_key(cell));
        alone.extend(roots.into_iter().filter(|root| mosaic.cell_of.get(root).is_some_and(|cell| !cells.contains(cell))));
    }
    let (count, failed) = bring_cells(world, &mut mosaic, cells);
    let more = bring_alone(world, &mut mosaic, alone);
    world.insert_resource(mosaic);
    let count = count + more?;
    failed.map_or(Ok(count), Err)
}

/// Loads these hierarchies now, without the rest of their cells. How many objects.
pub(super) fn bring_alone(world: &mut World, mosaic: &mut Mosaic, roots: Vec<u64>) -> Result<usize, String> {
    let missing: Vec<u64> = roots.iter().flat_map(|root| mosaic.index.with_descendants(*root)).filter(|number| mosaic.is_missing(world, *number)).collect();
    let (registry, server) = (world.resource::<AppTypeRegistry>().clone(), world.get_resource::<AssetServer>().cloned());
    let texts: Vec<_> = missing.chunks(READ_TOGETHER).map(|numbers| (mosaic.text_of(numbers), numbers)).collect();
    let read = ComputeTaskPool::get().scope(|scope| {
        for (text, numbers) in texts {
            let (registry, server) = (&registry, server.clone());
            scope.spawn(async move { read_text(registry, server, &text.get()?, numbers) });
        }
    });
    mosaic.stream.strays.extend(roots);
    // Their copies far away would stay where they were.
    #[cfg(feature = "render")]
    mosaic.stream.far.set_apart(missing.iter().copied());
    let mut kinds = Kinds::default();
    for objects in read {
        put(world, mosaic, objects?, &mut kinds);
    }
    Ok(missing.len())
}

/// Loads what is missing of these cells, now. How many objects, and what went wrong.
fn bring_cells(world: &mut World, mosaic: &mut Mosaic, cells: HashSet<Cell>) -> (usize, Option<String>) {
    let mut count = 0;
    let mut failed = None;
    let mut kinds = Kinds::default();
    for cell in cells {
        let missing: Vec<u64> = mosaic.objects_of(cell).into_iter().filter(|number| mosaic.is_missing(world, *number)).collect();
        let (registry, server) = (world.resource::<AppTypeRegistry>().clone(), world.get_resource::<AssetServer>().cloned());
        match mosaic.text_of(&missing).get().and_then(|text| read_text(&registry, server, &text, &missing)) {
            Ok(objects) => {
                count += objects.len();
                put(world, mosaic, objects, &mut kinds);
                mosaic.stream.states.insert(cell, State::In);
            }
            Err(err) => failed = Some(err),
        }
    }
    (count, failed)
}

/// Play is over, and the level is as its text says again. Of what was loaded all the time
/// `snapshot` puts back what changed. The rest goes away without leaving a trace, and comes
/// back from the text if somebody is near.
pub(crate) fn play_stopped(world: &mut World, snapshot: &mut DynamicWorld) {
    let Some(mut mosaic) = world.remove_resource::<Mosaic>() else { return };
    let Some(left) = mosaic.stream.left.take() else {
        // It is the game that opened it: the level that is edited is another one.
        world.insert_resource(mosaic);
        level::close(world);
        return;
    };
    let before: EntityHashSet = snapshot.entities.iter().map(|object| object.entity).collect();
    mosaic.settle_all();
    #[cfg(feature = "net")]
    mosaic.stream.hung.clear();
    // Each by itself: play may have put them under others, or taken them from where they hung.
    let known = world.resource::<LevelObjects>();
    let came = |number: &u64| known.entity(*number).is_some_and(|entity| world.get::<Away>(entity).is_none() && (left.contains(number) || !before.contains(&entity)));
    let new: Vec<u64> = mosaic.index.objects().map(|object| object.number).filter(came).collect();
    empty(world, &mut mosaic, &new, false);
    // The pieces of what went away went with it.
    let parents: EntityHashMap<Option<Entity>> = snapshot.entities.iter().map(|object| (object.entity, crate::play::parent_of(object))).collect();
    let went = |entity: Entity| {
        let mut at = Some(entity);
        for _ in 0..64 {
            let Some(entity) = at else { return false };
            if let Some(object) = world.get::<LevelObject>(entity) {
                return left.contains(&object.0);
            }
            at = parents.get(&entity).copied().flatten();
        }
        false
    };
    snapshot.entities.retain(|object| !went(object.entity));
    world.insert_resource(mosaic);
}

/// Play is over, and what was loaded all the time is as it was.
pub(crate) fn is_as_before_play(world: &mut World) {
    let Some(mut mosaic) = world.remove_resource::<Mosaic>() else { return };
    // Who was destroyed is of the level all the same: it comes back from the text.
    let known = world.resource::<LevelObjects>();
    let destroyed: Vec<u64> = mosaic.index.objects().map(|object| object.number).filter(|number| known.entity(*number).is_none()).collect();
    for number in destroyed {
        mosaic.forget_clean(number);
        world.spawn((LevelObject(number), Away));
    }
    look_again(world, &mut mosaic);
    #[cfg(feature = "render")]
    {
        mosaic.stream.far.all_back();
        // What an edit has loaded alone is still there without its cell.
        let alone: Vec<u64> = mosaic.stream.strays.iter().flat_map(|root| mosaic.index.with_descendants(*root)).collect();
        mosaic.stream.far.set_apart(alone);
    }
    world.insert_resource(mosaic);
}

/// A saved world was opened. What play had moved stands where it was left, also while it is
/// not loaded; and from afar one does not see what is `gone`, hidden or elsewhere.
#[cfg(feature = "net")]
pub(crate) fn follow_what_was_left(world: &mut World, gone: &[u64]) {
    let hung = super::hung::wait(world);
    let Some(mut mosaic) = world.remove_resource::<Mosaic>() else { return };
    mosaic.stream.hung = hung;
    let mut apart = gone.to_vec();
    let mut moved: Vec<(u64, Vec2)> = Vec::new();
    for saved in world.resource::<oxide_gameplay::save::LeftBehind>().iter() {
        let Some(number) = super::names::from_a_save(world, &saved.id).and_then(|entity| world.get::<LevelObject>(entity)).map(|object| object.0) else { continue };
        let value = |path: &str| saved.components.get(path);
        let at = value(Transform::type_path()).and_then(|place| serde_json::from_value::<[f32; 3]>(place.get("translation")?.clone()).ok());
        if let Some([x, y, _]) = at {
            moved.push((number, Vec2::new(x, y)));
        }
        if at.is_some() || value(Visibility::type_path()).is_some() {
            apart.push(number);
        }
    }
    for (number, at) in moved {
        if mosaic.cell_of.contains_key(&number) {
            mosaic.stands_in(number, mosaic.cell_at(number, at.into()));
        }
    }
    #[cfg(feature = "render")]
    {
        let apart = apart.into_iter().flat_map(|number| mosaic.index.with_descendants(number)).collect::<Vec<_>>();
        mosaic.stream.far.set_apart(apart);
    }
    world.insert_resource(mosaic);
}

/// Assets have other names: what was being read has the old ones, and is read again.
pub(super) fn read_again(world: &World, mosaic: &mut Mosaic) {
    if mosaic.stream.count().1 > 0 {
        look_again(world, mosaic);
    }
}

/// Which cells are there, from the objects that are.
fn look_again(world: &World, mosaic: &mut Mosaic) {
    let loaded = loaded_roots(world, mosaic);
    mosaic.stream.states.clear();
    for (cell, roots) in &mosaic.cells {
        if roots.iter().all(|root| loaded.contains(root)) && !mosaic.objects_of(*cell).into_iter().any(|number| mosaic.is_missing(world, number)) {
            mosaic.stream.states.insert(*cell, State::In);
        }
    }
    // In a cell that is there in part the rest is read, if it is wanted; if not, what there is
    // of it leaves.
    mosaic.stream.strays = loaded.into_iter().filter(|root| mosaic.cell_of.get(root).is_some_and(|cell| !mosaic.stream.states.contains_key(cell))).collect();
    mosaic.stream.planned = None;
}

/// A body or a character moves when all that is around it is there, and stops before it goes.
/// For who plays here everybody waits ([`hold`]), but in a match nobody waits for another: who
/// arrives where nothing is loaded stays there until it is.
#[cfg(feature = "physics")]
fn hold_bodies(world: &mut World, mosaic: &Mosaic) {
    use oxide_physics::{CharacterController, Held, RigidBody};
    type Moves = (Entity, Option<&'static RigidBody>, Has<CharacterController>, Has<oxide_net::Copied>, Option<&'static oxide_net::ObjectId>, Has<oxide_net::OnlyHere>, &'static GlobalTransform, Has<Held>);
    let side = mosaic.settings.cell_size;
    let steps = mosaic.cells.keys().map(|cell| cell.step + 1).max().unwrap_or(0);
    let is_there = |cell: Cell| !mosaic.cells.contains_key(&cell) || mosaic.stream.is_in(cell);
    let (is_a_client, waits_alone) = (is_a_client(world), is_serving(world));
    #[cfg(feature = "gameplay")]
    let players: EntityHashSet = world.query_filtered::<Entity, With<oxide_gameplay::flow::PlayerPawn>>().iter(world).collect();
    #[cfg(not(feature = "gameplay"))]
    let players = EntityHashSet::default();
    let mut solid: HashMap<Cell, bool> = HashMap::default();
    let mut changed = Vec::new();
    // Also what was made during play, and lies on something that is about to go.
    for (entity, body, character, copied, id, only_here, place, held) in world.query_filtered::<Moves, (Without<EditorOnly>, Or<(With<RigidBody>, With<CharacterController>)>)>().iter(world) {
        if !character && body != Some(&RigidBody::Dynamic) {
            continue;
        }
        let at: [f32; 2] = place.translation().truncate().into();
        let firm = if copied {
            // The server moves it, and says where it is.
            true
        } else if players.contains(&entity) {
            !waits_alone || (0..steps).flat_map(|step| Cell::around(at, 0.0, step, side)).all(is_there)
        } else if is_a_client && !only_here && id.is_some_and(|id| !id.is_made()) {
            // An object of the level: the server says in a moment.
            false
        } else {
            *solid.entry(Cell::of(at, 0.0, side)).or_insert_with(|| (0..steps).flat_map(|step| Cell::around(at, side, step, side)).all(is_there))
        };
        if held == firm {
            changed.push((entity, firm));
        }
    }
    for (entity, firm) in changed {
        let mut entity = world.entity_mut(entity);
        if firm {
            entity.remove::<Held>();
        } else {
            entity.insert(Held);
        }
    }
}

#[cfg(all(feature = "physics", feature = "net"))]
use super::online::{is_a_client, is_serving};

/// Played alone, there are no others.
#[cfg(all(feature = "physics", not(feature = "net")))]
fn is_a_client(_: &World) -> bool {
    false
}

#[cfg(all(feature = "physics", not(feature = "net")))]
fn is_serving(_: &World) -> bool {
    false
}

/// Nobody moves while what is around a player is not there.
#[cfg(feature = "physics")]
fn hold(world: &mut World, mosaic: &Mosaic) {
    let edited = is_edited(world);
    let Some(settings) = world.query_filtered::<Entity, With<LargeWorld>>().iter(world).next() else { return };
    let side = mosaic.settings.cell_size;
    let missing = !edited
        && ((mosaic.stream.opening && !mosaic.stream.around.is_empty())
            || !is_serving(world) && mosaic.stream.around.iter().any(|around| {
                let steps = mosaic.cells.keys().map(|cell| cell.step + 1).max().unwrap_or(0);
                (0..steps).flat_map(|step| Cell::around(around.source.at, 0.0, step, side)).any(|cell| mosaic.cells.contains_key(&cell) && !mosaic.stream.is_in(cell))
            }));
    if let Some(mut waits) = world.get_resource_mut::<oxide_physics::PhysicsWaits>() {
        if missing {
            waits.wait_for(settings);
        } else {
            waits.arrived(settings);
        }
    }
}

