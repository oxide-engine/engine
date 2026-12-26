//! Who runs what.

use bevy::prelude::*;

/// What this program is in the match. A game is always a server: played alone it is the
/// server of itself.
#[derive(Resource, Reflect, Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[reflect(Resource, Default)]
pub enum Role {
    /// The server of itself, nobody connected.
    #[default]
    Alone,
    /// A server that others join, and somebody plays on it.
    Host,
    /// A server without window, sound or player.
    Server,
    /// Shows the server's world and sends its player's input.
    Client,
}

impl Role {
    /// This program decides what happens.
    pub fn has_authority(self) -> bool {
        self != Self::Client
    }

    /// Others are, or may be, connected.
    pub fn is_online(self) -> bool {
        self != Self::Alone
    }

    /// Others may join this program.
    pub fn is_serving(self) -> bool {
        matches!(self, Self::Host | Self::Server)
    }

    /// Somebody plays at this machine.
    pub fn has_local_players(self) -> bool {
        self != Self::Server
    }
}

/// Run condition: this program decides what happens. Always true in a game that is played
/// alone; false only on a machine that joined somebody else's match.
///
/// `GameplaySystems` in `FixedUpdate` have it already.
pub fn has_authority(role: Option<Res<Role>>) -> bool {
    role.is_none_or(|role| role.has_authority())
}

/// On a machine that joined somebody else's match: this entity is only shown. The server
/// moves it and decides about it; what is written here is gone when the next news arrives.
/// The character of who plays here does not have it: it answers at once.
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct Copied;

/// On a machine that joined somebody else's match: this entity is moved here at once, with
/// the same code as on the server, and put right when the server disagrees. The character of
/// who plays here has it.
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct Predicted;

/// Which step the match is at, the same number on every machine: what is a function of time
/// (waves, wind, platforms) is the same for everybody without sending it. The server counts
/// its steps; a client is ahead by as much as its input takes to get there. Alone it counts
/// from the start of the program.
#[derive(Resource, Reflect, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[reflect(Resource, Default)]
pub struct Step(pub u32);

impl Step {
    /// How many steps after `other` this one is; negative if it comes before.
    pub fn since(self, other: u32) -> i32 {
        self.0.wrapping_sub(other) as i32
    }
}

/// In `FixedFirst`: the new step has its number.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct StepSystems;

pub(crate) fn count(mut step: ResMut<Step>) {
    step.0 = step.0.wrapping_add(1);
}
