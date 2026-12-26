//! The servers of this game that are always online.
//!
//! Put here the address of the first one, a name (`"play.mygame.com"`) or a number
//! (`"203.0.113.7"`), and it appears in the list of *Find a game*. It is enough for all the
//! others too: every dedicated server of this game tells the ones listed here that it exists,
//! and they tell it to whoever opens the list. How to put a server online is in the README.

use bevy::prelude::*;
use oxide_runtime::multiplayer::online::KnownServers;

const SERVERS: &[&str] = &[
    // "play.mygame.com",
];

pub fn plugin(app: &mut App) {
    app.insert_resource(KnownServers(SERVERS.iter().map(|address| (*address).to_owned()).collect()));
}
