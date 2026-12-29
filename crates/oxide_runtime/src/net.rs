//! Several players on several machines (`docs/multiplayer.md`): the part that knows levels and
//! actors.
//!
//! - **The same object everywhere.** What a level places gets its [`ObjectId`] from the file,
//!   what an actor is made of from the actor, what is made during play from the server. It
//!   is how the others find the object that a piece of news is about.
//! - **What is made during play** travels as its path and what it changes ([`MadeActor`]):
//!   every machine builds it from its own files.
//! - **The level** of the match: a client opens the one the server is in before it gets the
//!   world.
//! - How a game is started into a match (`--oxide-host`, `--oxide-join`), and the
//!   `oxide.net.*` methods.

use bevy::ecs::entity_disabling::Disabled;
use bevy::prelude::*;
use bevy::remote::BrpResult;
use oxide_gameplay::flow::MatchScoped;
use oxide_gameplay::online::RemotePlayer;
use oxide_gameplay::prelude::*;
use oxide_gameplay::save::AsMade;
use oxide_net::online::replicon::prelude::*;
use oxide_net::online::{
    GameName, HostOptions, JoinOptions, LevelReady, LookForServers, MatchLevel, NetClock, PlaceSystems, ServerList, Session, SessionRequest, SessionState, SlowNetwork, WhoIAm,
};
use oxide_net::{Made, ObjectId};
use oxide_physics::{CharacterHistory, Collider, RigidBody};
use oxide_protocol::LaunchArgs;
use oxide_protocol::net::{self as protocol, MatchLaunch, NetHost, NetJoin, NetKick, NetLook, NetPlayer, NetServer, NetServers, NetSlow, NetStatus, methods};
use oxide_remote::{AssetPart, CurrentLevel, EditorOnly, OxideRemotePlugin, internal_error, invalid_params, parse_params};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::actors::characters::AddedInLevel;
use crate::actors::{Actor, ActorChange, ActorPart, ActorState};
use crate::instances::AssetInstance;
use crate::primitives::{BaseColor, Shape};

/// An instance of an actor made during play, as the others are told of it.
#[derive(Component, Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Component, Default)]
pub struct MadeActor {
    pub actor: String,
    /// What it changed of its actor when it was made.
    #[entities]
    pub changes: Vec<ActorChange>,
    /// What it has besides its actor: a character like the one of the level.
    #[entities]
    pub added: AddedInLevel,
    /// Where it was made: for what is not told where it is, and for the scale.
    pub at: Transform,
}

/// The objects of the level that the match has taken away. Who comes later has them in the
/// level, and takes them away too.
#[derive(Resource, Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Resource, Default)]
pub struct GoneObjects {
    pub objects: Vec<u64>,
}

/// Counts what is made during play, for the ids.
#[derive(Resource)]
struct Making {
    match_id: u64,
    count: u64,
}

/// The level is being replaced: its objects are not taken away by the match.
#[derive(Resource)]
struct Replacing;

/// The components of this module that are state of the world, not of the level.
pub(crate) const RUNTIME_TYPES: &[&str] = &["oxide_runtime::net::MadeActor", "oxide_net::id::ObjectId", "oxide_runtime::net::scripts::ScriptFields", "oxide_runtime::net::scripts::SavedScript"];

pub(crate) struct NetGluePlugin {
    pub launch: LaunchArgs,
    pub title: String,
}

impl Plugin for NetGluePlugin {
    fn build(&self, app: &mut App) {
        let who = who_i_am(&crate::diagnostics::user_data_dir(&self.title), &self.launch);
        app.insert_resource(who)
            .insert_resource(GameName(self.title.clone()))
            .insert_resource(Making { match_id: random(), count: 0 })
            .share_resource::<GoneObjects>()
            .init_resource::<GoneObjects>()
            .share_made::<ObjectId>()
            .share_made::<MadeActor>()
            // What is made without an actor, from the engine's own pieces.
            .share_made::<Name>()
            .share_made::<Shape>()
            .share_made::<BaseColor>()
            .share_made::<AssetInstance>()
            .share_made::<RigidBody>()
            .share_made::<Collider>()
            .share_too::<Visibility>()
            .share_too::<ActorPart>()
            .share_too::<ChildOf>()
            .add_observer(taken_away)
            .add_observer(build_made_actor)
            .add_observer(go_to_the_level)
            .add_systems(PostStartup, name_what_the_code_made.after(crate::scene::StartLevelSystems))
            .add_systems(PreUpdate, take_away_gone.after(PlaceSystems::Show).run_if(is_client))
            .add_systems(FixedPostUpdate, name_objects.before(PlaceSystems::Take).run_if(in_state(ServerState::Running)))
            // Before what the server says of them arrives.
            .add_systems(Last, name_parts.run_if(is_client))
            .add_systems(PostUpdate, follow_level.before(ServerSystems::Send).run_if(oxide_net::has_authority));
        #[cfg(feature = "render")]
        app.add_plugins(world_times::plugin);
        #[cfg(feature = "tarsia")]
        app.add_plugins(scripts::plugin);
        saves::plugin(app, &self.launch);
        if let Some(into) = self.launch.into_match.clone() {
            // From the first frame: nothing of a game played alone may begin.
            if matches!(into, MatchLaunch::Join { .. }) {
                app.insert_resource(Role::Client);
            }
            if matches!(into, MatchLaunch::Serve { .. }) {
                app.add_systems(Update, begin_by_itself);
            }
            // A password on the command line can be read by whoever looks at the programs that run.
            let password = self.launch.password.clone().or_else(|| std::env::var("OXIDE_PASSWORD").ok()).unwrap_or_default();
            let max_players = self.launch.max_players.unwrap_or(HostOptions::default().max_players);
            let or_from = |given: Option<String>, variable: &str| given.or_else(|| std::env::var(variable).ok()).unwrap_or_default();
            let name = or_from(self.launch.server_name.clone(), "OXIDE_SERVER_NAME");
            let mut announce = self.launch.announce.clone();
            announce.extend(protocol::addresses(&or_from(None, "OXIDE_ANNOUNCE")));
            app.add_systems(PostStartup, (move |mut requests: MessageWriter<SessionRequest>| {
                let host = |port, dedicated| HostOptions {
                    port,
                    dedicated,
                    max_players,
                    password: password.clone(),
                    name: name.clone(),
                    announce: announce.clone(),
                    ..default()
                };
                requests.write(match &into {
                    MatchLaunch::Host { port } => SessionRequest::Host(host(*port, false)),
                    MatchLaunch::Serve { port } => SessionRequest::Host(host(*port, true)),
                    // Started together with the server, as the editor does: that one may still be opening its level.
                    MatchLaunch::Join { address } => SessionRequest::Join(JoinOptions { address: address.clone(), password: password.clone(), patience: Duration::from_secs(30) }),
                });
            })
            .after(crate::scene::StartLevelSystems));
        }
    }
}

/// How long a server shows the end of a match before it begins the next one (s).
const BETWEEN_MATCHES: f32 = 15.0;

/// Nobody sits at a dedicated server to press Play, in the menu or when a match is over.
fn begin_by_itself(state: Res<State<GameState>>, time: Res<Time<Real>>, mut waited: Local<f32>, mut asked: Local<bool>, mut flow: MessageWriter<GameFlow>) {
    let wait = match state.get() {
        GameState::MainMenu => 0.0,
        GameState::MatchOver => BETWEEN_MATCHES,
        _ => {
            (*waited, *asked) = (0.0, false);
            return;
        }
    };
    *waited += time.delta_secs();
    if *waited >= wait && !std::mem::replace(&mut *asked, true) {
        flow.write(GameFlow::StartMatch);
    }
}

fn is_client(role: Res<Role>) -> bool {
    *role == Role::Client
}

fn random() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    std::hash::RandomState::new().build_hasher().finish()
}

/// The same person every time the game is played on this machine: the number is made the
/// first time, and kept next to the saves.
fn who_i_am(folder: &Path, launch: &LaunchArgs) -> WhoIAm {
    let file: PathBuf = folder.join("player.txt");
    let known = std::fs::read_to_string(&file).ok().and_then(|text| u64::from_str_radix(text.trim(), 16).ok());
    let identity = known.unwrap_or_else(|| {
        let identity = random();
        if let Err(err) = std::fs::create_dir_all(folder).and_then(|()| std::fs::write(&file, format!("{identity:016x}\n"))) {
            warn!("match: who plays cannot be remembered ({}): {err}", file.display());
        }
        identity
    });
    // Several games of the same person, to try a match on one machine.
    let identity = if launch.player == 0 { identity } else { ObjectId(identity).part(&launch.player.to_string()).0 };
    let name = launch.player_name.clone().unwrap_or_default();
    WhoIAm { name, identity }
}

// ---- the same object everywhere

/// The objects of a level that was just read: their numbers in the file and the
/// entities they became. The match has not taken any away yet.
pub(crate) fn name_level(world: &mut World, level: &str, objects: impl IntoIterator<Item = (u64, Entity)>) {
    name_objects_of_the_level(world, level, &objects.into_iter().collect::<Vec<_>>());
    if let Some(mut gone) = world.get_resource_mut::<GoneObjects>().filter(|gone| !gone.objects.is_empty()) {
        gone.objects.clear();
    }
}

/// Some objects of a level that is open have arrived.
pub(crate) fn name_objects_of_the_level(world: &mut World, level: &str, objects: &[(u64, Entity)]) {
    for (number, entity) in objects {
        if let Ok(mut entity) = world.get_entity_mut(*entity) {
            entity.insert(ObjectId::placed(level, *number));
        }
    }
}

pub(crate) fn replacing(world: &mut World, on: bool) {
    if on {
        world.insert_resource(Replacing);
    } else {
        world.remove_resource::<Replacing>();
    }
}

/// A game can make its level in code: every machine makes the same, and the names tell the
/// objects apart.
fn name_what_the_code_made(world: &mut World) {
    let mut made: Vec<(Entity, String)> = world
        .query_filtered::<(Entity, &Name), (With<Transform>, Without<ObjectId>, Without<EditorOnly>, Without<AssetPart>, Without<MatchScoped>)>()
        .iter(world)
        .map(|(entity, name)| (entity, name.as_str().to_owned()))
        .collect();
    made.sort();
    let mut seen = std::collections::HashMap::<String, u32>::new();
    for (entity, name) in made {
        let count = seen.entry(name.clone()).or_default();
        let id = ObjectId::placed("code", *count as u64).part(&name);
        *count += 1;
        world.entity_mut(entity).insert(id);
    }
}

type NewActors = (With<Actor>, With<ActorState>, Without<ObjectId>, Without<ActorPart>, Without<EditorOnly>, Without<OnlyHere>, Without<Disabled>);

/// On the server: everything that the others are told of gets the id by which they know it.
fn name_objects(world: &mut World, mut told: Local<bool>) {
    name_all(world, &mut told);
}

/// `told`: the warning about what cannot have one was given.
fn name_all(world: &mut World, told: &mut bool) {
    // An actor that the match made is always for everybody.
    let actors: Vec<Entity> = world.query_filtered::<Entity, NewActors>().iter(world).collect();
    for root in actors {
        let id = next_id(world);
        let actor = world.get::<Actor>(root).map(|actor| actor.actor.clone()).unwrap_or_default();
        let added = world.get::<AddedInLevel>(root).cloned().unwrap_or_default();
        let made = MadeActor { actor, changes: crate::actors::changes(world, root), added, at: world.get::<Transform>(root).copied().unwrap_or_default() };
        // What it names in the level is the same object for the others only if they are told
        // of it, also when nothing else of it is shared: a floor, a wall.
        let named = made.changes.iter().filter_map(|change| change.entity).chain(made.added.named.iter().map(|named| named.entity));
        for object in named.collect::<Vec<_>>() {
            if world.get::<ObjectId>(object).is_some() && world.get::<OnlyHere>(object).is_none() {
                world.entity_mut(object).insert(Replicated);
            }
        }
        world.entity_mut(root).insert((id, Made, made, Replicated));
        saves::mark(world, root);
    }
    name_parts(world);
    let unnamed: Vec<(Entity, bool)> = world
        .query_filtered::<(Entity, Has<ActorPart>), (With<Replicated>, With<Transform>, Without<ObjectId>)>()
        .iter(world)
        .collect();
    for (entity, part) in unnamed {
        if part {
            // A piece of something that has no name itself: an actor open in a window.
            world.entity_mut(entity).remove::<Replicated>();
            continue;
        }
        let id = next_id(world);
        world.entity_mut(entity).insert((id, Made));
    }
    // What hangs from something needs it there first.
    loop {
        let parents: Vec<(Entity, Entity)> = world
            .query_filtered::<(Entity, &ChildOf), With<Replicated>>()
            .iter(world)
            .filter(|(_, parent)| world.get::<Replicated>(parent.parent()).is_none())
            .map(|(entity, parent)| (entity, parent.parent()))
            .collect();
        if parents.is_empty() {
            break;
        }
        for (child, parent) in parents {
            if world.get::<ObjectId>(parent).is_some() {
                world.entity_mut(parent).insert(Replicated);
            } else {
                if !std::mem::replace(told, true) {
                    let name = |entity: Entity| world.get::<Name>(entity).map_or_else(|| entity.to_string(), |name| name.as_str().to_owned());
                    warn!("match: the others are not told of {}: it hangs from {}, which only this machine knows", name(child), name(parent));
                }
                world.entity_mut(child).remove::<Replicated>();
            }
        }
    }
}

fn next_id(world: &mut World) -> ObjectId {
    let mut making = world.resource_mut::<Making>();
    making.count += 1;
    ObjectId::made(making.match_id, making.count)
}

/// The pieces of an actor are named after it.
pub(crate) fn name_parts(world: &mut World) {
    let parts: Vec<(Entity, ObjectId, Option<AsMade>)> = world
        .query_filtered::<(Entity, &ActorPart), Without<ObjectId>>()
        .iter(world)
        .filter_map(|(entity, part)| {
            let root = world.get_entity(part.instance).ok()?;
            let as_made = root.get::<AsMade>().map(|made| AsMade { part: part.object.clone(), ..made.clone() });
            Some((entity, root.get::<ObjectId>()?.part(&part.object), as_made))
        })
        .collect();
    for (entity, id, as_made) in parts {
        let mut entity = world.entity_mut(entity);
        entity.insert(id);
        if let Some(as_made) = as_made {
            entity.insert(as_made);
        }
    }
}

/// An object of the level that is no more: who joins later has to know.
#[allow(clippy::too_many_arguments)]
fn taken_away(
    removed: On<Remove<ObjectId>>,
    ids: Query<&ObjectId>,
    parts: Query<&ActorPart>,
    role: Res<Role>,
    replacing: Option<Res<Replacing>>,
    editor: Option<Res<crate::EditorState>>,
    gone: Option<ResMut<GoneObjects>>,
    mut commands: Commands,
) {
    if !role.has_authority() || replacing.is_some() || editor.is_some_and(|editor| !editor.playing) {
        return;
    }
    let Ok(id) = ids.get(removed.entity).copied() else { return };
    if !id.is_made() {
        gone.into_iter().for_each(|mut gone| gone.objects.push(id.0));
        return;
    }
    // A piece of an actor made during play, when the actor stays: whoever makes it again,
    // from its file, must take that piece away.
    if let Ok(root) = parts.get(removed.entity).map(|part| part.instance) {
        commands.queue(move |world: &mut World| {
            if world.get_entity(root).is_ok_and(|root| root.contains::<ObjectId>()) {
                world.resource_mut::<GoneObjects>().objects.push(id.0);
            }
        });
    }
}

fn take_away_gone(gone: Res<GoneObjects>, objects: Query<(Entity, Ref<ObjectId>)>, mut commands: Commands) {
    if gone.objects.is_empty() {
        return;
    }
    // Also when the object comes after the news: the piece of an actor that is built now.
    let news = gone.is_changed();
    let mut here = objects.iter().filter(|(_, id)| news || id.is_added()).peekable();
    if here.peek().is_none() {
        return;
    }
    let gone: std::collections::HashSet<u64> = gone.objects.iter().copied().collect();
    for (entity, _) in here.filter(|(_, id)| gone.contains(&id.0)) {
        commands.entity(entity).try_despawn();
    }
}

/// The entity becomes the instance that was made: its objects are not there yet.
fn put(world: &mut World, entity: Entity, made: MadeActor) {
    if !made.added.components.is_empty()
        && let Err(err) = crate::actors::characters::add(world, entity, &made.added)
    {
        warn!("match: {} is without what its level adds: {err}", made.actor);
    }
    world.entity_mut(entity).insert(Actor { actor: made.actor, changes: made.changes });
}

/// On a client: the actor is built from our own files.
fn build_made_actor(arrived: On<Insert<MadeActor>>, made: Query<(&MadeActor, Has<Transform>)>, role: Res<Role>, mut commands: Commands) {
    if *role != Role::Client {
        return;
    }
    let Ok((made, placed)) = made.get(arrived.entity) else { return };
    if !placed {
        commands.entity(arrived.entity).try_insert(made.at);
    }
    let (entity, made) = (arrived.entity, made.clone());
    commands.queue(move |world: &mut World| {
        if world.get_entity(entity).is_ok() {
            put(world, entity, made);
        }
    });
}

// ---- the level

/// The match is where this program is.
fn follow_level(current: Res<CurrentLevel>, mut level: ResMut<MatchLevel>, play: Option<Res<PlayedLevel>>) {
    let next = match &play {
        // What is open in the editor, not what is on disk.
        Some(play) => MatchLevel { path: play.level.clone(), generation: current.generation as u32, file: Some(play.file.to_string_lossy().into_owned()) },
        None => MatchLevel { path: current.path.clone().unwrap_or_default(), generation: current.generation as u32, file: None },
    };
    level.set_if_neq(next);
}

/// During Play in the editor with several players: the level as it was when Play began,
/// written for the other games.
#[derive(Resource, Clone, Debug)]
pub(crate) struct PlayedLevel {
    pub level: String,
    pub file: PathBuf,
}

/// What a server may ask to open: a level of the Content. A file of the disk only from a
/// server on this same machine (Play in the editor): one that is somewhere else could name
/// a folder of the network, and Windows would introduce us to it.
fn may_open(level: &MatchLevel, address: &str) -> bool {
    let inside = !level.path.contains("..") && !level.path.contains(':') && !level.path.starts_with(['/', '\\']);
    let here = address.starts_with("127.") || address.starts_with("localhost");
    if level.file.is_some() { here } else { inside }
}

/// Play in the editor with several players: the level as it is now is written for the other
/// games, and they can join. Answers with where.
pub(crate) fn open_play(world: &mut World, players: u32) -> Result<String, String> {
    let level = world.get_resource::<CurrentLevel>().and_then(|level| level.path.clone()).unwrap_or_else(|| "untitled".to_owned());
    let (text, _) = crate::mosaic::level::text(world)?;
    let entities = crate::scene::scene_entities(world);
    let file = std::env::temp_dir().join(format!("oxide-play-{}.{}", oxide_platform::process_id(), crate::scene::SCENE_EXTENSION));
    std::fs::write(&file, text).map_err(|err| format!("{}: {err}", file.display()))?;
    let numbered = |entity: &Entity| Some((world.get::<crate::numbers::LevelObject>(*entity)?.0, *entity));
    let objects: Vec<(u64, Entity)> = entities.iter().filter_map(numbered).collect();
    name_level(world, &level, objects);
    world.insert_resource(PlayedLevel { level, file });
    let options = HostOptions { port: 0, max_players: players.max(2), this_machine_only: true, ..default() };
    let port = oxide_net::online::host_now(world, options)?;
    Ok(format!("127.0.0.1:{port}"))
}

/// Stop: the others are sent home.
pub(crate) fn close_play(world: &mut World) {
    if let Some(play) = world.remove_resource::<PlayedLevel>() {
        let _ = std::fs::remove_file(play.file);
        world.write_message(SessionRequest::Leave);
    }
}

/// On a client: opens the level that the server is in.
fn go_to_the_level(level: On<MatchLevel>, role: Res<Role>, session: Res<Session>, mut commands: Commands) {
    if *role != Role::Client {
        return;
    }
    let level = level.event().clone();
    if !may_open(&level, &session.address) {
        error!("match: the server asked for a level that is not one: {:?}", level.path);
        commands.write_message(SessionRequest::Leave);
        return;
    }
    commands.queue(move |world: &mut World| {
        let opened = match (&level.file, level.path.as_str()) {
            // The game makes its own, which is there since the start.
            (None, "") => {
                let made: Vec<Entity> = world.query_filtered::<Entity, With<MatchScoped>>().iter(world).collect();
                for entity in made {
                    world.despawn(entity);
                }
                Ok(())
            }
            (Some(file), path) => std::fs::read_to_string(file)
                .map_err(|err| err.to_string())
                .and_then(|text| crate::scene::replace_scene(world, &text, path))
                .map(|_| world.get_resource_or_init::<CurrentLevel>().changed_to(Some(path.to_owned()))),
            (None, path) => crate::level::open_level(world, path).map(|_| ()),
        };
        match opened {
            Ok(()) => {
                info!("match: in the level {}", if level.path.is_empty() { "that the game makes" } else { &level.path });
                world.trigger(LevelReady { generation: level.generation });
            }
            Err(err) => {
                error!("match: cannot open the level {}: {err}", level.path);
                world.write_message(SessionRequest::Leave);
            }
        }
    });
}

// ---- the methods

pub(crate) fn register(plugin: OxideRemotePlugin) -> OxideRemotePlugin {
    plugin
        .with_method(methods::NET_STATUS, status_method)
        .with_method(methods::NET_HOST, host_method)
        .with_method(methods::NET_JOIN, join_method)
        .with_method(methods::NET_LEAVE, leave_method)
        .with_method(methods::NET_SERVERS, servers_method)
        .with_method(methods::NET_SLOW, slow_method)
        .with_method(methods::NET_KICK, kick_method)
}

fn optional<T: serde::de::DeserializeOwned + Default>(params: Option<Value>) -> Result<T, bevy::remote::BrpError> {
    match params {
        None | Some(Value::Null) => Ok(T::default()),
        params => parse_params(params),
    }
}

/// The match as a tool sees it.
pub fn status(world: &mut World) -> NetStatus {
    let role = *world.resource::<Role>();
    let session = world.resource::<Session>().clone();
    let slow = *world.resource::<SlowNetwork>();
    let clock = *world.resource::<NetClock>();
    let step = *world.resource::<Step>();
    let players: Vec<(PlayerState, bool, Option<Entity>)> = world
        .query::<(&PlayerState, Has<LocalPlayer>, Option<&Controls>)>()
        .iter(world)
        .map(|(player, local, controls)| (player.clone(), local, controls.and_then(Controls::pawn)))
        .collect();
    let mut players: Vec<NetPlayer> = players
        .into_iter()
        .map(|(player, local, pawn)| NetPlayer {
            number: player.number,
            name: player.name,
            local,
            ping_ms: player.ping_ms,
            score: player.score,
            lives_left: player.lives_left,
            pawn: pawn.map(Entity::to_bits),
            position: pawn.and_then(|pawn| world.get::<Transform>(pawn)).map(|at| at.translation.to_array()),
        })
        .collect();
    players.sort_by_key(|player| player.number);
    let shared_objects = world.query_filtered::<(), Or<(With<Replicated>, With<Remote>)>>().iter(world).count() as u32;
    let (mut sent, mut received) = (0.0, 0.0);
    if role == Role::Client {
        let stats = world.resource::<ClientStats>();
        (sent, received) = (stats.sent_bps, stats.received_bps);
    } else {
        for stats in world.query::<&ConnectedClientStats>().iter(world) {
            sent += stats.sent_bps;
            received += stats.received_bps;
        }
    }
    let (corrections, off) = world.query::<&CharacterHistory>().iter(world).next().map_or((0, 0.0), |history| (history.corrections, history.off));
    NetStatus {
        role: format!("{role:?}").to_lowercase(),
        state: format!("{:?}", session.state).to_lowercase(),
        port: session.port,
        address: session.address,
        max_players: session.max_players,
        error: session.error,
        step: step.0,
        level: world.get_resource::<CurrentLevel>().and_then(|level| level.path.clone()),
        players,
        shared_objects,
        slow: NetSlow { delay_ms: slow.delay_ms, jitter_ms: slow.jitter_ms, lost_percent: slow.lost_percent },
        sent,
        received,
        ahead: if role == Role::Client && clock.is_synced() { step.since(clock.heard) } else { 0 },
        corrections,
        off,
    }
}

fn status_method(In(_): In<Option<Value>>, world: &mut World) -> BrpResult {
    serde_json::to_value(status(world)).map_err(|err| internal_error(err.to_string()))
}

fn host_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let params: NetHost = optional(params)?;
    let defaults = HostOptions::default();
    world.write_message(SessionRequest::Host(HostOptions {
        port: params.port.unwrap_or(defaults.port),
        max_players: params.max_players.unwrap_or(defaults.max_players),
        this_machine_only: params.this_machine_only,
        password: params.password,
        dedicated: false,
        name: params.name,
        // A match for the games of this machine is of nobody else's interest.
        listed: !params.this_machine_only,
        announce: params.announce,
    }));
    Ok(json!({ "queued": true }))
}

fn join_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let params: NetJoin = parse_params(params)?;
    world.write_message(SessionRequest::Join(JoinOptions { address: params.address, password: params.password, ..default() }));
    Ok(json!({ "queued": true }))
}

fn servers_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    if params.is_some() {
        let NetLook { nearby, addresses } = parse_params(params)?;
        world.resource_mut::<ServerList>().looking = true;
        world.write_message(LookForServers { nearby, addresses });
    }
    let list = world.resource::<ServerList>();
    let servers = list.servers.iter().map(|server| NetServer {
        address: server.address.clone(),
        name: server.name.clone(),
        players: server.players,
        max_players: server.max_players,
        password: server.password,
        level: server.level.clone(),
        ping_ms: server.ping_ms,
        nearby: server.nearby,
        other_version: server.other_version,
    });
    serde_json::to_value(NetServers { servers: servers.collect(), looking: list.looking }).map_err(|err| internal_error(err.to_string()))
}

fn leave_method(In(_): In<Option<Value>>, world: &mut World) -> BrpResult {
    world.write_message(SessionRequest::Leave);
    Ok(json!({ "queued": true }))
}

fn slow_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let params: NetSlow = parse_params(params)?;
    let slow = SlowNetwork { delay_ms: params.delay_ms.max(0.0), jitter_ms: params.jitter_ms.max(0.0), lost_percent: params.lost_percent.clamp(0.0, 100.0) };
    *world.resource_mut::<SlowNetwork>() = slow;
    serde_json::to_value(NetSlow { delay_ms: slow.delay_ms, jitter_ms: slow.jitter_ms, lost_percent: slow.lost_percent }).map_err(|err| internal_error(err.to_string()))
}

fn kick_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let params: NetKick = parse_params(params)?;
    if world.resource::<Session>().state != SessionState::Hosting {
        return Err(invalid_params("only who hosts the match can send somebody away"));
    }
    let peer = world.query::<(&PlayerState, &RemotePlayer)>().iter(world).find(|(player, _)| player.number == params.number).map(|(_, remote)| remote.peer);
    let Some(peer) = peer else { return Err(invalid_params(format!("nobody who joined has the number {}", params.number))) };
    let reason = if params.reason.is_empty() { "you were sent away".to_owned() } else { params.reason };
    world.write_message(SessionRequest::Kick { peer, reason });
    Ok(json!({ "queued": true }))
}

/// The default port, for whoever writes it in a menu.
pub const DEFAULT_PORT: u16 = protocol::DEFAULT_PORT;

#[cfg(feature = "tarsia")]
pub(crate) mod scripts;
mod saves;
#[cfg(feature = "render")]
mod world_times;

#[cfg(test)]
mod tests;
