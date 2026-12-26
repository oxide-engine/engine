//! Shared components on the wire: through reflection, so whatever the editor can show can
//! be shared, without more derives.

use bevy::prelude::*;
use bevy::reflect::serde::{TypedReflectDeserializer, TypedReflectSerializer};
use bevy_replicon::bytes::Bytes;
use bevy_replicon::postcard_utils::{BufFlavor, ExtendMutFlavor};
use bevy_replicon::prelude::*;
use bevy_replicon::shared::replication::registry::ctx::{SerializeCtx, WriteCtx};
use serde::Serialize;
use serde::de::DeserializeSeed;

use crate::share::{Shareable, SharedTypes};

/// An entity with `C` is shared.
pub(crate) fn mark<C: Shareable>(app: &mut App) {
    if let Err(err) = app.try_register_required_components::<C, Replicated>() {
        panic!("{} is shared after some entity has it: {err}. Share it where the game is put together", C::type_path());
    }
}

/// How `C` travels.
pub(crate) fn rule<C: Shareable>(app: &mut App) {
    app.replicate_with(RuleFns::<C>::new(serialize::<C>, deserialize::<C>));
}

/// Before the plugins of replicon: its `finish` closes the list of the rules.
pub(crate) struct RulesPlugin;

impl Plugin for RulesPlugin {
    fn build(&self, _: &mut App) {}

    fn finish(&self, app: &mut App) {
        // By name, not in the order of the code: a server built without the looks has other
        // plugins, and both sides must number the components in the same way.
        let rules: Vec<fn(&mut App)> = app.world().resource::<SharedTypes>().types.values().copied().collect();
        for rule in rules {
            rule(app);
        }
    }
}

fn serialize<C: Shareable>(ctx: &mut SerializeCtx, component: &C, message: &mut Vec<u8>) -> Result<()> {
    let registry = ctx.type_registry.read();
    let mut serializer = bevy_replicon::postcard::Serializer { output: ExtendMutFlavor::new(message) };
    TypedReflectSerializer::new(component.as_partial_reflect(), &registry).serialize(&mut serializer)?;
    Ok(())
}

fn deserialize<C: Shareable>(ctx: &mut WriteCtx, message: &mut Bytes) -> Result<C> {
    let value = {
        let registry = ctx.type_registry.read();
        let mut deserializer = bevy_replicon::postcard::Deserializer::from_flavor(BufFlavor::new(message));
        TypedReflectDeserializer::of::<C>(&registry).deserialize(&mut deserializer)?
    };
    let mut component = C::from_reflect(&*value).ok_or_else(|| format!("{} cannot be made from what arrived", C::type_path()))?;
    C::map_entities(&mut component, ctx);
    Ok(component)
}
