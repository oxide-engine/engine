//! Actors: objects made once and used many times (`docs/actors.md`).
//!
//! An actor is a file of the Content (`.oxactor`, made in the editor) or is
//! declared in Rust with [`ActorAppExt::add_actor`]. An entity with [`Actor`]
//! is an instance of it: the components and the objects of the actor are put in
//! the world, and the level saves only the name of the actor and what the
//! instance changes.
//!
//! - [`definition`]: from a file, or from code, to the objects of an actor;
//! - [`value`]: comparing and writing single values of components;
//! - [`instance`]: making an instance, finding what it changes, bringing it to
//!   a new version of its actor;
//! - [`engine`]: the actors that come with the engine;
//! - [`methods`]: what the editor asks.

use bevy::ecs::entity::MapEntities;
use bevy::ecs::world::EntityWorldMut;
use bevy::prelude::*;
use oxide_protocol::actors::SourcePlace;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

pub mod definition;
#[cfg(feature = "physics")]
pub mod engine;
pub mod instance;
pub(crate) mod methods;
pub mod value;
#[cfg(feature = "render")]
pub(crate) mod window;

pub use definition::{Definition, ROOT};
pub use instance::{changes, spawn_actor};

/// An instance of an actor.
///
/// ```ignore
/// commands.spawn((Actor::new("doors/wooden.oxactor"), Transform::from_xyz(4.0, 0.0, 0.0)));
/// ```
///
/// Its objects appear in the same frame, after `Update` ([`ActorReady`] says
/// when); [`WorldActorExt::spawn_actor`] makes them at once. A component put on the entity
/// together with `Actor` wins over the one of the actor.
#[derive(Component, Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Component, Default)]
#[require(Transform, Visibility)]
pub struct Actor {
    /// Content path of the file, or the name of an actor declared in code.
    pub actor: String,
    /// What this instance changes, to be applied: once it is, the list is empty and
    /// the changes are in the components. Saving a level fills it in again.
    #[entities]
    pub changes: Vec<ActorChange>,
}

impl Actor {
    pub fn new(actor: impl Into<String>) -> Self {
        Self { actor: actor.into(), changes: Vec::new() }
    }
}

/// A value of an instance that differs from its actor.
#[derive(Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Default)]
pub struct ActorChange {
    /// The object: empty for the root, `4177` for one of the actor, `4177/82`
    /// for one of an actor inside it.
    pub object: String,
    /// Full name of the component.
    pub component: String,
    /// Where in the component (`.speed`); empty for all of it.
    pub field: String,
    /// The value, in RON. Empty when the component is taken away or the
    /// value is an entity of the level.
    pub value: String,
    /// The component (or the entry of a list) is not there in this instance.
    pub removed: bool,
    pub entity: Option<Entity>,
}

impl MapEntities for ActorChange {
    fn map_entities<M: EntityMapper>(&mut self, mapper: &mut M) {
        self.entity.map_entities(mapper);
    }
}

/// On the objects of an actor's file, except its root: the number that instances
/// know them by.
#[derive(Component, Reflect, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[reflect(Component, Default)]
pub struct ActorObject {
    pub id: u32,
}

/// On the root of an actor: how it is shown. The instances do not have it.
#[derive(Component, Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Component, Default)]
pub struct ActorClass {
    /// Name of the icon (`character`, `door`, `light`…); empty: chosen from
    /// what is in the actor.
    pub icon: String,
    /// Where it is listed among the actors to place.
    pub category: String,
    pub description: String,
}

/// An object of an instance, below its root.
#[derive(Component, Reflect, Clone, Debug, PartialEq)]
#[reflect(Component)]
pub struct ActorPart {
    #[entities]
    pub instance: Entity,
    /// As [`ActorChange::object`].
    pub object: String,
}

/// The objects of this instance are in the world: which actor they were made from.
#[derive(Component, Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Component, Default)]
pub struct ActorState {
    pub actor: String,
    /// [`Definition::version`].
    pub version: u64,
}

/// On the root of an actor open in a window: its objects are disabled entities.
#[derive(Component)]
pub(crate) struct ActorDocument;

/// Triggered on an instance when all its objects are in the world.
#[derive(EntityEvent, Clone, Debug)]
pub struct ActorReady {
    pub entity: Entity,
}

/// The components of this module that are state of the world, not of the level.
pub(crate) const RUNTIME_TYPES: &[&str] = &["oxide_runtime::actors::ActorPart", "oxide_runtime::actors::ActorState"];
pub(crate) const ACTOR: &str = "oxide_runtime::actors::Actor";

/// What an actor declared in code is called and how it is shown.
#[derive(Clone)]
pub struct ActorInfo {
    pub name: String,
    pub icon: String,
    pub category: String,
    pub description: String,
    pub(crate) engine: bool,
    pub(crate) on_spawn: Option<Hook>,
}

type Hook = Arc<dyn Fn(&mut EntityWorldMut) + Send + Sync>;

impl ActorInfo {
    pub fn new(name: impl Into<String>) -> Self {
        Self { name: name.into(), icon: String::new(), category: String::new(), description: String::new(), engine: false, on_spawn: None }
    }

    /// Name of the icon in the editor; without it the icon is chosen from what is in the actor.
    pub fn icon(mut self, icon: impl Into<String>) -> Self {
        self.icon = icon.into();
        self
    }

    pub fn category(mut self, category: impl Into<String>) -> Self {
        self.category = category.into();
        self
    }

    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.description = description.into();
        self
    }

    /// Runs on every new instance, once its objects are there: for the
    /// components that cannot be reflected, which an actor cannot hold.
    pub fn on_spawn(mut self, hook: impl Fn(&mut EntityWorldMut) + Send + Sync + 'static) -> Self {
        self.on_spawn = Some(Arc::new(hook));
        self
    }
}

impl From<&str> for ActorInfo {
    fn from(name: &str) -> Self {
        Self::new(name)
    }
}

/// An actor declared in code.
#[derive(Clone)]
pub(crate) struct CodeActor {
    pub info: ActorInfo,
    pub source: SourcePlace,
    pub build: Hook,
}

/// The actors known to the game: the ones declared in code and the files read so far.
#[derive(Resource, Default)]
pub struct ActorLibrary {
    pub(crate) code: BTreeMap<String, CodeActor>,
    /// Text of the files, when it is newer than the imported one (just saved
    /// by the editor) or there is no project (tests).
    pub(crate) texts: HashMap<String, String>,
    pub(crate) definitions: HashMap<String, Arc<Definition>>,
    pub(crate) versions: u64,
    /// Files that changed during Play: the instances follow them at Stop, when
    /// the level they are in is back.
    pub(crate) waiting: Vec<(String, Option<String>)>,
}

impl ActorLibrary {
    /// Gives the text of a file that is not in the project's assets.
    pub fn add_text(&mut self, path: impl Into<String>, text: impl Into<String>) {
        self.texts.insert(path.into(), text.into());
    }
}

pub trait ActorAppExt {
    /// Declares an actor in code: `build` receives its root. It is listed
    /// in the editor, placed in levels and spawned like one made there.
    fn add_actor(&mut self, info: impl Into<ActorInfo>, build: impl Fn(&mut EntityWorldMut) + Send + Sync + 'static) -> &mut Self;
}

impl ActorAppExt for App {
    #[track_caller]
    fn add_actor(&mut self, info: impl Into<ActorInfo>, build: impl Fn(&mut EntityWorldMut) + Send + Sync + 'static) -> &mut Self {
        let place = std::panic::Location::caller();
        let info = info.into();
        let source = SourcePlace { file: place.file().replace('\\', "/"), line: place.line() };
        let mut library = self.world_mut().get_resource_or_init::<ActorLibrary>();
        if library.code.get(&info.name).is_some_and(|other| !other.info.engine) {
            warn!("the actor {} is declared twice: the last one is used", info.name);
        }
        library.code.insert(info.name.clone(), CodeActor { info, source, build: Arc::new(build) });
        self
    }
}

pub trait WorldActorExt {
    /// Puts an instance in the world, with all its objects.
    fn spawn_actor(&mut self, actor: &str, transform: Transform) -> Result<Entity, String>;
}

impl WorldActorExt for World {
    fn spawn_actor(&mut self, actor: &str, transform: Transform) -> Result<Entity, String> {
        spawn_actor(self, actor, transform)
    }
}

pub(crate) fn plugin(app: &mut App) {
    app.init_resource::<ActorLibrary>()
        .register_type::<Actor>()
        .register_type::<ActorObject>()
        .register_type::<ActorClass>()
        .register_type::<ActorPart>()
        .register_type::<ActorState>()
        .register_type::<oxide_remote::AssetPart>()
        .add_systems(SpawnScene, instance::spawn_waiting.run_if(instance::any_waiting));
    #[cfg(feature = "physics")]
    engine::plugin(app);
    #[cfg(feature = "gameplay")]
    app.insert_resource(
        oxide_gameplay::prelude::PlayerActorSpawner::new(|commands, actor, at| {
            commands.spawn((Name::new(methods::label(actor).to_owned()), Actor::new(actor), at)).id()
        })
        .like(|commands, like, at| {
            let made = commands.spawn(at).id();
            commands.queue(move |world: &mut World| {
                let name = world.get::<Name>(like).cloned();
                let Some(actor) = world.get::<Actor>(like).map(|actor| actor.actor.clone()) else {
                    warn!("the character of the level is not an actor: only one player can have it. A Player Start with an actor gives one to everybody");
                    world.despawn(made);
                    return;
                };
                if let Ok(mut made) = world.get_entity_mut(made) {
                    made.insert((Actor::new(actor), name.unwrap_or_else(|| Name::new("Player"))));
                }
            });
            made
        }),
    );
    #[cfg(feature = "render")]
    window::plugin(app);
}

#[cfg(test)]
pub(crate) mod tests;
#[cfg(test)]
mod window_tests;
