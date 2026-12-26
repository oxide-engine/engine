//! The network: who hosts and who joins ([`session`]), a clock that everybody shares
//! ([`clock`]), how a match is found ([`browse`]), what is shared ([`share`]) and where things are ([`places`]).

pub mod browse;
pub mod clock;
pub mod places;
pub mod session;
pub(crate) mod share;
pub mod socket;

use bevy::prelude::*;
use bevy::state::app::StatesPlugin;
use bevy_replicon::prelude::*;

/// For the other crates of the engine, not for games: the library underneath can change.
#[doc(hidden)]
pub use bevy_replicon as replicon;

pub use browse::{FoundServer, GameName, KnownServers, LookForServers, PlayersNow, ServerList, address_at_home, wait_for_a_packet};
pub use clock::{Beat, ClockSystems, NetClock, SEND_EVERY, STEPS_LEAD};
pub use places::{PlaceSystems, Places};
pub use session::{
    HostOptions, JoinOptions, LevelReady, MatchLevel, Peer, PeerJoined, PeerLeft, PeerReady, Session, SessionEnded, SessionRequest, SessionState, WhoIAm, host_now,
};
pub use socket::SlowNetwork;

/// Everything that goes over the network. Needs [`crate::NetCorePlugin`], and nothing that
/// is shared may be registered after the plugins are finished.
pub struct NetPlugin;

impl Plugin for NetPlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<StatesPlugin>() {
            app.add_plugins(StatesPlugin);
        }
        app.add_plugins(share::RulesPlugin)
            .add_plugins(
                RepliconPlugins
                    .build()
                    // Who joins says who they are first, and gets the world when they have the level.
                    .set(RepliconSharedPlugin { auth_method: AuthMethod::Custom })
                    // The number of a state is that of the step it was taken at: see `clock`.
                    .set(ServerPlugin { tick_schedule: None, ..ServerPlugin::new(FixedPostUpdate) }),
            )
            .add_plugins(bevy_replicon_renet2::RepliconRenetPlugins)
            .add_plugins((session::plugin, clock::plugin, places::plugin, browse::plugin))
            .add_observer(share::sign)
            .add_observer(share::keep_here);
    }
}
