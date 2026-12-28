//! Finding a match: the list of servers of a game.
//!
//! Whoever hosts answers a question, on the same port where players join: which game it is,
//! its name, how many play, whether it wants a password. [`LookForServers`] asks it around the
//! house (a broadcast) and to the servers whose address the game knows, and fills
//! [`ServerList`], which a menu shows.
//!
//! A game with several servers online does not have to know them all. A server that is given
//! the address of another one ([`HostOptions::announce`](super::HostOptions::announce)) says
//! there that it exists, and that one tells whoever asks. So the first server that is put
//! online is the list, and there is no service to run beside it.
//!
//! What arrives here comes from anybody. An answer is never longer than its question, so
//! nobody can use a server to flood somebody else; and a server is put in the list only after
//! it answered at the address it seems to write from.

use bevy::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4, ToSocketAddrs, UdpSocket};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::session::{DEFAULT_PORT, HostOptions, MatchLevel, Session, SessionState, WhoIAm, random, resolve};

/// The first bytes of what this module sends. No packet of a match begins like this.
const MAGIC: [u8; 8] = *b"OXMATCH1";
/// A question is this long, whatever it says: no answer is longer.
const QUESTION: usize = 1100;
/// How many servers fit in an answer.
const MOST_IN_A_LIST: usize = 120;
/// How many servers one of them remembers.
const MOST_KNOWN: usize = 1000;
/// How often a server says that it is there, and after how long it is forgotten.
const ANNOUNCE_EVERY: Duration = Duration::from_secs(30);
const FORGOTTEN_AFTER: Duration = Duration::from_secs(100);
/// When the questions that had no answer are asked again, and when nobody is waited for.
const ASK_AT: [Duration; 3] = [Duration::ZERO, Duration::from_millis(400), Duration::from_millis(1200)];
const ENOUGH: Duration = Duration::from_millis(2500);
/// The longest names that are sent and shown, in letters.
const LONGEST: usize = 48;

/// Which game this is: only its own servers are in the list. The runtime writes the title.
#[derive(Resource, Clone, Debug, Default, PartialEq)]
pub struct GameName(pub String);

impl GameName {
    fn id(&self) -> u64 {
        // FNV-1a: the same on every machine and in every build.
        self.0.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3))
    }
}

/// The servers of the game that are always online: `play.mygame.com`, `203.0.113.7:7778`. One
/// is enough, since it knows the others: [`LookForServers`] asks them, and a dedicated server
/// tells them that it is there.
#[derive(Resource, Clone, Debug, Default, PartialEq)]
pub struct KnownServers(pub Vec<String>);

/// The address of this machine in the network of the house, to tell to whoever sits in the
/// next room. Nothing is sent.
pub fn address_at_home() -> Option<Ipv4Addr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    // An address for documentation: it only makes the system choose the way out.
    socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
    match socket.local_addr().ok()?.ip() {
        IpAddr::V4(ip) if !ip.is_unspecified() && !ip.is_loopback() => Some(ip),
        _ => None,
    }
}

/// Looks for the matches that can be joined. The answers arrive in [`ServerList`].
#[derive(Message, Clone, Debug, PartialEq)]
pub struct LookForServers {
    /// In the network of the house.
    pub nearby: bool,
    /// Servers to ask beside the [`KnownServers`]: they and all those that announced
    /// themselves there.
    pub addresses: Vec<String>,
}

impl Default for LookForServers {
    fn default() -> Self {
        Self { nearby: true, addresses: Vec::new() }
    }
}

/// The matches found by the last [`LookForServers`]: the nearest first.
#[derive(Resource, Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Resource, Default)]
pub struct ServerList {
    pub servers: Vec<FoundServer>,
    /// Answers may still arrive.
    pub looking: bool,
}

/// A match that can be joined.
#[derive(Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Default)]
pub struct FoundServer {
    /// For [`JoinOptions::address`](super::JoinOptions::address).
    pub address: String,
    pub name: String,
    pub players: u32,
    pub max_players: u32,
    /// It wants a password.
    pub password: bool,
    /// The level that is played, without folder and extension.
    pub level: String,
    /// There and back (ms).
    pub ping_ms: u32,
    /// In the network of the house.
    pub nearby: bool,
    /// It is not the same version of the game: it cannot be joined.
    pub other_version: bool,
    /// Which match it is: the same one can be reached by more than one address.
    #[reflect(ignore)]
    id: u64,
}

/// What a match says of itself.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Card {
    id: u64,
    version: u64,
    name: String,
    players: u16,
    max_players: u16,
    password: bool,
    level: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
enum Note {
    /// What do you play?
    Ask { game: u64, nonce: u64 },
    Card { nonce: u64, card: Card },
    /// Which other servers do you know?
    AskList { game: u64, nonce: u64 },
    /// An address of zeros is that of who answers.
    List { nonce: u64, servers: Vec<(Ipv4Addr, u16)> },
    /// A server is at the address this comes from.
    Here { game: u64 },
}

impl Note {
    fn is_question(&self) -> bool {
        matches!(self, Self::Ask { .. } | Self::AskList { .. } | Self::Here { .. })
    }

    fn write(&self) -> Vec<u8> {
        let mut bytes = MAGIC.to_vec();
        bytes.extend(postcard::to_stdvec(self).unwrap_or_default());
        if self.is_question() {
            bytes.resize(QUESTION, 0);
        }
        bytes
    }

    /// `None`: it is not one, or it is a question shorter than its answer could be.
    fn read(bytes: &[u8]) -> Option<Self> {
        let (note, _) = postcard::take_from_bytes::<Self>(bytes.strip_prefix(&MAGIC)?).ok()?;
        (!note.is_question() || bytes.len() >= QUESTION).then_some(note)
    }
}

/// The notes that arrived at the socket of a match, among the packets of the players.
#[derive(Clone, Default, Debug)]
pub(crate) struct Inbox(Arc<Mutex<VecDeque<(SocketAddr, Vec<u8>)>>>);

/// More than this in one frame is somebody who wants to be a nuisance.
const MOST_AT_ONCE: usize = 256;

impl Inbox {
    /// Takes a packet that is for this module; `false`: it is of the match.
    pub(crate) fn take(&self, from: SocketAddr, bytes: &[u8]) -> bool {
        if !bytes.starts_with(&MAGIC) {
            return false;
        }
        let mut notes = self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if notes.len() < MOST_AT_ONCE {
            notes.push_back((from, bytes.to_vec()));
        }
        true
    }

    fn drain(&self) -> VecDeque<(SocketAddr, Vec<u8>)> {
        std::mem::take(&mut *self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner()))
    }
}

/// On whoever hosts: what it says of its match, and the servers that announced themselves.
#[derive(Resource)]
pub(crate) struct Sign {
    socket: UdpSocket,
    inbox: Inbox,
    id: u64,
    name: String,
    password: bool,
    listed: bool,
    /// Where it announces itself.
    announce: Vec<String>,
    announced: Option<Duration>,
    resolving: Option<Mutex<Receiver<SocketAddr>>>,
    /// Asked, and when; it is known once it answers with the same number.
    asked: HashMap<SocketAddr, (u64, Duration)>,
    known: HashMap<SocketAddr, Duration>,
}

impl Sign {
    pub(crate) fn new(socket: UdpSocket, inbox: Inbox, options: &HostOptions, known: &KnownServers) -> Self {
        // The game of a player may not be reached from outside: it is not for everybody's list.
        let known = known.0.iter().filter(|_| options.dedicated && options.listed);
        Self {
            socket,
            inbox,
            id: random(),
            name: options.name.clone(),
            password: !options.password.is_empty(),
            listed: options.listed,
            announce: known.chain(&options.announce).cloned().collect(),
            announced: None,
            resolving: None,
            asked: HashMap::new(),
            known: HashMap::new(),
        }
    }

    fn send(&self, to: SocketAddr, note: &Note) {
        // Best effort, as everything on this road.
        let _ = self.socket.send_to(&note.write(), to);
    }
}

/// For a server with nothing to do: waits, but not longer than this, nor once a packet is
/// there. Who knocks or asks for the list has the answer at once.
pub fn wait_for_a_packet(world: &World, at_most: Duration) {
    /// What a wait costs, and the delay of an answer.
    const LOOK_EVERY: Duration = Duration::from_millis(4);
    let Some(sign) = world.get_resource::<Sign>() else { return };
    let start = oxide_platform::time::Instant::now();
    while start.elapsed() < at_most {
        match sign.socket.peek_from(&mut [0]) {
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => std::thread::sleep(LOOK_EVERY),
            // Windows says that one byte is too little for it, as an error.
            _ => return,
        }
    }
}

pub(crate) fn plugin(app: &mut App) {
    app.init_resource::<GameName>()
        .init_resource::<ServerList>()
        .init_resource::<PlayersNow>()
        .init_resource::<KnownServers>()
        .register_type::<ServerList>()
        .add_message::<LookForServers>()
        .add_systems(PreUpdate, (keep_the_sign, look, hear).chain());
}

/// How many play, as whoever hosts knows it.
#[derive(Resource, Default, Clone, Copy, Debug, PartialEq)]
pub struct PlayersNow(pub u32);

fn short(text: &str) -> String {
    text.chars().filter(|letter| !letter.is_control()).take(LONGEST).collect::<String>().trim().to_owned()
}

/// `levels/forest_camp.scn.ron` is `forest_camp`.
fn level_name(path: &str) -> String {
    let file = path.rsplit(['/', '\\']).next().unwrap_or_default();
    short(file.split('.').next().unwrap_or_default())
}

/// Resolves names without holding up the game.
fn resolve_apart(addresses: Vec<String>) -> Receiver<SocketAddr> {
    let (sender, found) = channel();
    std::thread::spawn(move || {
        for address in addresses {
            match resolve(&address) {
                Ok(address) => {
                    if sender.send(address).is_err() {
                        return;
                    }
                }
                Err(err) => warn!("servers: {err}"),
            }
        }
    });
    found
}

fn keep_the_sign(
    sign: Option<ResMut<Sign>>,
    game: Res<GameName>,
    session: Res<Session>,
    level: Res<MatchLevel>,
    version: Res<bevy_replicon::prelude::ProtocolHash>,
    (players, who): (Res<PlayersNow>, Res<WhoIAm>),
    time: Res<Time<Real>>,
) {
    let Some(mut sign) = sign else { return };
    let sign = &mut *sign;
    let now = time.elapsed();
    let ours = game.id();
    for (from, bytes) in sign.inbox.drain() {
        match Note::read(&bytes) {
            Some(Note::Ask { game, nonce }) if game == ours && sign.listed => {
                let card = Card {
                    id: sign.id,
                    version: version_number(*version),
                    name: name_of(&sign.name, &who.name, session.port),
                    players: players.0 as u16,
                    max_players: session.max_players as u16,
                    password: sign.password,
                    level: level_name(&level.path),
                };
                sign.send(from, &Note::Card { nonce, card });
            }
            Some(Note::AskList { game, nonce }) if game == ours => {
                let servers = list_for(from, sign.known.keys());
                sign.send(from, &Note::List { nonce, servers });
            }
            Some(Note::Here { game }) if game == ours && (sign.known.len() < MOST_KNOWN || sign.known.contains_key(&from)) => {
                let nonce = random();
                sign.asked.insert(from, (nonce, now));
                sign.send(from, &Note::Ask { game: ours, nonce });
            }
            Some(Note::Card { nonce, .. }) if sign.asked.get(&from).is_some_and(|(asked, _)| *asked == nonce) => {
                sign.asked.remove(&from);
                if sign.known.insert(from, now).is_none() {
                    info!("servers: {from} is in the list");
                }
            }
            _ => {}
        }
    }
    sign.asked.retain(|_, (_, since)| now.saturating_sub(*since) < ENOUGH);
    sign.known.retain(|_, heard| now.saturating_sub(*heard) < FORGOTTEN_AFTER);

    if sign.announce.is_empty() || session.state != SessionState::Hosting {
        return;
    }
    if sign.announced.is_none_or(|last| now.saturating_sub(last) >= ANNOUNCE_EVERY) {
        sign.announced = Some(now);
        sign.resolving = Some(Mutex::new(resolve_apart(sign.announce.clone())));
    }
    let found: Vec<SocketAddr> = sign.resolving.as_ref().map(|found| found.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).try_iter().collect()).unwrap_or_default();
    for address in found {
        sign.send(address, &Note::Here { game: ours });
    }
}

/// What is read in the list: a match without a name has that of who opened it.
fn name_of(name: &str, host: &str, port: u16) -> String {
    match (short(name), short(host)) {
        (name, _) if !name.is_empty() => name,
        (_, host) if !host.is_empty() => format!("{host}'s match"),
        _ => format!("Match on port {port}"),
    }
}

fn version_number(version: bevy_replicon::prelude::ProtocolHash) -> u64 {
    // It is only compared with another one.
    postcard::to_stdvec(&version).unwrap_or_default().iter().fold(7, |number: u64, byte| number.wrapping_mul(131).wrapping_add(u64::from(*byte)))
}

/// Nobody outside can use an address of the house.
fn is_private(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(address) => address.is_private() || address.is_loopback() || address.is_link_local(),
        IpAddr::V6(_) => true,
    }
}

/// The servers as whoever asks can reach them. One on the machine of this server is at the
/// address by which this server was reached.
fn list_for<'a>(asker: SocketAddr, known: impl Iterator<Item = &'a SocketAddr>) -> Vec<(Ipv4Addr, u16)> {
    known
        .filter_map(|server| match server.ip() {
            ip if ip.is_loopback() => Some((Ipv4Addr::UNSPECIFIED, server.port())),
            ip if is_private(ip) && !is_private(asker.ip()) => None,
            IpAddr::V4(ip) => Some((ip, server.port())),
            IpAddr::V6(_) => None,
        })
        .take(MOST_IN_A_LIST)
        .collect()
}

/// A search that is going on.
#[derive(Resource)]
struct Search {
    /// One for each network this machine is in: a broadcast leaves by one of them.
    sockets: Vec<UdpSocket>,
    nearby: bool,
    resolving: Mutex<Receiver<SocketAddr>>,
    /// Whom to ask, and whether they know others.
    ask: Vec<Asked>,
    began: Duration,
    rounds: usize,
    /// What was asked with each number: when, and whether to everybody around.
    questions: HashMap<u64, (Duration, bool)>,
}

struct Asked {
    address: SocketAddr,
    keeps_a_list: bool,
    answered: bool,
    listed: bool,
}

/// Every address of this machine. Without them, whichever the system chooses.
fn own_addresses() -> Vec<Ipv4Addr> {
    let name = std::env::var("COMPUTERNAME").or_else(|_| std::env::var("HOSTNAME")).unwrap_or_default();
    let found = (name.as_str(), 0u16).to_socket_addrs().into_iter().flatten();
    let mut addresses: Vec<Ipv4Addr> = found.filter_map(|address| if let IpAddr::V4(ip) = address.ip() { Some(ip) } else { None }).filter(|ip| !ip.is_loopback()).collect();
    addresses.sort_unstable();
    addresses.dedup();
    addresses.truncate(16);
    if addresses.is_empty() {
        addresses.push(Ipv4Addr::UNSPECIFIED);
    }
    addresses
}

fn open_sockets(nearby: bool) -> Vec<UdpSocket> {
    let from = if nearby { own_addresses() } else { vec![Ipv4Addr::UNSPECIFIED] };
    let open = |ip: Ipv4Addr| -> io::Result<UdpSocket> {
        let socket = UdpSocket::bind((ip, 0))?;
        socket.set_nonblocking(true)?;
        socket.set_broadcast(true)?;
        super::socket::ignore_closed_ports(&socket);
        Ok(socket)
    };
    // The last one is for the rest of the world, and for this machine.
    from.into_iter().filter(|ip| !ip.is_unspecified()).chain([Ipv4Addr::UNSPECIFIED]).filter_map(|ip| open(ip).ok()).collect()
}

fn look(
    mut requests: MessageReader<LookForServers>,
    known: Res<KnownServers>,
    mut list: ResMut<ServerList>,
    time: Res<Time<Real>>,
    mut commands: Commands,
) {
    let Some(request) = requests.read().last() else { return };
    list.servers.clear();
    list.looking = true;
    let mut ask = Vec::new();
    if request.nearby {
        // A broadcast does not always come back to the machine it leaves from.
        ask.push(Asked { address: (Ipv4Addr::LOCALHOST, DEFAULT_PORT).into(), keeps_a_list: false, answered: false, listed: true });
    }
    commands.insert_resource(Search {
        sockets: open_sockets(request.nearby),
        nearby: request.nearby,
        resolving: Mutex::new(resolve_apart(known.0.iter().chain(&request.addresses).cloned().collect())),
        ask,
        began: time.elapsed(),
        rounds: 0,
        questions: HashMap::new(),
    });
}

fn hear(
    search: Option<ResMut<Search>>,
    mut list: ResMut<ServerList>,
    game: Res<GameName>,
    version: Res<bevy_replicon::prelude::ProtocolHash>,
    time: Res<Time<Real>>,
    mut commands: Commands,
) {
    let Some(mut search) = search else { return };
    let search = &mut *search;
    let now = time.elapsed();
    let ours = game.id();
    let Some(outside) = search.sockets.last() else {
        list.looking = false;
        commands.remove_resource::<Search>();
        return;
    };
    let question = |questions: &mut HashMap<u64, (Duration, bool)>, around: bool| {
        let nonce = random();
        questions.insert(nonce, (now, around));
        nonce
    };

    // Names that were resolved a moment ago are asked at once.
    let new: Vec<SocketAddr> = search.resolving.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).try_iter().collect();
    let mut again = search.rounds < ASK_AT.len() && now.saturating_sub(search.began) >= ASK_AT[search.rounds];
    for address in new {
        search.ask.push(Asked { address, keeps_a_list: true, answered: false, listed: false });
        again = true;
    }
    if again {
        if search.nearby && search.rounds < ASK_AT.len() {
            for socket in &search.sockets {
                let nonce = question(&mut search.questions, true);
                let _ = socket.send_to(&Note::Ask { game: ours, nonce }.write(), SocketAddrV4::new(Ipv4Addr::BROADCAST, DEFAULT_PORT));
            }
        }
        for asked in &search.ask {
            if !asked.answered {
                let nonce = question(&mut search.questions, false);
                let _ = outside.send_to(&Note::Ask { game: ours, nonce }.write(), asked.address);
            }
            if asked.keeps_a_list && !asked.listed {
                let nonce = question(&mut search.questions, false);
                let _ = outside.send_to(&Note::AskList { game: ours, nonce }.write(), asked.address);
            }
        }
        search.rounds += 1;
    }

    let mut buffer = [0u8; 2048];
    let mut heard = Vec::new();
    for socket in &search.sockets {
        while heard.len() < MOST_AT_ONCE
            && let Ok((length, from)) = socket.recv_from(&mut buffer)
        {
            heard.extend(Note::read(&buffer[..length]).map(|note| (from, note)));
        }
    }
    for (from, note) in heard {
        match note {
            Note::Card { nonce, card } => {
                let Some((asked_at, around)) = search.questions.get(&nonce).copied() else { continue };
                if let Some(asked) = search.ask.iter_mut().find(|asked| asked.address == from) {
                    asked.answered = true;
                }
                let found = FoundServer {
                    address: if from.port() == DEFAULT_PORT { from.ip().to_string() } else { from.to_string() },
                    name: short(&card.name),
                    players: card.players.into(),
                    max_players: card.max_players.into(),
                    password: card.password,
                    level: short(&card.level),
                    ping_ms: now.saturating_sub(asked_at).as_millis() as u32,
                    nearby: around || is_private(from.ip()),
                    other_version: card.version != version_number(*version),
                    id: card.id,
                };
                put_in(&mut list.servers, found);
            }
            Note::List { nonce, servers } if search.questions.contains_key(&nonce) => {
                if let Some(asked) = search.ask.iter_mut().find(|asked| asked.address == from) {
                    asked.listed = true;
                }
                for (ip, port) in servers.into_iter().take(MOST_IN_A_LIST) {
                    let ip = if ip.is_unspecified() { from.ip() } else { IpAddr::V4(ip) };
                    let address = SocketAddr::new(ip, port);
                    if search.ask.iter().any(|asked| asked.address == address) || search.ask.len() > MOST_KNOWN {
                        continue;
                    }
                    let nonce = question(&mut search.questions, false);
                    let _ = outside.send_to(&Note::Ask { game: ours, nonce }.write(), address);
                    search.ask.push(Asked { address, keeps_a_list: false, answered: false, listed: true });
                }
            }
            _ => {}
        }
    }
    if now.saturating_sub(search.began) >= ENOUGH {
        list.looking = false;
        commands.remove_resource::<Search>();
    }
}

/// Once each: a match of this machine answers from all its addresses, and the one that
/// others can use too is the better one to show.
fn put_in(servers: &mut Vec<FoundServer>, found: FoundServer) {
    // The one that is of use to more machines. The second kind is what a network card gives
    // itself when nobody answers: a virtual one, often.
    let worse = |server: &FoundServer| if server.address.starts_with("127.") { 2 } else { u8::from(server.address.starts_with("169.254.")) };
    match servers.iter_mut().find(|server| server.id == found.id) {
        Some(known) => {
            if (worse(&found), found.ping_ms) < (worse(known), known.ping_ms) {
                *known = found;
            }
        }
        None => servers.push(found),
    }
    servers.sort_by(|a, b| (!a.nearby, a.other_version, a.ping_ms, &a.name).cmp(&(!b.nearby, b.other_version, b.ping_ms, &b.name)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systems_have_no_access_conflicts() {
        let mut world = World::new();
        IntoSystem::into_system(keep_the_sign).initialize(&mut world);
        IntoSystem::into_system(look).initialize(&mut world);
        IntoSystem::into_system(hear).initialize(&mut world);
    }

    #[test]
    fn no_answer_is_longer_than_its_question() {
        let card = Card {
            id: u64::MAX,
            version: u64::MAX,
            name: short(&"🦀".repeat(500)),
            players: u16::MAX,
            max_players: u16::MAX,
            password: true,
            level: level_name(&format!("levels/{}.scn.ron", "🦀".repeat(500))),
        };
        let servers = vec![(Ipv4Addr::BROADCAST, u16::MAX); MOST_IN_A_LIST];
        let question = Note::Ask { game: 1, nonce: u64::MAX }.write();
        for answer in [Note::Card { nonce: u64::MAX, card }, Note::List { nonce: u64::MAX, servers }] {
            let bytes = answer.write();
            assert!(bytes.len() <= question.len(), "{} bytes", bytes.len());
            assert_eq!(Note::read(&bytes), Some(answer));
        }
        assert_eq!(Note::read(&question), Some(Note::Ask { game: 1, nonce: u64::MAX }));
        assert_eq!(Note::read(&question[..200]), None, "a short question gets no answer");
        assert_eq!(Note::read(b"something else"), None);
    }

    #[test]
    fn who_is_told_of_which_servers() {
        let known: Vec<SocketAddr> = ["203.0.113.7:7777", "192.168.1.9:7777", "127.0.0.1:7778"].map(|address| address.parse().unwrap()).to_vec();
        let far = list_for("198.51.100.1:50000".parse().unwrap(), known.iter());
        assert_eq!(far, [(Ipv4Addr::new(203, 0, 113, 7), 7777), (Ipv4Addr::UNSPECIFIED, 7778)], "an address of the house is of no use outside");
        let near = list_for("192.168.1.20:50000".parse().unwrap(), known.iter());
        assert_eq!(near.len(), 3);
    }

    #[test]
    fn a_match_is_in_the_list_once() {
        let at = |address: &str, id: u64, ping_ms: u32, nearby: bool| FoundServer { address: address.to_owned(), id, ping_ms, nearby, ..default() };
        let mut servers = Vec::new();
        put_in(&mut servers, at("203.0.113.7", 1, 30, false));
        put_in(&mut servers, at("127.0.0.1", 2, 0, true));
        put_in(&mut servers, at("169.254.3.4", 2, 0, true));
        put_in(&mut servers, at("192.168.1.5", 2, 1, true));
        put_in(&mut servers, at("169.254.3.4", 2, 0, true));
        put_in(&mut servers, at("127.0.0.1", 2, 0, true));
        let shown: Vec<&str> = servers.iter().map(|server| server.address.as_str()).collect();
        assert_eq!(shown, ["192.168.1.5", "203.0.113.7"], "what is near comes first, at the address the others use");
    }

    #[test]
    fn a_match_always_has_a_name() {
        assert_eq!(name_of("Forest camp\n", "Ada", 1), "Forest camp");
        assert_eq!(name_of("", "Ada", 1), "Ada's match");
        assert_eq!(name_of(" ", "", 7778), "Match on port 7778");
    }

    #[test]
    fn a_level_has_a_short_name() {
        assert_eq!(level_name("levels/forest_camp.scn.ron"), "forest_camp");
        assert_eq!(level_name(""), "");
    }

    #[test]
    fn a_server_that_rests_is_woken_by_who_knocks() {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        socket.set_nonblocking(true).unwrap();
        let at = socket.local_addr().unwrap();
        let mut world = World::new();
        let waited = |world: &World| {
            let start = oxide_platform::time::Instant::now();
            wait_for_a_packet(world, Duration::from_millis(400));
            start.elapsed()
        };
        assert!(waited(&world) < Duration::from_millis(100), "it hosts nothing: there is nobody to wait for");
        world.insert_resource(Sign::new(socket, Inbox::default(), &HostOptions::default(), &KnownServers::default()));
        assert!(waited(&world) >= Duration::from_millis(400));
        // Larger than what is looked at.
        UdpSocket::bind("127.0.0.1:0").unwrap().send_to(&[1; 1100], at).unwrap();
        assert!(waited(&world) < Duration::from_millis(200));
    }
}
