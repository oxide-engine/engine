//! Multiplayer (`docs/multiplayer.md`).
//!
//! A game is always a server: played alone it is the server of itself, so there is one way
//! to write it. This crate says who decides ([`Role`], [`has_authority`]), what the others
//! see ([`ShareAppExt::share`]) and, with the feature `online`, carries it over the network
//! (the module `online`).
//!
//! The library underneath is replicon, with renet2 for the bytes. As with Rapier in
//! `oxide_physics`, the game sees only the types of this crate.

pub mod id;
pub mod role;
pub mod share;

#[cfg(feature = "online")]
pub mod online;
#[cfg(feature = "online")]
pub mod place;

pub use id::ObjectId;
pub use role::{Copied, Role, has_authority};
pub use share::{ShareAppExt, SharedTypes};

use bevy::prelude::*;

/// Everything a game needs.
pub mod prelude {
    pub use crate::{Copied, ObjectId, Role, ShareAppExt, has_authority};
}

/// The vocabulary: every game has it, also one without the network.
pub struct NetCorePlugin;

impl Plugin for NetCorePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Role>().init_resource::<SharedTypes>().register_type::<Role>().register_type::<ObjectId>();
    }
}
