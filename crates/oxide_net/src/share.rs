//! What the other players see.

use bevy::prelude::*;
use bevy::reflect::{FromReflect, GetTypeRegistration, TypePath};

/// The other players have this entity too, and see where it is. An entity with a component
/// that is shared ([`ShareAppExt::share`]) needs no mark; this is for one that has none.
#[derive(Component, Reflect, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[reflect(Component, Default)]
pub struct Shared;

/// This entity is only for the machine that made it: the smoke of a shot, a marker on the
/// ground. Not for the others, whatever it has.
#[derive(Component, Reflect, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[reflect(Component, Default)]
pub struct OnlyHere;

/// The others are not told where this shared entity is: every machine finds it out by
/// itself (a platform that is a function of time), or it never moves.
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct StillPlace;

/// On the server: this entity was made during play. The others do not have it from the level.
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct Made;

/// How a type is shared.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sharing {
    /// An entity that has it is shared ([`ShareAppExt::share`]).
    Marks,
    /// On entities that are shared for another reason ([`ShareAppExt::share_too`]).
    Follows,
    /// Only of what is made during play ([`ShareAppExt::share_made`]).
    Made,
    Resource,
}

/// The components and the resources that reach the other players, by the full name of their type.
#[derive(Resource, Default)]
pub struct SharedTypes {
    pub(crate) types: std::collections::BTreeMap<&'static str, (Sharing, fn(&mut App))>,
}

impl SharedTypes {
    pub fn contains(&self, type_path: &str) -> bool {
        self.types.contains_key(type_path)
    }

    pub fn sharing(&self, type_path: &str) -> Option<Sharing> {
        self.types.get(type_path).map(|(sharing, _)| *sharing)
    }

    pub fn iter(&self) -> impl Iterator<Item = &'static str> {
        self.types.keys().copied()
    }
}

/// How a component arrives: over the one that is there, or in its place.
#[cfg(feature = "online")]
pub use bevy_replicon::shared::replication::registry::receive_fns::MutWrite as Writable;
#[cfg(not(feature = "online"))]
pub trait Writable<C> {}
#[cfg(not(feature = "online"))]
impl<C, M> Writable<C> for M {}

/// What can be shared: a component that the editor could show.
pub trait Shareable: Component<Mutability: Writable<Self>> + Reflect + FromReflect + TypePath + GetTypeRegistration {}
impl<C: Component<Mutability: Writable<C>> + Reflect + FromReflect + TypePath + GetTypeRegistration> Shareable for C {}

pub trait ShareAppExt {
    /// The other players see this component: when the server changes it, it changes on their
    /// machines too. An entity that has a shared component is shared: the others have it,
    /// and see where it is.
    ///
    /// Alone nothing happens, and it costs nothing. Only the server's changes count: what a
    /// client writes stays there until the next value arrives.
    ///
    /// ```ignore
    /// app.share::<Health>();
    /// ```
    fn share<C: Shareable>(&mut self) -> &mut Self;

    /// As [`share`](Self::share), but only on entities that are shared for another reason:
    /// for what nearly everything has, like `Visibility`.
    fn share_too<C: Shareable>(&mut self) -> &mut Self;

    /// Only for what is made during play: the others are told what it is made of, once and
    /// when it changes. What is in the level they have already.
    fn share_made<C: Shareable>(&mut self) -> &mut Self;

    /// The other players see this resource.
    fn share_resource<R: Resource + Shareable>(&mut self) -> &mut Self;
}

fn share<C: Shareable>(app: &mut App, sharing: Sharing) {
    app.register_type::<C>();
    #[cfg(feature = "online")]
    let rule: fn(&mut App) = if sharing == Sharing::Made { crate::online::share::rule_of_made::<C> } else { crate::online::share::rule::<C> };
    #[cfg(not(feature = "online"))]
    let rule: fn(&mut App) = |_| {};
    let new = app.world_mut().get_resource_or_init::<SharedTypes>().types.insert(C::type_path(), (sharing, rule)).is_none();
    #[cfg(feature = "online")]
    match sharing {
        Sharing::Marks if new => crate::online::share::mark::<C>(app),
        Sharing::Resource if new => crate::online::share::mark_resource::<C>(app),
        _ => {}
    }
    let _ = new;
}

impl ShareAppExt for App {
    fn share<C: Shareable>(&mut self) -> &mut Self {
        share::<C>(self, Sharing::Marks);
        self
    }

    fn share_too<C: Shareable>(&mut self) -> &mut Self {
        share::<C>(self, Sharing::Follows);
        self
    }

    fn share_made<C: Shareable>(&mut self) -> &mut Self {
        share::<C>(self, Sharing::Made);
        self
    }

    fn share_resource<R: Resource + Shareable>(&mut self) -> &mut Self {
        share::<R>(self, Sharing::Resource);
        self
    }
}
