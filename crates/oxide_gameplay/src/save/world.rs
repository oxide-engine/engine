//! What of the world is saved, and how it comes back.
//!
//! - **Which objects.** Those marked [`Saveable`], and those that have something to remember:
//!   what the other players of a match see ([`ShareAppExt::share`](oxide_net::ShareAppExt::share)),
//!   a component of the game, a body that moves, everything made during play.
//! - **What of them.** Only what play changed. The rest is in the level and in the actors, so
//!   a level that is corrected later is corrected in the worlds that are already saved.
//! - **Without stopping the game.** A world is read a little at a time: the values that
//!   changed are read again when the save is written, the others are there already.

use std::any::TypeId;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use oxide_platform::time::{Instant, SystemTime, UNIX_EPOCH};

use bevy::ecs::archetype::Archetype;
use bevy::ecs::change_detection::Tick;
use bevy::ecs::component::ComponentId;
use bevy::ecs::entity::EntityHashMap;
use bevy::ecs::entity_disabling::Disabled;
use bevy::prelude::*;
use bevy::reflect::serde::{ReflectDeserializerProcessor, ReflectSerializerProcessor, TypedReflectDeserializer, TypedReflectSerializer};
use bevy::reflect::{TypeRegistration, TypeRegistry};
use oxide_net::{Copied, Made, ObjectId, Sharing, SharedTypes, Step, StillPlace};
use oxide_physics::RigidBody;
use serde::de::{DeserializeSeed, Deserializer, Error as _};
use serde::{Deserialize, Serialize, Serializer};
use serde_json::Value;

use super::file::{SaveFile, SavedEntity, SavedPlayer, SavedValues};
use super::left::{HangsFrom, LeftBehind};
use super::players::{AwayPlayers, key_of};
use super::{LoadReport, SavePolicy, SaveSettings, Saveable};
use crate::player::{ControlledBy, LocalPlayer, PlayerState};

/// What the engine around the gameplay knows of the world: the levels, and the actors that
/// objects are made of. `oxide_runtime` gives it.
#[derive(Resource, Clone, Copy)]
pub struct WorldHooks {
    /// Everything that was made during play gets its [`ObjectId`] and its [`AsMade`].
    pub name: fn(&mut World),
    /// The level the world is in; empty: the game makes its own.
    pub level: fn(&World) -> String,
    /// Opens a level as its file says.
    pub open: fn(&mut World, &str) -> Result<(), String>,
    /// An object made during play has the components that say what it is made of: builds it.
    pub build: fn(&mut World, Entity),
    /// The resources are those of the save: what the match had taken away goes away again.
    pub settle: fn(&mut World),
    /// Of the level only what is near the players is loaded (a large world).
    pub is_partial: fn(&World) -> bool,
    /// The object that is not loaded and has this name in a save.
    pub from_away: fn(&World, &str) -> Option<Entity>,
    /// The name in a save of an object that is not loaded.
    pub away: fn(&World, Entity) -> Option<String>,
}

/// On an object made during play from an actor, and on its pieces: until this tick it was as
/// the actor says.
#[derive(Component, Clone, Debug)]
pub struct AsMade {
    pub root: Entity,
    /// Its number in the actor; empty for the root.
    pub part: String,
    pub until: Tick,
}

/// A type that ends up in saves.
struct Kind {
    path: &'static str,
    reflect: ReflectComponent,
    /// Who has it is worth saving.
    marks: bool,
    /// Says what an object is made of: for those that the level does not have.
    made_of: bool,
    place: bool,
}

/// What is known of the world since its level was opened.
#[derive(Resource)]
pub(super) struct Memory {
    /// When the level was opened: what has not changed since is in its file. `None`: the
    /// level has no file.
    opened: Option<Tick>,
    /// The same for the objects that arrived later, each with its own.
    arrived: EntityHashMap<Tick>,
    /// The types that the objects of the level had.
    had: EntityHashMap<Vec<ComponentId>>,
    swept: Tick,
    /// What play changed, by object. `None`: it changed again since it was read.
    values: EntityHashMap<HashMap<ComponentId, Option<Arc<Value>>>>,
    kinds: HashMap<ComponentId, Option<Arc<Kind>>>,
    policy: Tick,
}

impl Default for Memory {
    fn default() -> Self {
        Self { opened: None, arrived: default(), had: default(), swept: Tick::new(0), values: default(), kinds: default(), policy: Tick::new(0) }
    }
}

/// A saved value whose text is not made yet: that is for another thread.
type Values = Vec<(&'static str, Arc<Value>)>;

struct Row {
    id: String,
    made: bool,
    values: Values,
    removed: Vec<&'static str>,
}

impl Row {
    fn finish(self) -> SavedEntity {
        SavedEntity { id: self.id, made: self.made, components: finish(self.values), removed: self.removed.into_iter().map(str::to_owned).collect(), later: 0 }
    }
}

fn finish(values: Values) -> SavedValues {
    values.into_iter().map(|(path, value)| (path.to_owned(), Arc::unwrap_or_clone(value))).collect()
}

struct PlayerRow {
    name: String,
    values: Values,
    pawn: Vec<Row>,
}

impl PlayerRow {
    fn finish(self) -> SavedPlayer {
        SavedPlayer { name: self.name, components: finish(self.values), pawn: self.pawn.into_iter().map(Row::finish).collect(), here: false }
    }
}

/// The world at a moment, to be written.
pub(super) struct Draft {
    file: SaveFile,
    entities: Vec<Row>,
    /// Objects that are not loaded.
    left: Vec<SavedEntity>,
    players: BTreeMap<String, PlayerRow>,
    resources: Values,
}

impl Draft {
    pub(super) fn finish(self) -> SaveFile {
        let mut file = self.file;
        file.entities = self.entities.into_iter().map(Row::finish).chain(self.left).collect();
        file.entities.sort_by(|a, b| a.id.cmp(&b.id));
        file.players.extend(self.players.into_iter().map(|(key, player)| (key, player.finish())));
        file.resources = finish(self.resources);
        file
    }
}

/// The name of an entity in a save. Of a large world not everybody is there to say that a name
/// is taken: its objects are called by their number.
pub(super) fn name_of(world: &World, named: Entity) -> Option<String> {
    let hooks = world.get_resource::<WorldHooks>();
    let id = world.get::<ObjectId>(named).copied();
    let of_a_large_world = id.is_some_and(|id| !id.is_made()) && hooks.is_some_and(|hooks| (hooks.is_partial)(world));
    let own = own_name(world, named).filter(|_| !of_a_large_world);
    own.or_else(|| id.map(name_by_id)).or_else(|| (hooks?.away)(world, named))
}

/// The name that was given by hand to an entity that is to be saved.
pub(super) fn own_name(world: &World, named: Entity) -> Option<String> {
    let entity = world.get_entity(named).ok()?;
    let saveable = entity.get::<Saveable>()?;
    let own = if saveable.id.is_empty() { entity.get::<Name>()?.as_str() } else { &saveable.id };
    Some(own.to_owned()).filter(|name| !name.is_empty())
}

/// All that an entity may be called in a save, its own name first.
pub(super) fn names_of(world: &World, named: Entity) -> impl Iterator<Item = String> {
    [own_name(world, named), world.get::<ObjectId>(named).copied().map(name_by_id)].into_iter().flatten()
}

/// The name in a save of an object that has no other.
pub fn name_by_id(id: ObjectId) -> String {
    format!("#{:016x}", id.0)
}

pub fn id_by_name(name: &str) -> Option<ObjectId> {
    u64::from_str_radix(name.strip_prefix('#')?, 16).ok().map(ObjectId)
}

/// Entities are written by name.
struct Writer<'w>(&'w World);

impl ReflectSerializerProcessor for Writer<'_> {
    fn try_serialize<S: Serializer>(&self, value: &dyn PartialReflect, _: &TypeRegistry, serializer: S) -> Result<Result<S::Ok, S>, S::Error> {
        if let Some(entity) = value.try_downcast_ref::<Entity>() {
            return name_of(self.0, *entity).serialize(serializer).map(Ok);
        }
        if let Some(step) = value.try_downcast_ref::<Step>() {
            return step.0.serialize(serializer).map(Ok);
        }
        Ok(Err(serializer))
    }
}

/// Entities are found by name; the steps of the match that was saved become steps of this one.
struct Reader<'a> {
    world: &'a World,
    here: &'a HashMap<String, Entity>,
    later: u32,
}

impl ReflectDeserializerProcessor for Reader<'_> {
    fn try_deserialize<'de, D: Deserializer<'de>>(
        &mut self,
        registration: &TypeRegistration,
        _: &TypeRegistry,
        deserializer: D,
    ) -> Result<Result<Box<dyn PartialReflect>, D>, D::Error> {
        if registration.type_id() == TypeId::of::<Entity>() {
            let entity = match Option::<String>::deserialize(deserializer)? {
                Some(name) => {
                    let here = self.here.get(&name).copied().or_else(|| super::left::find(self.world, &name));
                    here.ok_or_else(|| D::Error::custom(format!("{name} is not here")))?
                }
                None => Entity::PLACEHOLDER,
            };
            return Ok(Ok(Box::new(entity)));
        }
        if registration.type_id() == TypeId::of::<Step>() {
            return Ok(Ok(Box::new(Step(u32::deserialize(deserializer)?.wrapping_add(self.later)))));
        }
        Ok(Err(deserializer))
    }
}

/// The components that say whether an entity is saved, and how.
struct Looks {
    saveable: Option<ComponentId>,
    object: Option<ComponentId>,
    made: Option<ComponentId>,
    disabled: Option<ComponentId>,
    copied: Option<ComponentId>,
    player: Option<ComponentId>,
    still: Option<ComponentId>,
    body: Option<ComponentId>,
    pawn: Option<ComponentId>,
}

impl Looks {
    fn new(world: &World) -> Self {
        Self {
            saveable: world.component_id::<Saveable>(),
            object: world.component_id::<ObjectId>(),
            made: world.component_id::<Made>(),
            disabled: world.component_id::<Disabled>(),
            copied: world.component_id::<Copied>(),
            player: world.component_id::<PlayerState>(),
            still: world.component_id::<StillPlace>(),
            body: world.component_id::<RigidBody>(),
            pawn: world.component_id::<ControlledBy>(),
        }
    }
}

/// What decides about all the entities of an archetype together.
struct Column {
    kinds: Vec<(ComponentId, Arc<Kind>)>,
    /// They are saved only if their body moves.
    if_it_moves: bool,
}

impl Memory {
    fn kind(&mut self, world: &World, registry: &TypeRegistry, id: ComponentId) -> Option<Arc<Kind>> {
        if let Some(kind) = self.kinds.get(&id) {
            return kind.clone();
        }
        let kind = (|| {
            let registration = registry.get(world.components().get_info(id)?.type_id()?)?;
            let path = registration.type_info().type_path();
            let policy = world.resource::<SavePolicy>();
            let sharing = world.get_resource::<SharedTypes>().and_then(|shared| shared.sharing(path));
            let chosen = policy.saves(path);
            if policy.exclude.contains(path) || (!chosen && sharing.is_none()) {
                return None;
            }
            let place = path == Transform::type_path();
            let marks = !place && path != Visibility::type_path() && (chosen || sharing == Some(Sharing::Marks));
            let reflect = registration.data::<ReflectComponent>()?.clone();
            Some(Arc::new(Kind { path, reflect, marks, made_of: !chosen && sharing == Some(Sharing::Made), place }))
        })();
        self.kinds.insert(id, kind.clone());
        kind
    }

    fn follow_policy(&mut self, world: &World) {
        let changed = world.resource_ref::<SavePolicy>().last_changed();
        if changed != self.policy {
            self.policy = changed;
            self.kinds.clear();
        }
    }

    /// Finds what changed since the last time.
    pub(super) fn sweep(&mut self, world: &mut World) {
        self.follow_policy(world);
        let now = world.change_tick();
        world.increment_change_tick();
        let registry = world.resource::<AppTypeRegistry>().clone();
        let registry = registry.read();
        let world = &*world;
        let looks = Looks::new(world);
        for archetype in world.archetypes().iter() {
            if archetype.is_empty() {
                continue;
            }
            let Some(column) = self.column(world, &registry, archetype, &looks) else { continue };
            for entity in archetype.entities() {
                self.look_at(world, entity.id(), &column, now);
            }
        }
        // Who has lost all that it was worth looking at for has something to say too.
        let lost: Vec<Entity> = self.had.keys().copied().filter(|entity| !self.values.contains_key(entity) && self.has_lost(world, *entity)).collect();
        self.values.extend(lost.into_iter().map(|entity| (entity, HashMap::new())));
        self.swept = now;
    }

    /// Whether play took away from an object something that it had in the level.
    fn has_lost(&self, world: &World, entity: Entity) -> bool {
        let Ok(it) = world.get_entity(entity) else { return false };
        self.had.get(&entity).is_some_and(|had| had.iter().any(|id| !it.contains_id(*id)))
    }

    /// What of the entities of an archetype is saved.
    fn column(&mut self, world: &World, registry: &TypeRegistry, archetype: &Archetype, looks: &Looks) -> Option<Column> {
        let has = |id: Option<ComponentId>| id.is_some_and(|id| archetype.contains(id));
        let named = has(looks.saveable) || has(looks.object) || has(looks.pawn);
        if !named || has(looks.disabled) || has(looks.copied) || has(looks.player) {
            return None;
        }
        let (made, still) = (has(looks.made), has(looks.still));
        let kinds: Vec<(ComponentId, Arc<Kind>)> = archetype
            .components()
            .iter()
            .filter_map(|id| Some((*id, self.kind(world, registry, *id)?)))
            .filter(|(_, kind)| (made || !kind.made_of) && !(still && kind.place))
            .collect();
        let sure = has(looks.saveable) || made || has(looks.pawn) || kinds.iter().any(|(_, kind)| kind.marks);
        (!kinds.is_empty() && (sure || has(looks.body))).then_some(Column { kinds, if_it_moves: !sure })
    }

    /// These are about to go away: what play changed of them, for when they are back.
    pub(super) fn leave(&mut self, world: &mut World, entities: &[Entity]) -> Vec<SavedEntity> {
        self.follow_policy(world);
        let now = world.change_tick();
        world.increment_change_tick();
        let registry = world.resource::<AppTypeRegistry>().clone();
        let registry = registry.read();
        let world = &*world;
        let looks = Looks::new(world);
        let mut saved = Vec::new();
        for entity in entities.iter().copied() {
            let Ok(it) = world.get_entity(entity) else { continue };
            if let Some(column) = self.column(world, &registry, it.archetype(), &looks) {
                self.look_at(world, entity, &column, now);
            }
            let known = self.values.remove(&entity);
            let Some(mut values) = known.or_else(|| self.has_lost(world, entity).then(HashMap::new)) else {
                self.forget(entity);
                continue;
            };
            self.read_missing(world, &registry, entity, &mut values, &mut || false);
            let row = self.row(world, entity, &values);
            self.forget(entity);
            let name = name_of(world, entity).filter(|_| !row.values.is_empty() || !row.removed.is_empty());
            saved.extend(name.map(|id| Row { id, ..row }.finish()));
        }
        saved
    }

    fn forget(&mut self, entity: Entity) {
        self.arrived.remove(&entity);
        self.had.remove(&entity);
    }

    /// These have just arrived, as the level says: what changes from now on is of the match.
    pub(super) fn arrive(&mut self, world: &mut World, entities: &[Entity]) {
        if self.opened.is_none() {
            return;
        }
        self.follow_policy(world);
        let now = world.change_tick();
        world.increment_change_tick();
        let registry = world.resource::<AppTypeRegistry>().clone();
        let registry = registry.read();
        let world = &*world;
        for entity in entities.iter().copied() {
            let Ok(it) = world.get_entity(entity) else { continue };
            self.values.remove(&entity);
            self.arrived.insert(entity, now);
            let marks = self.marks(world, &registry, it.archetype());
            if !marks.is_empty() {
                self.had.insert(entity, marks);
            }
        }
    }

    /// The types of an archetype whose loss is remembered.
    fn marks(&mut self, world: &World, registry: &TypeRegistry, archetype: &Archetype) -> Vec<ComponentId> {
        archetype.components().iter().copied().filter(|id| self.kind(world, registry, *id).is_some_and(|kind| kind.marks)).collect()
    }

    fn look_at(&mut self, world: &World, entity: Entity, column: &Column, now: Tick) {
        let it = world.entity(entity);
        if column.if_it_moves && it.get::<RigidBody>().is_none_or(|body| *body == RigidBody::Static) {
            return;
        }
        let known = self.values.get_mut(&entity);
        let since = match &known {
            Some(_) => Some(self.swept),
            None if self.arrived.contains_key(&entity) => self.arrived.get(&entity).copied(),
            None => match (it.get::<AsMade>(), it.get::<ObjectId>()) {
                (Some(made), _) => Some(made.until),
                (None, Some(id)) if !id.is_made() => self.opened,
                (None, None) if self.had.contains_key(&entity) => self.opened,
                _ => None,
            },
        };
        let mut changed = column
            .kinds
            .iter()
            .filter(|(id, _)| since.is_none_or(|since| it.get_change_ticks_by_id(*id).is_some_and(|ticks| ticks.changed.is_newer_than(since, now))))
            .peekable();
        match known {
            Some(values) => values.extend(changed.map(|(id, _)| (*id, None))),
            // Nothing to remember yet; it is not forgotten that it was looked at.
            None if changed.peek().is_none() => {
                self.values.insert(entity, HashMap::new());
            }
            None => {
                self.values.insert(entity, changed.map(|(id, _)| (*id, None)).collect());
            }
        }
    }

    fn read(world: &World, registry: &TypeRegistry, entity: Entity, kind: &Kind) -> Option<Arc<Value>> {
        let reflected = kind.reflect.reflect(world.get_entity(entity).ok()?)?;
        match serde_json::to_value(TypedReflectSerializer::with_processor(reflected.as_partial_reflect(), registry, &Writer(world))) {
            Ok(value) => Some(Arc::new(value)),
            Err(err) => {
                warn_once!("save: `{}` cannot be written: {err}", kind.path);
                None
            }
        }
    }

    /// Reads what changed, until `until`. True when nothing is left to read.
    pub(super) fn refresh(&mut self, world: &World, only: Option<&dyn Fn(Entity) -> bool>, until: Option<Instant>) -> bool {
        let registry = world.resource::<AppTypeRegistry>().read();
        let mut read = 0;
        let mut late = false;
        let mut is_late = || {
            // The clock costs about as much as a value: not at every one.
            read += 1;
            late |= read % 16 == 0 && until.is_some_and(|until| Instant::now() >= until);
            late
        };
        let mut all = std::mem::take(&mut self.values);
        all.retain(|entity, values| {
            if world.get_entity(*entity).is_err() {
                return false;
            }
            if only.is_none_or(|only| only(*entity)) {
                self.read_missing(world, &registry, *entity, values, &mut is_late);
            }
            true
        });
        self.values = all;
        !late
    }

    /// Reads the values that changed since they were read. `is_late`: no more time for them.
    fn read_missing(&self, world: &World, registry: &TypeRegistry, entity: Entity, values: &mut HashMap<ComponentId, Option<Arc<Value>>>, is_late: &mut dyn FnMut() -> bool) {
        let it = world.entity(entity);
        values.retain(|id, value| {
            if value.is_some() {
                return it.contains_id(*id);
            }
            if is_late() {
                return true;
            }
            let kind = self.kinds.get(id).cloned().flatten();
            *value = kind.and_then(|kind| Self::read(world, registry, entity, &kind));
            value.is_some()
        });
    }

    fn row(&self, world: &World, entity: Entity, values: &HashMap<ComponentId, Option<Arc<Value>>>) -> Row {
        let path = |id: &ComponentId| self.kinds.get(id)?.as_ref().map(|kind| kind.path);
        let it = world.entity(entity);
        let hangs = it.contains::<HangsFrom>();
        let mut read: Values =
            values.iter().filter_map(|(id, value)| Some((path(id)?, value.clone()?))).filter(|(path, _)| !hangs || *path != ChildOf::type_path()).collect();
        read.sort_unstable_by_key(|(path, _)| *path);
        let removed = self.had.get(&entity).into_iter().flatten().filter(|id| !it.contains_id(**id)).filter_map(path).collect();
        Row { id: String::new(), made: it.contains::<Made>(), values: read, removed }
    }

    /// The player whose character `entity` is a piece of, and which piece.
    fn owner(world: &World, entity: Entity) -> Option<(Entity, String)> {
        let as_made = world.get::<AsMade>(entity);
        let by = world.get::<ControlledBy>(as_made.map_or(entity, |made| made.root))?;
        Some((by.0, as_made.map(|made| made.part.clone()).unwrap_or_default()))
    }

    /// The components of the player itself: they are few, and read every time.
    fn of_player(&mut self, world: &World, registry: &TypeRegistry, player: Entity) -> Values {
        let ids: Vec<ComponentId> = world.entity(player).archetype().components().to_vec();
        let mut values: Values = ids
            .into_iter()
            .filter_map(|id| self.kind(world, registry, id))
            .filter(|kind| kind.marks)
            .filter_map(|kind| Some((kind.path, Self::read(world, registry, player, &kind)?)))
            .collect();
        values.sort_unstable_by_key(|(path, _)| *path);
        values
    }

    /// A player who leaves: what is to be given back when they return.
    #[cfg(feature = "online")]
    pub(super) fn player(&mut self, world: &mut World, player: Entity) -> Option<SavedPlayer> {
        let name = world.get::<PlayerState>(player)?.name.clone();
        self.sweep(world);
        let world = &*world;
        let theirs = |entity: Entity| Self::owner(world, entity).is_some_and(|(by, _)| by == player);
        self.refresh(world, Some(&theirs), None);
        let registry = world.resource::<AppTypeRegistry>().read();
        let values = self.of_player(world, &registry, player);
        let mut pawn: Vec<Row> = self
            .values
            .iter()
            .filter_map(|(entity, values)| {
                let (_, part) = Self::owner(world, *entity).filter(|(by, _)| *by == player)?;
                Some(Row { id: part, ..self.row(world, *entity, values) })
            })
            .collect();
        pawn.sort_by(|a, b| a.id.cmp(&b.id));
        Some(PlayerRow { name, values, pawn }.finish())
    }

    /// The world as it is now.
    pub(super) fn draft(&mut self, world: &mut World, slot: &str, label: &str) -> Draft {
        if let Some(hooks) = world.get_resource::<WorldHooks>().copied() {
            (hooks.name)(world);
        }
        self.sweep(world);
        let world = &*world;
        self.refresh(world, None, None);
        let registry = world.resource::<AppTypeRegistry>().read();

        let mut players = BTreeMap::new();
        let mut keys = EntityHashMap::<String>::default();
        let mut host = String::new();
        let everybody = world.try_query::<(Entity, &PlayerState, Has<LocalPlayer>)>().map(|mut all| all.iter(world).map(|(entity, player, local)| (player.number, entity, player.name.clone(), local)).collect::<Vec<_>>());
        let mut everybody = everybody.unwrap_or_default();
        everybody.sort_unstable();
        for (_, entity, name, local) in everybody {
            let key = key_of(world, entity);
            if local && host.is_empty() {
                host = key.clone();
            }
            players.insert(key.clone(), PlayerRow { name, values: self.of_player(world, &registry, entity), pawn: Vec::new() });
            keys.insert(entity, key);
        }

        let mut objects: Vec<(Option<ObjectId>, Entity)> = self.values.keys().map(|entity| (world.get::<ObjectId>(*entity).copied(), *entity)).collect();
        // The same order every time: of two with the same name it is always the same one.
        objects.sort_unstable();
        let mut seen = HashSet::new();
        let mut entities = Vec::new();
        for (object, entity) in objects {
            let row = self.row(world, entity, &self.values[&entity]);
            if let Some((player, part)) = Self::owner(world, entity) {
                if let Some(player) = keys.get(&player).and_then(|key| players.get_mut(key)) {
                    player.pawn.push(Row { id: part, ..row });
                }
                continue;
            }
            let saveable = world.get::<Saveable>(entity).is_some();
            if row.values.is_empty() && row.removed.is_empty() && !row.made && !saveable {
                continue;
            }
            let id = name_of(world, entity).filter(|name| !seen.contains(name)).or_else(|| object.map(name_by_id));
            let Some(id) = id else {
                warn_once!("save: a Saveable entity without a name of its own is not saved");
                continue;
            };
            seen.insert(id.clone());
            entities.push(Row { id, ..row });
        }
        entities.sort_by(|a, b| a.id.cmp(&b.id));
        for player in players.values_mut() {
            player.pawn.sort_by(|a, b| a.id.cmp(&b.id));
        }

        let mut resources: Values = world
            .resource_entities()
            .iter()
            .filter_map(|(id, entity)| {
                let kind = self.kind(world, &registry, id)?;
                Some((kind.path, Self::read(world, &registry, entity, &kind)?))
            })
            .collect();
        resources.sort_unstable_by_key(|(path, _)| *path);

        let left = world.get_resource::<LeftBehind>().map(|left| left.iter().cloned().collect()).unwrap_or_default();
        let away = world.get_resource::<AwayPlayers>().map(|away| away.0.clone()).unwrap_or_default();
        Draft {
            file: SaveFile {
                slot: slot.into(),
                saved_at: SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()),
                label: label.into(),
                data_version: world.resource::<SaveSettings>().data_version,
                level: world.get_resource::<WorldHooks>().map(|hooks| (hooks.level)(world)).unwrap_or_default(),
                step: world.get_resource::<Step>().map_or(0, |step| step.0),
                host,
                players: away.into_iter().filter(|(key, _)| !players.contains_key(key)).collect(),
                ..default()
            },
            entities,
            left,
            players,
            resources,
        }
    }

    /// The level was opened: from here on, what changes is of the match.
    pub(super) fn begin(&mut self, world: &mut World, from_file: bool) {
        self.follow_policy(world);
        self.values.clear();
        self.had.clear();
        self.arrived.clear();
        let now = world.change_tick();
        world.increment_change_tick();
        self.opened = from_file.then_some(now);
        self.swept = now;
        if !from_file {
            return;
        }
        let registry = world.resource::<AppTypeRegistry>().clone();
        let registry = registry.read();
        let world = &*world;
        for archetype in world.archetypes().iter().filter(|archetype| !archetype.is_empty()) {
            let marks = self.marks(world, &registry, archetype);
            if !marks.is_empty() {
                self.had.extend(archetype.entities().iter().map(|entity| (entity.id(), marks.clone())));
            }
        }
    }
}

/// Everything in the world by its name in a save.
fn by_name(world: &mut World) -> HashMap<String, Entity> {
    let mut all: Vec<(Option<ObjectId>, Entity)> =
        world.query_filtered::<(Option<&ObjectId>, Entity), Or<(With<Saveable>, With<ObjectId>)>>().iter(world).map(|(id, entity)| (id.copied(), entity)).collect();
    all.sort_unstable();
    let mut here = HashMap::new();
    for (id, entity) in all {
        if let Some(id) = id {
            here.insert(name_by_id(id), entity);
        }
        if let Some(name) = own_name(world, entity) {
            here.entry(name).or_insert(entity);
        }
    }
    here
}

/// Writes saved values on an entity.
pub(super) struct Applying<'a> {
    pub registry: &'a TypeRegistry,
    pub here: HashMap<String, Entity>,
    /// How many steps later than the save it is ([`SavedEntity::later`] apart).
    pub later: u32,
}

impl Applying<'_> {
    fn read(&self, world: &World, path: &str, value: &Value, later: u32) -> Result<(ReflectComponent, Box<dyn PartialReflect>), String> {
        let registration = self.registry.get_with_type_path(path).ok_or_else(|| format!("{path}: the game does not know this type"))?;
        let component = registration.data::<ReflectComponent>().ok_or_else(|| format!("{path}: missing #[reflect(Component)]"))?;
        let mut reader = Reader { world, here: &self.here, later: self.later.wrapping_add(later) };
        let value = TypedReflectDeserializer::with_processor(registration, self.registry, &mut reader).deserialize(value).map_err(|err| format!("{path}: {err}"))?;
        Ok((component.clone(), value))
    }

    pub(super) fn put(&self, world: &mut World, entity: Entity, saved: &SavedEntity, report: &mut LoadReport) {
        for (path, value) in &saved.components {
            match self.read(world, path, value, saved.later) {
                Ok((component, value)) => {
                    if let Ok(mut entity) = world.get_entity_mut(entity) {
                        component.insert(&mut entity, &*value, self.registry);
                        report.values += 1;
                    }
                }
                Err(reason) => report.skipped.push(format!("{}: {reason}", saved.id)),
            }
        }
        for path in &saved.removed {
            let component = self.registry.get_with_type_path(path).and_then(|registration| registration.data::<ReflectComponent>());
            if let (Some(component), Ok(mut entity)) = (component, world.get_entity_mut(entity)) {
                component.remove(&mut entity);
                report.values += 1;
            }
        }
    }
}

/// Makes the world what the save says.
pub(super) fn apply(world: &mut World, file: &SaveFile) -> Result<LoadReport, String> {
    let mut report = LoadReport::default();
    let hooks = world.get_resource::<WorldHooks>().copied();
    if let Some(hooks) = hooks {
        // Also when it is the one that is open: as it was before anybody touched it.
        if !file.level.is_empty() {
            (hooks.open)(world, &file.level)?;
        }
        // The pieces of its actors too.
        (hooks.name)(world);
    }
    let registry = world.resource::<AppTypeRegistry>().clone();
    let registry = registry.read();
    let later = world.get_resource::<Step>().map_or(0, |step| step.0).wrapping_sub(file.step);

    // What the level does not have, first: the others may speak of it.
    let mut applying = Applying { registry: &registry, here: by_name(world), later };
    // What is not loaded gets its own when it arrives.
    let partial = hooks.filter(|hooks| (hooks.is_partial)(world));
    let waits = |saved: &SavedEntity| {
        // One that is nobody is a piece of an object that is not loaded.
        let of_the_level = !saved.made && id_by_name(&saved.id).is_some_and(|id| !id.is_made());
        !applying.here.contains_key(&saved.id) && partial.is_some_and(|hooks| of_the_level || (hooks.from_away)(world, &saved.id).is_some())
    };
    let (left, saved_here): (Vec<&SavedEntity>, Vec<&SavedEntity>) = file.entities.iter().partition(|saved| waits(saved));
    report.matched += left.len();
    if let Some(mut behind) = world.get_resource_mut::<LeftBehind>() {
        left.into_iter().for_each(|saved| behind.keep(SavedEntity { later: saved.later.wrapping_add(later), ..saved.clone() }));
    }
    let wanted: HashSet<&str> = file.entities.iter().map(|saved| saved.id.as_str()).collect();
    let despawn_missing = world.resource::<SaveSettings>().despawn_missing;
    let extra: Vec<Entity> = world
        .query_filtered::<(Entity, Has<Saveable>, Option<&ObjectId>, Has<ControlledBy>, Option<&AsMade>), Or<(With<Saveable>, With<Made>)>>()
        .iter(world)
        .filter(|(entity, saveable, id, controlled, as_made)| {
            let made = hooks.is_some() && id.is_some_and(|id| id.is_made()) && as_made.is_none_or(|made| made.root == *entity);
            !controlled && ((*saveable && despawn_missing) || made)
        })
        .map(|(entity, ..)| entity)
        .filter(|entity| !names_of(world, *entity).any(|name| wanted.contains(name.as_str())))
        .collect();
    for entity in extra {
        if world.despawn(entity) {
            report.despawned += 1;
        }
    }
    let mut new = Vec::new();
    for saved in saved_here.iter().copied() {
        if applying.here.contains_key(&saved.id) {
            report.matched += 1;
            continue;
        }
        let object = id_by_name(&saved.id);
        let entity = match object {
            Some(id) => world.spawn(id).id(),
            None => world.spawn((Name::new(saved.id.clone()), Saveable::with_id(saved.id.clone()))).id(),
        };
        if saved.made && object.is_some() {
            world.entity_mut(entity).insert(Made);
        }
        applying.here.insert(saved.id.clone(), entity);
        new.push((entity, saved));
        report.spawned += 1;
    }
    let mut built = HashSet::new();
    if let Some(hooks) = hooks {
        // What they are made of, then their pieces have a name too.
        for (entity, saved) in &new {
            // A piece of an actor that comes with it.
            if world.get_entity(*entity).is_err() {
                continue;
            }
            applying.put(world, *entity, saved, &mut LoadReport::default());
            (hooks.build)(world, *entity);
            built.insert(*entity);
        }
        applying.here = by_name(world);
    }
    for saved in saved_here {
        if let Some(entity) = applying.here.get(&saved.id) {
            applying.put(world, *entity, saved, &mut report);
        }
    }
    // A piece that came with its actor takes the place of the one that waited for its name.
    for (entity, saved) in new {
        if applying.here.get(&saved.id).is_some_and(|other| *other != entity) && world.get_entity(entity).is_ok() {
            world.despawn(entity);
        }
    }

    for (path, value) in &file.resources {
        let id = registry.get_with_type_path(path).and_then(|registration| world.components().get_id(registration.type_id()));
        let Some(id) = id.filter(|id| world.resource_entities().get(*id).is_some()) else {
            report.skipped.push(format!("resource {path}: not present in this game"));
            continue;
        };
        match applying.read(world, path, value, 0) {
            Ok((_, value)) => {
                world.insert_reflect_resource(id, value);
                report.values += 1;
            }
            Err(reason) => report.skipped.push(format!("resource {reason}")),
        }
    }
    if let Some(hooks) = hooks {
        (hooks.settle)(world);
    }
    Ok(report)
}
