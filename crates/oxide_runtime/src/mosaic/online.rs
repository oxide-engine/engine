//! A large world with several players: who is told of what.
//!
//! Every machine loads what is near who plays there. The server has what is near anybody, and
//! talks to each of the others only of what they said they have, so what a machine receives
//! does not grow with the world:
//!
//! - a client says which cells are in its world and which went away ([`Have`]). It is told of
//!   the objects of a cell for as long as it has it;
//! - an object that walked or was pushed near a client, from a cell that it does not have, is
//!   its **guest**: the server says so ([`Guests`]), the client loads that object alone and
//!   answers that it is there. When it goes away again the server says that too;
//! - what is made during play is told to who is near it. The characters of the players, and
//!   what is always loaded, to everybody.
//!
//! What the server takes for near is around the character of the player and around what the
//! client says it sees, as far as the level loads: nobody can ask for the whole world.

use bevy::ecs::world::EntityWorldMut;
use bevy::platform::collections::{HashMap, HashSet};
use bevy::prelude::*;
use bevy::tasks::{Task, block_on, futures_lite::future};
use oxide_gameplay::flow::PlayerPawn;
use oxide_gameplay::online::RemotePlayer;
use oxide_gameplay::prelude::{ControlledBy, Controls};
use oxide_mosaic::Cell;
use oxide_net::online::replicon::client::confirm_history::ConfirmHistory;
use oxide_net::online::replicon::prelude::*;
use oxide_net::online::replicon::server::server_tick::ServerTick;
use oxide_net::online::replicon::server::visibility::{client_visibility::ClientVisibility, filters_mask::FilterBit, registry::FilterRegistry};
use oxide_net::online::replicon::shared::replication::registry::{ReplicationRegistry, ctx::DespawnCtx, despawn};
use oxide_net::online::{MatchLevel, Session, SessionState};
use oxide_net::{Made, ObjectId, Role};
use serde::{Deserialize, Serialize};

use super::level::{Kinds, Mosaic};
use super::stream::{self, Read, State};
use super::{AlwaysLoaded, Away};
use crate::net::GoneObjects;
use crate::numbers::{LevelObject, LevelObjects};

/// From a client: what changed of what it has.
#[derive(Event, Serialize, Deserialize, Clone, Debug, Default)]
struct Have {
    /// Of the level, in the match.
    generation: u32,
    /// The cells that are in its world since now, and those that are not any more.
    came: Vec<Cell>,
    went: Vec<Cell>,
    /// Objects that are there without their cell.
    guests: Vec<u64>,
    /// Around where it loads the world, when it changed: a point on the ground, and how far.
    around: Option<Vec<[f32; 3]>>,
}

/// To a client: objects of cells that it does not have are near it, or not any more.
#[derive(Event, Serialize, Deserialize, Clone, Debug, Default)]
struct Guests {
    generation: u32,
    come: Vec<u64>,
    go: Vec<u64>,
}

/// What hides an entity from a client: that it is far from it.
#[derive(Resource)]
struct IsFar(FilterBit);

/// How often it is looked at again who is told of what (s). Of what is new, at every state.
const EVERY: f32 = 0.1;
/// How long the server keeps a cell after a client said that it went (s): what is in it is
/// hidden from that client before it is gone.
const AFTERWARDS: f32 = 1.0;
/// Who is told of something is told until it is this many times farther.
const KEEP: f32 = 1.15;
/// The places around which a client can say that it sees, and the cells it can have.
const MOST_PLACES: usize = 4;
const MOST_CELLS: usize = 20_000;

pub(crate) fn plugin(app: &mut App) {
    let world = app.world_mut();
    let bit = world.resource_scope(|world, mut filters: Mut<FilterRegistry>| {
        world.resource_scope(|world, mut registry: Mut<ReplicationRegistry>| {
            registry.despawn = let_go;
            filters.register_scope::<Entity>(world, &mut registry, ScopeLifetime::WhileVisible)
        })
    });
    app.insert_resource(IsFar(bit))
        .init_resource::<Asked>()
        .add_client_event::<Have>(Channel::Ordered)
        .add_server_event::<Guests>(Channel::Ordered)
        .add_observer(who_joins)
        .add_observer(hear_what_they_have)
        .add_observer(hear_of_guests)
        .add_systems(PreUpdate, forget_what_is_gone.after(ClientSystems::Receive).before(super::MosaicSystems::Stream).run_if(is_client).run_if(resource_exists_and_changed::<GoneObjects>))
        .add_systems(PostUpdate, tell_who_is_near.before(ServerSystems::Send).run_if(in_state(ServerState::Running)).run_if(resource_changed::<ServerTick>));
}

fn is_client(role: Res<Role>) -> bool {
    *role == Role::Client
}

pub(super) fn is_a_client(world: &World) -> bool {
    world.get_resource::<Role>() == Some(&Role::Client)
}

pub(super) fn is_serving(world: &World) -> bool {
    world.get_resource::<Role>().is_some_and(|role| role.is_serving())
}

// ---- the server

/// On the server, on the entity of a client: what it has of the world.
#[derive(Component, Default)]
struct TheirWorld {
    generation: u32,
    cells: HashSet<Cell>,
    /// Those that went, and when.
    went: HashMap<Cell, f32>,
    /// Those that went and it was not told yet that it does not hear of them any more. If they
    /// come back before, what is in them is as in the level again: it has to be told anew.
    unsaid: HashSet<Cell>,
    again: HashSet<Cell>,
    /// Whether it said that they are there.
    guests: HashMap<u64, bool>,
    around: Vec<[f32; 3]>,
    /// Something changed since it was looked at who is told of what.
    new: bool,
    /// Something is hidden from it.
    apart: bool,
}

impl TheirWorld {
    /// Whatever it says costs little: who is at the other end can be anybody.
    fn hear(&mut self, have: &Have, now: f32) {
        if self.generation != have.generation {
            *self = Self { generation: have.generation, apart: self.apart, ..default() };
        }
        self.new = true;
        for cell in have.went.iter().take(MOST_CELLS) {
            self.again.remove(cell);
            if self.cells.remove(cell) && self.went.len() < MOST_CELLS {
                self.went.insert(*cell, now);
                self.unsaid.insert(*cell);
            }
        }
        let room = MOST_CELLS.saturating_sub(self.cells.len() + self.again.len());
        for cell in have.came.iter().filter(|cell| cell.step <= Cell::LAST_STEP).take(room) {
            if self.unsaid.contains(cell) {
                self.again.insert(*cell);
            } else {
                self.come(*cell);
            }
        }
        self.guests.extend(have.guests.iter().take(MOST_CELLS).map(|object| (*object, true)));
        if let Some(around) = &have.around {
            self.around = around.iter().filter(|place| place.iter().all(|value| value.is_finite())).take(MOST_PLACES).copied().collect();
        }
    }

    fn come(&mut self, cell: Cell) {
        self.cells.insert(cell);
        self.went.remove(&cell);
    }
}

/// Around where a client is told of what there is.
struct Near {
    /// Points on the ground, and how far from each.
    places: Vec<(Vec2, f32)>,
}

impl Near {
    /// `pawn`: where the character of the player is; `range`: how far the level is loaded.
    fn new(their: &TheirWorld, pawn: Option<Vec3>, range: f32) -> Self {
        let seen = their.around.iter().map(|[x, y, far]| (Vec2::new(*x, *y), far.clamp(0.0, range)));
        Self { places: pawn.map(|at| (at.truncate(), range)).into_iter().chain(seen).collect() }
    }

    fn has(&self, at: Vec2, stretch: f32) -> bool {
        self.places.iter().any(|(place, range)| place.distance_squared(at) <= (range * stretch) * (range * stretch))
    }

    /// A cell that a client could have loaded, with what it finds on the way of who goes fast.
    fn can_have(&self, cell: Cell, side: f32) -> bool {
        self.places.iter().any(|(place, range)| cell.distance((*place).into(), side) <= range * 2.5 + side)
    }
}

/// Already before they are let in: who opens the level says what they have as they load it, and
/// that can arrive before that they are ready.
fn who_joins(joined: On<Add<ConnectedClient>>, mut commands: Commands) {
    commands.entity(joined.entity).insert(TheirWorld::default());
}

fn hear_what_they_have(have: On<FromClient<Have>>, time: Res<Time<Real>>, mosaic: Option<Res<Mosaic>>, mut clients: Query<&mut TheirWorld>) {
    // Of a level like the others there is nothing to say.
    if mosaic.is_none() {
        return;
    }
    if let Some(mut their) = have.client_id.entity().and_then(|client| clients.get_mut(client).ok()) {
        their.hear(&have.message, time.elapsed_secs());
    }
}

/// Who an entity is told to.
#[derive(Clone, Copy, Debug, PartialEq)]
enum To {
    Everybody,
    /// To who has this hierarchy of the level. It was placed in `home`, and is at `at` now.
    WhoHas { root: u64, home: Cell, at: Vec2 },
    WhoIsNear(Vec2),
}

type Link = (Option<&'static ChildOf>, Option<&'static LevelObject>, Has<Made>, Has<PlayerPawn>, Has<ControlledBy>, Has<AlwaysLoaded>, Option<&'static GlobalTransform>);

/// To whom an entity is told, from what it hangs from.
fn to_whom(entity: Entity, links: &Query<Link>, mosaic: &Mosaic) -> To {
    let (mut at, mut object, mut made, mut everybody) = (entity, None, false, false);
    let mut place = None;
    for _ in 0..64 {
        let Ok((parent, number, is_made, pawn, controlled, always, transform)) = links.get(at) else { break };
        object = object.or(number.map(|number| number.0));
        // Only of what is not of the level: its pieces go where it goes.
        made |= is_made && object.is_none();
        everybody |= pawn || controlled || always;
        place = transform.map(|transform| transform.translation().truncate());
        match parent {
            Some(parent) => at = parent.parent(),
            None => break,
        }
    }
    let Some(at) = place else { return To::Everybody };
    if let Some(number) = object {
        let root = mosaic.index.root_of(number);
        return mosaic.home_of(root).map_or(To::Everybody, |home| To::WhoHas { root, home, at });
    }
    if made && !everybody { To::WhoIsNear(at) } else { To::Everybody }
}

/// Before a state leaves: everybody hears only of what they have and of what is near them.
#[allow(clippy::type_complexity, clippy::too_many_arguments)]
fn tell_who_is_near(
    is_far: Res<IsFar>,
    level: Res<MatchLevel>,
    mosaic: Option<Res<Mosaic>>,
    known: Option<Res<LevelObjects>>,
    time: Res<Time<Real>>,
    mut looked: Local<f32>,
    mut clients: Query<(Entity, &mut ClientVisibility, &mut TheirWorld)>,
    added: Query<Entity, Added<Replicated>>,
    replicated: Query<Entity, With<Replicated>>,
    links: Query<Link>,
    players: Query<(&RemotePlayer, &Controls)>,
    places: Query<&GlobalTransform>,
    mut commands: Commands,
) {
    let bit = is_far.0;
    let (Some(mosaic), Some(known)) = (mosaic, known) else {
        // A level like the others: everybody has all of it.
        for (_, mut sees, mut their) in &mut clients {
            if std::mem::take(&mut their.apart) {
                replicated.iter().for_each(|entity| sees.set(entity, bit, true));
            }
        }
        return;
    };
    let now = time.elapsed_secs();
    let whole = now < *looked || now - *looked >= EVERY;
    if whole {
        *looked = now;
    }
    // Who has just come is told of the right things from the first state.
    let whole = whole || clients.iter().any(|(_, _, their)| their.new || !their.apart);
    let look = |entity: Entity| (entity, to_whom(entity, &links, &mosaic));
    let all: Vec<(Entity, To)> = if whole { replicated.iter().map(look).collect() } else { added.iter().map(look).collect() };
    let range = mosaic.settings.loading_range.max(0.0);
    for (client, mut sees, mut their) in &mut clients {
        let their = &mut *their;
        if their.generation != level.generation {
            *their = TheirWorld { generation: level.generation, ..default() };
        }
        let pawn = players.iter().find(|(player, _)| player.peer == client).and_then(|(_, controls)| places.get(controls.pawn()?).ok());
        let near = Near::new(their, pawn.map(GlobalTransform::translation), range);
        let mut words = Guests { generation: level.generation, ..default() };
        // What was found of every hierarchy of the level: its pieces go with it.
        let mut has: HashMap<u64, bool> = HashMap::default();
        for (entity, to) in &all {
            let told = match *to {
                To::Everybody => true,
                To::WhoIsNear(at) => near.has(at, if sees.get(*entity).contains(bit) { 1.0 } else { KEEP }),
                To::WhoHas { root, home, at } => *has.entry(root).or_insert_with(|| {
                    if their.cells.contains(&home) && near.can_have(home, mosaic.settings.cell_size) {
                        their.guests.remove(&root);
                        return true;
                    }
                    let guest = their.guests.get(&root).copied();
                    if near.has(at, if guest.is_some() { KEEP } else { 1.0 }) {
                        if guest.is_none() {
                            words.come.push(root);
                            their.guests.insert(root, false);
                        }
                        return guest == Some(true);
                    }
                    if guest.is_some() {
                        words.go.push(root);
                        their.guests.remove(&root);
                    }
                    false
                }),
            };
            if sees.get(*entity).contains(bit) == told {
                sees.set(*entity, bit, told);
            }
        }
        their.apart = true;
        if whole {
            // Guests that are not here any more either.
            their.guests.retain(|root, _| {
                let is_here = has.contains_key(root);
                if !is_here {
                    words.go.push(*root);
                    if let Some(entity) = known.entity(*root) {
                        sees.set(entity, bit, false);
                    }
                }
                is_here
            });
            their.new = false;
            their.unsaid.clear();
            for cell in std::mem::take(&mut their.again) {
                their.come(cell);
                their.new = true;
            }
        }
        if !words.come.is_empty() || !words.go.is_empty() {
            commands.server_trigger(ToClients { targets: SendTargets::Single(ClientId::Client(client)), message: words });
        }
    }
}

/// On the server: the cells that the others have are here too, with those where the objects of
/// theirs are now, and stay a moment longer than there.
pub(super) fn kept(world: &mut World, mosaic: &Mosaic, now: f32) -> HashSet<Cell> {
    let mut kept = HashSet::default();
    if !is_serving(world) {
        return kept;
    }
    let pawns: Vec<(Entity, Vec3)> = world
        .query::<(&RemotePlayer, &Controls)>()
        .iter(world)
        .filter_map(|(player, controls)| Some((player.peer, world.get::<GlobalTransform>(controls.pawn()?)?.translation())))
        .collect();
    let (side, range) = (mosaic.settings.cell_size, mosaic.settings.loading_range.max(0.0));
    for (client, mut their) in world.query::<(Entity, &mut TheirWorld)>().iter_mut(world) {
        their.went.retain(|_, since| (0.0..AFTERWARDS).contains(&(now - *since)));
        let pawn = pawns.iter().find(|(peer, _)| *peer == client).map(|(_, at)| *at);
        let near = Near::new(&their, pawn, range);
        let theirs = their.cells.iter().chain(&their.again).chain(their.went.keys()).copied();
        kept.extend(theirs.filter(|cell| near.can_have(*cell, side)));
    }
    let elsewhere: Vec<Cell> = mosaic.moved.iter().filter(|(_, home)| kept.contains(*home)).filter_map(|(root, _)| mosaic.cell_of.get(root).copied()).collect();
    kept.extend(elsewhere);
    kept
}

// ---- a client

/// What the server said of the guests, in order: whether each of them comes.
#[derive(Resource, Default)]
struct Asked(Vec<(u64, bool)>);

/// On a client: what the server was told of the world that is here.
#[derive(Default)]
pub(super) struct Told {
    cells: HashSet<Cell>,
    around: Vec<[f32; 3]>,
    /// The objects that are here without their cell.
    guests: HashSet<u64>,
    /// Those that are being read.
    coming: Vec<(u64, Task<Result<Vec<Read>, String>>)>,
    /// Guests that the server has not been told of yet.
    news: Vec<u64>,
}

fn hear_of_guests(guests: On<Guests>, level: Res<MatchLevel>, role: Res<Role>, mut asked: ResMut<Asked>) {
    if *role == Role::Client && guests.generation == level.generation {
        asked.0.extend(guests.go.iter().map(|object| (*object, false)));
        asked.0.extend(guests.come.iter().map(|object| (*object, true)));
    }
}

/// The server does not tell of an entity any more. An object of the level is here for as long as
/// its cell is, or until the server says that it goes: only what was made during play goes now.
fn let_go(context: &DespawnCtx, mut entity: EntityWorldMut) {
    let is_made = entity.get::<ObjectId>().is_some_and(|id| id.is_made());
    let world = entity.world();
    if is_made || !world.contains_resource::<Mosaic>() || stream::owner(world, entity.id()).is_none() {
        despawn(context, entity);
        return;
    }
    match entity.get::<LevelObject>().copied() {
        // News that were on their way when it went.
        Some(object) if entity.contains::<Away>() => {
            entity.clear();
            entity.insert((object, Away));
        }
        _ => {
            entity.remove::<(Remote, ConfirmHistory)>();
        }
    }
}

/// What the match took away does not come with its cell, and is not seen from afar.
fn forget_what_is_gone(world: &mut World) {
    if !world.contains_resource::<Mosaic>() {
        return;
    }
    let gone: Vec<ObjectId> = world.resource::<GoneObjects>().objects.iter().copied().map(ObjectId).collect();
    let numbers: Vec<u64> = gone.into_iter().filter_map(|id| super::names::number_of(world, id)).collect();
    for number in &numbers {
        if let Some(entity) = world.resource::<LevelObjects>().entity(*number)
            && world.get::<Away>(entity).is_some()
        {
            world.despawn(entity);
        }
    }
    #[cfg(feature = "render")]
    {
        let mut mosaic = world.resource_mut::<Mosaic>();
        let all: Vec<u64> = numbers.into_iter().flat_map(|number| mosaic.index.with_descendants(number)).collect();
        mosaic.stream.far.set_apart(all);
    }
}

/// The cell of an object is here, or on its way.
fn has_its_cell(mosaic: &Mosaic, root: u64) -> bool {
    let state = mosaic.cell_of.get(&root).and_then(|cell| mosaic.stream.states.get(cell));
    matches!(state, Some(State::Reading(_) | State::Arriving(_) | State::In))
}

/// On a client, when a cell is about to go: who the server tells of and stands near who plays
/// here stays, as a guest.
pub(super) fn keep_guests(world: &World, mosaic: &mut Mosaic, roots: &mut Vec<u64>) {
    if !is_a_client(world) {
        return;
    }
    let known = world.resource::<LevelObjects>();
    let around: Vec<(Vec2, f32)> = mosaic.stream.around.iter().map(|around| (Vec2::from(around.source.at), around.source.range)).collect();
    let told = &mut mosaic.stream.told;
    roots.retain(|root| {
        let entity = known.entity(*root).filter(|entity| world.get::<Remote>(*entity).is_some());
        let at = entity.and_then(|entity| world.get::<GlobalTransform>(entity)).map(|at| at.translation().truncate());
        let stays = at.is_some_and(|at| around.iter().any(|(place, range)| place.distance(at) <= *range));
        if stays {
            told.guests.insert(*root);
            told.news.push(*root);
        }
        !stays
    });
}

/// On a client: the guests come and go, and the server is told of what is here.
pub(super) fn follow(world: &mut World, mosaic: &mut Mosaic) {
    if !is_a_client(world) || world.resource::<Session>().state != SessionState::Playing {
        return;
    }
    for (root, comes) in std::mem::take(&mut world.resource_mut::<Asked>().0) {
        if comes { ask(world, mosaic, root) } else { dismiss(world, mosaic, root) }
    }
    receive(world, mosaic);
    tell(world, mosaic);
}

fn missing(world: &World, mosaic: &Mosaic, root: u64) -> Vec<u64> {
    mosaic.index.with_descendants(root).into_iter().filter(|number| mosaic.is_missing(world, *number)).collect()
}

fn ask(world: &mut World, mosaic: &mut Mosaic, root: u64) {
    // With its cell it comes by itself.
    if !mosaic.cell_of.contains_key(&root) || has_its_cell(mosaic, root) || mosaic.stream.told.coming.iter().any(|(other, _)| *other == root) {
        return;
    }
    if let Some(State::Leaving(roots)) = mosaic.cell_of.get(&root).copied().and_then(|cell| mosaic.stream.states.get_mut(&cell)) {
        roots.retain(|other| *other != root);
    }
    let missing = missing(world, mosaic, root);
    if missing.is_empty() {
        is_here(mosaic, root);
    } else {
        let task = stream::read_objects(world, mosaic.text_of(&missing), missing);
        mosaic.stream.told.coming.push((root, task));
    }
}

fn is_here(mosaic: &mut Mosaic, root: u64) {
    // It is not where one saw it from afar.
    #[cfg(feature = "render")]
    {
        let all = mosaic.index.with_descendants(root);
        mosaic.stream.far.set_apart(all);
    }
    mosaic.stream.told.guests.insert(root);
    mosaic.stream.told.news.push(root);
}

fn dismiss(world: &mut World, mosaic: &mut Mosaic, root: u64) {
    let told = &mut mosaic.stream.told;
    told.coming.retain(|(other, _)| *other != root);
    told.news.retain(|other| *other != root);
    if told.guests.remove(&root) && !has_its_cell(mosaic, root) {
        stream::empty(world, mosaic, &[root], false);
    }
}

/// The guests that were read are put in the world.
fn receive(world: &mut World, mosaic: &mut Mosaic) {
    let mut ready = Vec::new();
    mosaic.stream.told.coming.retain_mut(|(root, task)| match block_on(future::poll_once(task)) {
        Some(read) => {
            ready.push((*root, read));
            false
        }
        None => true,
    });
    for (root, read) in ready {
        // Its cell came in the meantime, and brings it.
        if has_its_cell(mosaic, root) {
            continue;
        }
        match read {
            Ok(mut objects) => {
                objects.retain(|(object, _)| mosaic.is_missing(world, object.entity.to_bits()));
                stream::put(world, mosaic, objects, &mut Kinds::default());
                is_here(mosaic, root);
            }
            Err(err) => error!("large world: the object {root} cannot be read: {err}"),
        }
    }
}

/// Farther than this from what the server was told, it is told again (m).
const MOVED: f32 = 16.0;

fn tell(world: &mut World, mosaic: &mut Mosaic) {
    let here: HashSet<Cell> = mosaic.stream.those_in().collect();
    let (cell_of, stream) = (&mosaic.cell_of, &mut mosaic.stream);
    let told = &mut stream.told;
    let came: Vec<Cell> = here.difference(&told.cells).copied().collect();
    let went: Vec<Cell> = told.cells.difference(&here).copied().collect();
    let around: Vec<[f32; 3]> = stream.around.iter().take(MOST_PLACES).map(|around| [around.source.at[0], around.source.at[1], around.source.range]).collect();
    let moved = around.len() != told.around.len()
        || around.iter().zip(&told.around).any(|(now, then)| (now[0] - then[0]).hypot(now[1] - then[1]) > MOVED || (now[2] - then[2]).abs() > MOVED);
    // With their cell they are as the others.
    told.guests.retain(|root| !cell_of.get(root).is_some_and(|cell| here.contains(cell)));
    let guests: Vec<u64> = std::mem::take(&mut told.news).into_iter().filter(|root| told.guests.contains(root)).collect();
    if came.is_empty() && went.is_empty() && guests.is_empty() && !moved {
        return;
    }
    told.cells = here;
    if moved {
        told.around.clone_from(&around);
    }
    let generation = world.resource::<MatchLevel>().generation;
    world.client_trigger(Have { generation, came, went, guests, around: moved.then_some(around) });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cell(x: i32) -> Cell {
        Cell { step: 0, x, y: 0 }
    }

    /// Who comes back before it was said that they went is said to have come after that.
    #[test]
    fn a_cell_that_comes_and_goes_quickly() {
        let mut their = TheirWorld::default();
        their.hear(&Have { came: vec![cell(1), cell(2)], ..default() }, 1.0);
        assert!(their.cells.contains(&cell(1)) && their.new);
        their.hear(&Have { went: vec![cell(1)], ..default() }, 2.0);
        their.hear(&Have { came: vec![cell(1)], ..default() }, 2.1);
        assert!(!their.cells.contains(&cell(1)) && their.again.contains(&cell(1)) && their.went[&cell(1)] == 2.0);
        // And goes once more.
        their.hear(&Have { went: vec![cell(1)], ..default() }, 2.2);
        assert!(their.again.is_empty() && !their.cells.contains(&cell(1)));
        // Another level: nothing of that is true.
        their.hear(&Have { generation: 1, came: vec![cell(7)], ..default() }, 3.0);
        assert_eq!(their.cells.iter().copied().collect::<Vec<_>>(), [cell(7)]);
        assert!(their.unsaid.is_empty() && their.went.is_empty());
    }

    /// Who wants to do harm says as much as fits in a message, many times.
    #[test]
    fn what_a_client_says_costs_little() {
        let mut their = TheirWorld::default();
        let many = |from: i32| (from..from + 200_000).map(cell).collect::<Vec<_>>();
        let begun = std::time::Instant::now();
        for time in 0..5 {
            their.hear(&Have { came: many(0), ..default() }, time as f32);
            their.hear(&Have { went: many(0), ..default() }, time as f32);
        }
        their.hear(&Have { came: vec![Cell { step: 200, x: 0, y: 0 }, cell(-1)], ..default() }, 9.0);
        assert!(their.cells.len() + their.again.len() <= MOST_CELLS && their.went.len() <= MOST_CELLS);
        assert!(their.cells.contains(&cell(-1)) && their.cells.iter().all(|cell| cell.step == 0), "a cell of no size is none");
        assert!(begun.elapsed().as_secs_f32() < 1.0);
    }

    /// Whatever a client says, what it is told of is around who plays there and around a few
    /// other places.
    #[test]
    fn nobody_has_the_whole_world() {
        let mut their = TheirWorld::default();
        let everywhere = (0..100).map(|i| [i as f32 * 1000.0, 0.0, 1.0e9]).chain([[f32::NAN, 0.0, 1.0]]).collect();
        their.hear(&Have { around: Some(everywhere), ..default() }, 0.0);
        let near = Near::new(&their, Some(Vec3::new(-5000.0, 0.0, 0.0)), 256.0);
        assert_eq!(near.places.len(), 1 + MOST_PLACES);
        assert!(near.has(Vec2::new(-5200.0, 0.0), 1.0) && near.has(Vec2::new(3100.0, 0.0), 1.0));
        assert!(!near.has(Vec2::new(-5300.0, 0.0), 1.0) && near.has(Vec2::new(-5290.0, 0.0), KEEP));
        assert!(!near.has(Vec2::new(50_000.0, 0.0), KEEP));
        assert!(near.can_have(cell(0), 64.0) && !near.can_have(cell(1000), 64.0));
    }

    #[test]
    fn systems_have_no_access_conflicts() {
        IntoSystem::into_system(tell_who_is_near).initialize(&mut World::new());
        IntoSystem::into_system(forget_what_is_gone).initialize(&mut World::new());
        let mut world = World::new();
        world.add_observer(who_joins);
        world.add_observer(hear_what_they_have);
        world.add_observer(hear_of_guests);
    }
}
