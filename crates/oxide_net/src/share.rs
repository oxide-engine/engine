//! What the other players see.

use bevy::ecs::component::Mutable;
use bevy::prelude::*;
use bevy::reflect::{FromReflect, TypePath};

/// The components that reach the other players, by the full name of their type.
#[derive(Resource, Default)]
pub struct SharedTypes {
    pub(crate) types: std::collections::BTreeMap<&'static str, fn(&mut App)>,
}

impl SharedTypes {
    pub fn contains(&self, type_path: &str) -> bool {
        self.types.contains_key(type_path)
    }

    pub fn iter(&self) -> impl Iterator<Item = &'static str> {
        self.types.keys().copied()
    }
}

/// What can be shared: a component that the editor could show.
pub trait Shareable: Component<Mutability = Mutable> + Reflect + FromReflect + TypePath + bevy::reflect::GetTypeRegistration {}
impl<C: Component<Mutability = Mutable> + Reflect + FromReflect + TypePath + bevy::reflect::GetTypeRegistration> Shareable for C {}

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
}

impl ShareAppExt for App {
    fn share<C: Shareable>(&mut self) -> &mut Self {
        self.register_type::<C>();
        #[cfg(feature = "online")]
        let rule: fn(&mut App) = crate::online::share::rule::<C>;
        #[cfg(not(feature = "online"))]
        let rule: fn(&mut App) = |_| {};
        let mut shared = self.world_mut().get_resource_or_init::<SharedTypes>();
        if shared.types.insert(C::type_path(), rule).is_none() {
            #[cfg(feature = "online")]
            crate::online::share::mark::<C>(self);
        }
        self
    }
}
