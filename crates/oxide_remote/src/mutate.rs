//! `world.mutate_components` che sa anche accorciare una lista.
//!
//! Quello di Bevy applica il valore elemento per elemento: gli elementi in più
//! della lista vecchia restano dov'erano, e togliere un elemento da Details (o
//! annullare un'aggiunta) non avrebbe effetto.

use bevy::prelude::*;
use bevy::reflect::ReflectMut;
use bevy::remote::BrpResult;
use bevy::remote::builtin_methods::{BrpMutateComponentsParams, process_remote_mutate_components_request};
use serde_json::Value;

pub fn mutate_components(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: BrpMutateComponentsParams = crate::parse_params(params.clone())?;
    let result = process_remote_mutate_components_request(In(params), world)?;
    if let Value::Array(items) = &request.value {
        shorten(world, &request, items.len());
    }
    Ok(result)
}

fn shorten(world: &mut World, request: &BrpMutateComponentsParams, len: usize) {
    let registry = world.resource::<AppTypeRegistry>().clone();
    let registry = registry.read();
    let Some(component) = registry
        .get_with_type_path(&request.component)
        .and_then(|registration| registration.data::<ReflectComponent>())
    else {
        return;
    };
    let Some(mut component) = component.reflect_mut(world.entity_mut(request.entity)) else { return };
    let Ok(field) = component.reflect_path_mut(request.path.as_str()) else { return };
    if let ReflectMut::List(list) = field.reflect_mut() {
        while list.len() > len {
            list.pop();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[derive(Component, Reflect, Default)]
    #[reflect(Component)]
    struct Bag {
        items: Vec<u32>,
        place: [f32; 2],
    }

    #[test]
    fn a_list_takes_the_length_it_is_given() {
        let mut world = World::new();
        let registry = AppTypeRegistry::default();
        registry.write().register::<Bag>();
        world.insert_resource(registry);
        let bag = world.spawn(Bag { items: vec![1, 2, 3], place: [0.0; 2] }).id();
        let mut write = |path: &str, value: Value| {
            let params = json!({ "entity": bag, "component": Bag::type_path(), "path": path, "value": value });
            mutate_components(In(Some(params)), &mut world).unwrap();
            let bag = world.get::<Bag>(bag).unwrap();
            (bag.items.clone(), bag.place)
        };
        assert_eq!(write(".items", json!([1, 3])).0, [1, 3]);
        assert_eq!(write(".items", json!([1, 3, 5, 7])).0, [1, 3, 5, 7]);
        assert!(write(".items", json!([])).0.is_empty());
        assert_eq!(write(".place", json!([4.0, 5.0])).1, [4.0, 5.0]);
    }
}
