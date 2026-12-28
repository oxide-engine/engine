//! Hosting a match, joining one, and who is connected.
//!
//! Who joins says who they are ([`Hello`]); the server answers with the level
//! ([`MatchLevel`]) or with the reason for a no. The client opens the level and says so
//! ([`LevelReady`]): only then does it get the world. The same happens when the server
//! goes to another level.

use bevy::prelude::*;
use bevy_replicon::client::confirm_history::ConfirmHistory;
use bevy_replicon::prelude::*;
use bevy_replicon::shared::replicon_tick::RepliconTick;
use bevy_replicon_renet2::RenetChannelsExt;
use bevy_replicon_renet2::netcode::{
    ClientAuthentication, ConnectToken, NetcodeClientTransport, NetcodeDisconnectReason, NetcodeServerTransport, ServerAuthentication, ServerSetupConfig,
};
use bevy_replicon_renet2::renet2::{ConnectionConfig, RenetClient, RenetServer};
use serde::{Deserialize, Serialize};
use std::net::{Ipv4Addr, SocketAddr, ToSocketAddrs, UdpSocket};
use oxide_platform::time::{Duration, SystemTime, UNIX_EPOCH};

use super::browse::{Inbox, KnownServers, Sign};
use super::clock::NetClock;
use super::socket::{SharedSlowness, SlowNetwork, Socket};
use crate::{ObjectId, Role, Step};

/// The port of a match when nobody chose another.
pub const DEFAULT_PORT: u16 = 7777;

/// The most that can be connected: what netcode has room for.
const MOST_PEERS: u32 = 256;

/// Tells our packets from those of another program on the same port.
const PROTOCOL: u64 = 0x4f58_4944_454e_4554;

/// How to host.
#[derive(Clone, Debug, PartialEq)]
pub struct HostOptions {
    /// 0: any free one.
    pub port: u16,
    /// Whoever hosts included.
    pub max_players: u32,
    /// Nobody plays on this machine.
    pub dedicated: bool,
    /// Only for programs of this machine: Windows asks nothing about the firewall.
    pub this_machine_only: bool,
    /// Who does not know it stays out, and nobody on the way can read or change what is
    /// said. Empty: anybody may join, and the connection is open.
    pub password: String,
    /// What others read in the list of servers ([`LookForServers`](super::LookForServers)).
    pub name: String,
    /// It answers to who looks for a match: in the network of the house and, if its port is
    /// open, from outside.
    pub listed: bool,
    /// Servers of the game that keep a list, beside the [`KnownServers`](super::KnownServers)
    /// that a dedicated one tells by itself: this one tells them that it is there.
    pub announce: Vec<String>,
}

impl Default for HostOptions {
    fn default() -> Self {
        Self {
            port: DEFAULT_PORT,
            max_players: 8,
            dedicated: false,
            this_machine_only: false,
            password: String::new(),
            name: String::new(),
            listed: true,
            announce: Vec::new(),
        }
    }
}

/// Where to join.
#[derive(Clone, Debug, PartialEq)]
pub struct JoinOptions {
    /// An address or a name, with the port if it is not [`DEFAULT_PORT`].
    pub address: String,
    /// The one of [`HostOptions::password`].
    pub password: String,
    /// How long to knock before saying that nobody answers.
    pub patience: Duration,
}

impl Default for JoinOptions {
    fn default() -> Self {
        Self { address: String::new(), password: String::new(), patience: Duration::from_secs(8) }
    }
}

/// What to do with the match.
#[derive(Message, Clone, Debug, PartialEq)]
pub enum SessionRequest {
    /// Others can join from now on, also in the middle of a game.
    Host(HostOptions),
    Join(JoinOptions),
    /// Stop hosting, or go away.
    Leave,
    /// Send somebody away.
    Kick { peer: Entity, reason: String },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Reflect)]
pub enum SessionState {
    /// Nobody else.
    #[default]
    Offline,
    Hosting,
    /// Nobody has answered yet.
    Connecting,
    /// Inside, opening the level.
    Loading,
    /// In somebody else's match.
    Playing,
}

/// The match of this program, for menus and tools.
#[derive(Resource, Reflect, Clone, Debug, Default)]
#[reflect(Resource, Default)]
pub struct Session {
    pub state: SessionState,
    /// The port others join at, while hosting.
    pub port: u16,
    pub max_players: u32,
    /// Where we joined, or tried to.
    pub address: String,
    /// Why the last match ended or could not be joined. Empty when nothing went wrong.
    pub error: String,
}

/// Who plays on this machine, as the others will know them.
#[derive(Resource, Clone, Debug, PartialEq)]
pub struct WhoIAm {
    /// Empty: Player 1, Player 2… as they come.
    pub name: String,
    /// Always the same for this person: their things in a saved world are found by it.
    pub identity: u64,
}

impl Default for WhoIAm {
    fn default() -> Self {
        Self { name: String::new(), identity: random() }
    }
}

/// On the server: somebody who is connected. On the entity of their connection.
#[derive(Component, Clone, Debug)]
pub struct Peer {
    pub name: String,
    pub identity: u64,
    /// The newest step for which their input arrived.
    pub newest_input: Option<u32>,
    /// Since which leap of its clock; `None`: nothing was heard yet.
    pub leap: Option<u8>,
    /// They have the level, and see the world.
    pub ready: bool,
}

/// On the server: somebody was let in. They do not have the level yet.
#[derive(Event, Clone, Debug)]
pub struct PeerJoined {
    pub peer: Entity,
}

/// On the server: they have the level, and get the world from now on. Again after every
/// change of level.
#[derive(Event, Clone, Debug)]
pub struct PeerReady {
    pub peer: Entity,
}

/// On the server: they are gone. The entity is still there.
#[derive(Event, Clone, Debug)]
pub struct PeerLeft {
    pub peer: Entity,
    pub name: String,
    pub identity: u64,
}

/// The match is over for this program: it left, was sent away, or lost the server.
#[derive(Event, Clone, Debug)]
pub struct SessionEnded {
    /// Empty: because it wanted to.
    pub reason: String,
    /// What this program was in the match.
    pub role: Role,
}

/// The level that is played. On the server the runtime writes it; on a client it is what
/// the server said: whoever opens levels opens it and triggers [`LevelReady`].
#[derive(Resource, Event, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MatchLevel {
    /// In the Content. Empty: the game makes its own world.
    pub path: String,
    /// Changes every time a level is opened, also the same one again.
    pub generation: u32,
    /// On the same machine, a file that is newer than the level: what is open in the editor.
    pub file: Option<String>,
}

/// On a client: the level of this generation is open.
#[derive(Event, Clone, Copy, Debug, Serialize, Deserialize)]
pub struct LevelReady {
    pub generation: u32,
}

/// The first thing a client says.
#[derive(Event, Clone, Debug, Serialize, Deserialize)]
struct Hello {
    protocol: ProtocolHash,
    name: String,
    identity: u64,
}

/// Go and open this level; what is of an older step belongs to the one before.
#[derive(Event, Clone, Debug, Serialize, Deserialize)]
struct Welcome {
    level: MatchLevel,
    step: u32,
}

#[derive(Event, Clone, Debug, Serialize, Deserialize)]
struct Goodbye {
    reason: String,
}

#[derive(Event, Clone, Copy, Debug, Serialize, Deserialize)]
struct Ready {
    generation: u32,
}

/// The step at which the level of the match was opened on the server.
#[derive(Resource, Default)]
struct LevelStep(u32);

/// Why we are about to be disconnected, if the server said so.
#[derive(Resource, Default)]
struct Told(String);

/// Goes on for a few frames, so that the last words leave.
#[derive(Resource)]
struct Closing {
    frames: u32,
    then: Option<SessionRequest>,
}

#[derive(Resource, Default)]
struct Slowness(SharedSlowness);

pub(crate) fn plugin(app: &mut App) {
    app.init_resource::<Session>()
        .init_resource::<WhoIAm>()
        .init_resource::<MatchLevel>()
        .init_resource::<LevelStep>()
        .init_resource::<Told>()
        .init_resource::<SlowNetwork>()
        .init_resource::<Slowness>()
        .register_type::<Session>()
        .register_type::<SlowNetwork>()
        .add_message::<SessionRequest>()
        .add_client_event::<Hello>(Channel::Ordered)
        .add_client_event::<Ready>(Channel::Ordered)
        .add_server_event::<Welcome>(Channel::Ordered)
        .make_event_independent::<Welcome>()
        .add_server_event::<Goodbye>(Channel::Ordered)
        .make_event_independent::<Goodbye>()
        .add_observer(let_in)
        .add_observer(level_is_open)
        .add_observer(gone)
        .add_observer(welcomed)
        .add_observer(told_why)
        .add_observer(say_ready)
        .add_observer(forget_the_old_level)
        .add_systems(OnEnter(ClientState::Connected), say_hello)
        .add_systems(PreUpdate, (watch_the_connection, knock_again).chain().after(ClientSystems::Receive))
        .add_systems(First, (slow_down, answer_requests, close).chain())
        .add_systems(PostUpdate, change_level.before(ServerSystems::Send));
}

pub(crate) fn random() -> u64 {
    // A new hasher is seeded by the system: enough to tell people apart, not a secret.
    use std::hash::{BuildHasher, Hasher};
    std::hash::RandomState::new().build_hasher().finish()
}

fn now() -> Duration {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default()
}

fn slow_down(slow: Res<SlowNetwork>, shared: Res<Slowness>, time: Res<Time<Real>>) {
    shared.0.set(*slow, time.elapsed());
}

fn answer_requests(world: &mut World) {
    let requests: Vec<SessionRequest> = world.resource_mut::<Messages<SessionRequest>>().drain().collect();
    for request in requests {
        // A match closes before another one opens.
        if let Some(mut closing) = world.get_resource_mut::<Closing>() {
            closing.then = Some(request);
            continue;
        }
        if !matches!(request, SessionRequest::Kick { .. }) && world.resource::<Session>().state != SessionState::Offline {
            end(world, String::new());
            let then = (request != SessionRequest::Leave).then_some(request);
            match world.get_resource_mut::<Closing>() {
                Some(mut closing) => closing.then = then,
                None => {
                    if let Some(then) = then {
                        world.write_message(then);
                    }
                }
            }
            continue;
        }
        begin(world, request);
    }
}

/// Hosts at once, without waiting for the next frame: whoever starts the games that will
/// join needs the port. Answers with it.
pub fn host_now(world: &mut World, options: HostOptions) -> Result<u16, String> {
    if world.contains_resource::<Closing>() {
        // What is left of the last match: nobody of it needs more.
        world.resource_mut::<Closing>().frames = 1;
        close(world);
    }
    if world.resource::<Session>().state != SessionState::Offline {
        return Err("there is a match already".to_owned());
    }
    begin(world, SessionRequest::Host(options));
    let session = world.resource::<Session>();
    if session.state == SessionState::Hosting { Ok(session.port) } else { Err(session.error.clone()) }
}

fn begin(world: &mut World, request: SessionRequest) {
    super::share::name_resources(world);
    match request {
        SessionRequest::Host(options) => {
            let hosted = host(world, &options);
            let mut session = world.resource_mut::<Session>();
            match hosted {
                Ok(port) => {
                    info!("match: open on port {port}, for {} players", options.max_players);
                    *session = Session { state: SessionState::Hosting, port, max_players: options.max_players, ..default() };
                    world.insert_resource(if options.dedicated { Role::Server } else { Role::Host });
                }
                Err(err) => {
                    error!("match: cannot be opened: {err}");
                    *session = Session { error: err, ..default() };
                }
            }
        }
        SessionRequest::Join(options) => {
            let joined = join(world, &options);
            let mut session = world.resource_mut::<Session>();
            match joined {
                Ok((address, key)) => {
                    info!("match: joining {address}");
                    *session = Session { state: SessionState::Connecting, address: options.address, ..default() };
                    world.resource_mut::<Told>().0.clear();
                    let since = world.resource::<Time<Real>>().elapsed();
                    world.insert_resource(Knocking { at: address, key, since, until: since + options.patience });
                    // From now on what happens is decided over there.
                    world.insert_resource(Role::Client);
                    world.resource_mut::<NetClock>().start_over();
                }
                Err(err) => {
                    error!("match: cannot join {}: {err}", options.address);
                    *session = Session { address: options.address, error: err, ..default() };
                }
            }
        }
        SessionRequest::Leave => {}
        SessionRequest::Kick { peer, reason } => send_away(world, peer, reason),
    }
}

fn channels(world: &World) -> ConnectionConfig {
    let channels = world.resource::<RepliconChannels>();
    ConnectionConfig::from_channels(channels.server_configs(), channels.client_configs())
}

fn host(world: &mut World, options: &HostOptions) -> Result<u16, String> {
    let address = if options.this_machine_only { Ipv4Addr::LOCALHOST } else { Ipv4Addr::UNSPECIFIED };
    let socket = UdpSocket::bind((address, options.port)).map_err(|err| match err.kind() {
        std::io::ErrorKind::AddrInUse => format!("another program, maybe another match, already uses port {}", options.port),
        _ => format!("port {}: {err}", options.port),
    })?;
    let public = socket.local_addr().map_err(|err| err.to_string())?;
    let (beside, inbox) = (socket.try_clone().map_err(|err| err.to_string())?, Inbox::default());
    let socket = Socket::new(socket, world.resource::<Slowness>().0.clone())?.with_inbox(inbox.clone());
    let others = options.max_players.saturating_sub(u32::from(!options.dedicated)).clamp(1, MOST_PEERS);
    let config = ServerSetupConfig {
        current_time: now(),
        max_token_lifetime: 300,
        max_clients: others as usize,
        protocol_id: PROTOCOL,
        socket_addresses: vec![vec![public, ANYWHERE]],
        authentication: match key_of(&options.password)? {
            Some(private_key) => ServerAuthentication::Secure { private_key },
            None => ServerAuthentication::Unsecure,
        },
    };
    let transport = NetcodeServerTransport::new(config, socket).map_err(|err| err.to_string())?;
    let server = RenetServer::new(channels(world));
    world.insert_resource(server);
    world.insert_resource(transport);
    let sign = Sign::new(beside, inbox, options, world.resource::<KnownServers>());
    world.insert_resource(sign);
    Ok(public.port())
}

/// `address` with its port: a name, `192.168.1.4`, `192.168.1.4:7777`.
pub(crate) fn resolve(address: &str) -> Result<SocketAddr, String> {
    let address = address.trim();
    if address.is_empty() {
        return Err("no address was given".to_owned());
    }
    let has_port = address.rsplit_once(':').is_some_and(|(_, port)| port.parse::<u16>().is_ok());
    let full = if has_port { address.to_owned() } else { format!("{address}:{DEFAULT_PORT}") };
    let found = full.to_socket_addrs().map_err(|_| format!("there is no \"{address}\""))?;
    found.into_iter().find(SocketAddr::is_ipv4).ok_or_else(|| format!("\"{address}\" has no IPv4 address"))
}

/// Nobody has let us in yet.
///
/// The handshake of netcode has a hole: when the server's last word of it is lost on the way
/// (one packet), what the server sends next keeps it from being said again, and the two wait
/// for each other until they give up. Knocking again closes it, and finds a server that
/// starts a moment later than its clients too.
#[derive(Resource)]
struct Knocking {
    at: SocketAddr,
    key: Option<[u8; 32]>,
    since: Duration,
    /// Then nobody is there.
    until: Duration,
}

const BETWEEN_KNOCKS: Duration = Duration::from_millis(1500);
/// Also what one is told who writes a wrong password: a server does not say which it was.
const NOBODY_ANSWERED: &str = "nobody answered: the address or the password may be wrong";

fn knock_again(world: &mut World) {
    let Some(knocking) = world.get_resource::<Knocking>() else { return };
    let inside = *world.resource::<State<ClientState>>().get() == ClientState::Connected;
    if inside || world.resource::<Session>().state != SessionState::Connecting {
        world.remove_resource::<Knocking>();
        return;
    }
    let now = world.resource::<Time<Real>>().elapsed();
    if now >= knocking.until {
        end(world, NOBODY_ANSWERED.to_owned());
        return;
    }
    if now.saturating_sub(knocking.since) < BETWEEN_KNOCKS {
        return;
    }
    let (at, key, until) = (knocking.at, knocking.key, knocking.until);
    // The place that the server may have kept for us is free again.
    if let Some(mut transport) = world.get_resource_mut::<NetcodeClientTransport>() {
        transport.disconnect();
    }
    match connect(world, at, key) {
        Ok(()) => world.insert_resource(Knocking { at, key, since: now, until }),
        Err(err) => end(world, err),
    }
}

fn join(world: &mut World, options: &JoinOptions) -> Result<(SocketAddr, Option<[u8; 32]>), String> {
    let server_addr = resolve(&options.address)?;
    let key = key_of(&options.password)?;
    connect(world, server_addr, key)?;
    Ok((server_addr, key))
}

/// The key that a password stands for. Slow on purpose: who records a connection cannot try
/// passwords on it by the million.
fn key_of(password: &str) -> Result<Option<[u8; 32]>, String> {
    if password.is_empty() {
        return Ok(None);
    }
    let mut key = [0; 32];
    argon2::Argon2::default().hash_password_into(password.as_bytes(), b"OxideEngine match", &mut key).map_err(|err| format!("the password cannot be used: {err}"))?;
    Ok(Some(key))
}

/// In a pass made with the password, instead of the address of the server: the server does
/// not know the one by which it is reached from outside.
const ANYWHERE: SocketAddr = SocketAddr::new(std::net::IpAddr::V4(Ipv4Addr::LOCALHOST), 1);

/// How long a pass is good (s): the clocks of two computers may be hours apart.
const PASS_SECS: u64 = 24 * 3600;

/// Whoever knows the password makes their own pass, with new keys for this connection only.
fn pass(server_addr: SocketAddr, key: &[u8; 32]) -> Result<ConnectToken, String> {
    let mut pass = ConnectToken::generate(now(), PROTOCOL, PASS_SECS, random(), 15, 0, vec![ANYWHERE], None, key).map_err(|err| err.to_string())?;
    pass.server_addresses[0] = Some(server_addr);
    Ok(pass)
}

fn connect(world: &mut World, server_addr: SocketAddr, key: Option<[u8; 32]>) -> Result<(), String> {
    let from = if server_addr.ip().is_loopback() { Ipv4Addr::LOCALHOST } else { Ipv4Addr::UNSPECIFIED };
    let socket = UdpSocket::bind((from, 0)).map_err(|err| err.to_string())?;
    let socket = Socket::new(socket, world.resource::<Slowness>().0.clone())?;
    let authentication = match key {
        Some(key) => ClientAuthentication::Secure { connect_token: pass(server_addr, &key)? },
        None => ClientAuthentication::Unsecure { protocol_id: PROTOCOL, client_id: random(), server_addr, socket_id: 0, user_data: None },
    };
    let transport = NetcodeClientTransport::new(now(), authentication, socket).map_err(|err| err.to_string())?;
    let client = RenetClient::new(channels(world), false);
    world.insert_resource(client);
    world.insert_resource(transport);
    Ok(())
}

/// The match is over for this program. What is left of the connection closes in the next frames.
fn end(world: &mut World, reason: String) {
    let state = world.resource::<Session>().state;
    if state == SessionState::Offline {
        return;
    }
    if state == SessionState::Hosting {
        let peers: Vec<Entity> = world.query_filtered::<Entity, With<ConnectedClient>>().iter(world).collect();
        for peer in peers {
            let targets = SendTargets::Single(ClientId::Client(peer));
            world.server_trigger(ToClients { targets, message: Goodbye { reason: "the match was closed".to_owned() } });
        }
    } else if let Some(mut client) = world.get_resource_mut::<RenetClient>() {
        client.disconnect();
    }
    info!("match: over{}{reason}", if reason.is_empty() { "" } else { ": " });
    let address = std::mem::take(&mut world.resource_mut::<Session>().address);
    *world.resource_mut::<Session>() = Session { address, error: reason.clone(), ..default() };
    let role = std::mem::replace(&mut *world.resource_mut::<Role>(), Role::Alone);
    world.remove_resource::<Sign>();
    world.insert_resource(Closing { frames: 3, then: None });
    world.trigger(SessionEnded { reason, role });
}

fn close(world: &mut World) {
    let Some(mut closing) = world.get_resource_mut::<Closing>() else { return };
    closing.frames = closing.frames.saturating_sub(1);
    if closing.frames == 1 {
        if let (Some(mut server), Some(mut transport)) = {
            let cell = world.as_unsafe_world_cell();
            // SAFETY: two different resources.
            unsafe { (cell.get_resource_mut::<RenetServer>(), cell.get_resource_mut::<NetcodeServerTransport>()) }
        } {
            transport.disconnect_all(&mut server);
        }
        return;
    }
    if closing.frames > 0 {
        return;
    }
    let then = closing.then.take();
    world.remove_resource::<Closing>();
    world.remove_resource::<RenetServer>();
    world.remove_resource::<NetcodeServerTransport>();
    world.remove_resource::<RenetClient>();
    world.remove_resource::<NetcodeClientTransport>();
    if let Some(then) = then {
        world.write_message(then);
    }
}

fn send_away(world: &mut World, peer: Entity, reason: String) {
    if world.get::<ConnectedClient>(peer).is_none() {
        return;
    }
    let targets = SendTargets::Single(ClientId::Client(peer));
    world.server_trigger(ToClients { targets, message: Goodbye { reason } });
    world.write_message(DisconnectRequest { client: peer });
}

fn say_hello(who: Res<WhoIAm>, protocol: Res<ProtocolHash>, mut commands: Commands) {
    commands.client_trigger(Hello { protocol: *protocol, name: who.name.clone(), identity: who.identity });
}

fn shown(name: &str) -> &str {
    if name.is_empty() { "a player without a name" } else { name }
}

/// The longest name that is shown, in letters.
const LONGEST_NAME: usize = 32;

fn let_in(
    hello: On<FromClient<Hello>>,
    protocol: Res<ProtocolHash>,
    level: Res<MatchLevel>,
    step: Res<LevelStep>,
    peers: Query<&Peer>,
    mut disconnects: MessageWriter<DisconnectRequest>,
    mut commands: Commands,
) {
    let Some(client) = hello.client_id.entity() else { return };
    if peers.contains(client) {
        return;
    }
    let targets = SendTargets::Single(hello.client_id);
    let refused = if hello.protocol != *protocol {
        Some("the two games are not the same version")
    } else if peers.iter().any(|peer| peer.identity == hello.identity) {
        Some("this player is already in the match")
    } else {
        None
    };
    if let Some(reason) = refused {
        info!("match: {} was not let in: {reason}", hello.name);
        commands.server_trigger(ToClients { targets, message: Goodbye { reason: reason.to_owned() } });
        disconnects.write(DisconnectRequest { client });
        return;
    }
    // It comes from another machine: it is shown, and written in saves and logs.
    let name: String = hello.name.chars().filter(|letter| !letter.is_control()).take(LONGEST_NAME).collect();
    let name = name.trim().to_owned();
    info!("match: {} joined", shown(&name));
    commands.entity(client).insert(Peer { name, identity: hello.identity, newest_input: None, leap: None, ready: false });
    commands.server_trigger(ToClients { targets, message: Welcome { level: level.clone(), step: step.0 } });
    commands.trigger(PeerJoined { peer: client });
}

/// The server went to another level: who is connected goes there too, and gets nothing
/// until they have.
fn change_level(
    level: Res<MatchLevel>,
    now: Res<Step>,
    role: Res<Role>,
    mut step: ResMut<LevelStep>,
    mut seen: Local<Option<u32>>,
    mut peers: Query<(Entity, &mut Peer)>,
    mut commands: Commands,
) {
    if seen.replace(level.generation) == Some(level.generation) || !role.has_authority() {
        return;
    }
    // Everything that leaves from now on has a newer number.
    step.0 = now.0.wrapping_add(1);
    for (entity, mut peer) in &mut peers {
        peer.ready = false;
        peer.newest_input = None;
        commands.entity(entity).remove_with_requires::<AuthorizedClient>();
        commands.server_trigger(ToClients {
            targets: SendTargets::Single(ClientId::Client(entity)),
            message: Welcome { level: level.clone(), step: step.0 },
        });
    }
}

fn level_is_open(ready: On<FromClient<Ready>>, level: Res<MatchLevel>, mut peers: Query<&mut Peer>, mut commands: Commands) {
    let Some(entity) = ready.client_id.entity() else { return };
    let Ok(mut peer) = peers.get_mut(entity) else { return };
    if ready.generation != level.generation || peer.ready {
        return;
    }
    peer.ready = true;
    commands.entity(entity).insert(AuthorizedClient);
    commands.trigger(PeerReady { peer: entity });
}

fn gone(removed: On<Remove<ConnectedClient>>, peers: Query<&Peer>, mut commands: Commands) {
    let Ok(peer) = peers.get(removed.entity) else { return };
    info!("match: {} left", shown(&peer.name));
    commands.trigger(PeerLeft { peer: removed.entity, name: peer.name.clone(), identity: peer.identity });
}

fn welcomed(welcome: On<Welcome>, mut session: ResMut<Session>, mut level: ResMut<MatchLevel>, mut step: ResMut<LevelStep>, role: Res<Role>, mut commands: Commands) {
    if *role != Role::Client {
        return;
    }
    session.state = SessionState::Loading;
    *level = welcome.level.clone();
    step.0 = welcome.step;
    commands.trigger(level.clone());
}

fn say_ready(ready: On<LevelReady>, level: Res<MatchLevel>, mut session: ResMut<Session>, role: Res<Role>, mut commands: Commands) {
    if *role != Role::Client || ready.generation != level.generation {
        return;
    }
    session.state = SessionState::Playing;
    commands.client_trigger(Ready { generation: ready.generation });
}

/// A state of the level before that was still on its way.
fn forget_the_old_level(
    arrived: On<Insert<ConfirmHistory>>,
    // An object of the level that is open now stays.
    histories: Query<&ConfirmHistory, Without<ObjectId>>,
    step: Res<LevelStep>,
    mut commands: Commands,
) {
    if histories.get(arrived.entity).is_ok_and(|history| history.last_tick().is_older(RepliconTick::new(step.0))) {
        commands.entity(arrived.entity).try_despawn();
    }
}

fn told_why(goodbye: On<Goodbye>, mut told: ResMut<Told>) {
    told.0 = goodbye.reason.clone();
}

fn watch_the_connection(world: &mut World) {
    if *world.resource::<Role>() != Role::Client {
        return;
    }
    let lost = world.get_resource::<RenetClient>().is_none_or(|client| client.is_disconnected());
    if !lost {
        return;
    }
    let told = std::mem::take(&mut world.resource_mut::<Told>().0);
    let denied = world.get_resource::<NetcodeClientTransport>().and_then(|transport| transport.disconnect_reason());
    let reason = if !told.is_empty() {
        told
    } else if denied == Some(NetcodeDisconnectReason::ConnectionDenied) {
        "the match is full".to_owned()
    } else if world.resource::<Session>().state == SessionState::Connecting {
        NOBODY_ANSWERED.to_owned()
    } else if denied == Some(NetcodeDisconnectReason::DisconnectedByServer) {
        // It closed in a hurry (its machine is turning off), without a word.
        "the match was closed".to_owned()
    } else {
        "the connection was lost".to_owned()
    };
    end(world, reason);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        assert_eq!(resolve("127.0.0.1").unwrap(), "127.0.0.1:7777".parse().unwrap());
        assert_eq!(resolve(" 10.0.0.2:4000 ").unwrap(), "10.0.0.2:4000".parse().unwrap());
        assert!(resolve("localhost").unwrap().ip().is_loopback());
        assert!(resolve("").is_err());
    }
}
