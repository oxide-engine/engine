//! Matches with several players (`docs/multiplayer.md`), game side: how a game is started
//! into one, and the methods with which a tool looks at it and drives it.

use serde::{Deserialize, Serialize};

pub mod methods {
    /// No parameters. Replies with [`super::NetStatus`].
    pub const NET_STATUS: &str = "oxide.net.status";
    /// Optional parameters: [`super::NetHost`]. Others can join from now on.
    pub const NET_HOST: &str = "oxide.net.host";
    /// Parameters: [`super::NetJoin`].
    pub const NET_JOIN: &str = "oxide.net.join";
    /// No parameters. Stops hosting, or goes away.
    pub const NET_LEAVE: &str = "oxide.net.leave";
    /// Parameters: [`super::NetSlow`]. A worse network than there is; all zero turns it off.
    pub const NET_SLOW: &str = "oxide.net.slow";
    /// Parameters: [`super::NetKick`]. Sends a player away; only who hosts can.
    pub const NET_KICK: &str = "oxide.net.kick";
    /// Optional parameters: [`super::NetLook`]. Looks for the matches that can be joined;
    /// without parameters it only says what was found. Replies with [`super::NetServers`].
    pub const NET_SERVERS: &str = "oxide.net.servers";
}

/// The port of a match when nobody chose another.
pub const DEFAULT_PORT: u16 = 7777;

/// How a game that is started goes into a match.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MatchLaunch {
    /// `--oxide-host <port>`: it plays and others can join.
    Host { port: u16 },
    /// `--oxide-server <port>`: nobody plays at it.
    Serve { port: u16 },
    /// `--oxide-join <address>`.
    Join { address: String },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct NetHost {
    /// Without it, [`DEFAULT_PORT`]; 0: any free one.
    pub port: Option<u16>,
    /// Whoever hosts included.
    pub max_players: Option<u32>,
    /// Only for games on this machine.
    pub this_machine_only: bool,
    /// Who does not know it stays out, and the connection is encrypted.
    pub password: String,
    /// What others read in the list of servers.
    pub name: String,
    /// Servers of the game that keep a list, to which this one says that it is there.
    pub announce: Vec<String>,
}

/// Where to look for matches.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct NetLook {
    /// In the network of the house.
    pub nearby: bool,
    /// Servers of the game; also those that they know are listed.
    pub addresses: Vec<String>,
}

impl Default for NetLook {
    fn default() -> Self {
        Self { nearby: true, addresses: Vec::new() }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct NetServers {
    pub servers: Vec<NetServer>,
    /// Answers may still arrive: ask again in a moment.
    pub looking: bool,
}

/// A match that can be joined.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct NetServer {
    pub address: String,
    pub name: String,
    pub players: u32,
    pub max_players: u32,
    pub password: bool,
    pub level: String,
    pub ping_ms: u32,
    pub nearby: bool,
    pub other_version: bool,
}

/// `play.mygame.com, 203.0.113.7:7778` as a list.
pub fn addresses(text: &str) -> Vec<String> {
    text.split([',', ' ', ';']).map(str::trim).filter(|address| !address.is_empty()).map(str::to_owned).collect()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NetJoin {
    pub address: String,
    #[serde(default)]
    pub password: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct NetSlow {
    /// There and back (ms).
    pub delay_ms: f32,
    pub jitter_ms: f32,
    pub lost_percent: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NetKick {
    /// The number of the player.
    pub number: u32,
    #[serde(default)]
    pub reason: String,
}

/// The match of a game.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct NetStatus {
    /// `alone`, `host`, `server` or `client`.
    pub role: String,
    /// `offline`, `hosting`, `connecting`, `loading` or `playing`.
    pub state: String,
    pub port: u16,
    pub address: String,
    pub max_players: u32,
    /// Why the last match ended or could not be joined.
    pub error: String,
    /// The number of the fixed step.
    pub step: u32,
    pub level: Option<String>,
    pub players: Vec<NetPlayer>,
    /// What the others are told of.
    pub shared_objects: u32,
    pub slow: NetSlow,
    /// Bytes a second, of the whole program.
    pub sent: f64,
    pub received: f64,
    /// Only on a client: how many steps it is ahead of the last news.
    pub ahead: i32,
    /// Only on a client: how many times its character was put right, and by how much the last time (m).
    pub corrections: u32,
    pub off: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct NetPlayer {
    pub number: u32,
    pub name: String,
    /// They play at this machine.
    pub local: bool,
    pub ping_ms: f32,
    pub score: i64,
    pub lives_left: u32,
    /// Their character (bits of the `Entity`), if they have one.
    pub pawn: Option<u64>,
    pub position: Option<[f32; 3]>,
}
