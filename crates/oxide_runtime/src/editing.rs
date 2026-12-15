//! Operazioni di editing sulle entità, chiamate dall'editor via BRP: crea
//! (menu Add), serializza e rigenera gruppi (copia, incolla, duplica,
//! eliminazione con annulla), cambia genitore, aggiunge un componente con il
//! suo valore di default.
//!
//! I gruppi viaggiano nel formato delle scene (vedi [`crate::scene`]): le
//! radici perdono `ChildOf` e il loro genitore viaggia a parte, così un gruppo
//! si può rigenerare sotto un genitore qualsiasi.

use crate::primitives::{BaseColor, Shape};
use crate::scene;
use bevy::ecs::entity::EntityHashSet;
use bevy::prelude::*;
use bevy::reflect::serde::TypedReflectSerializer;
use bevy::remote::BrpResult;
use oxide_axes::{DOWN, FORWARD, LOOK_FORWARD, UP};
use oxide_protocol::editing::{
    ComponentRef, CreateEntity, EntityId, EntityKind, EntityList, Reparent, RootInfo, SerializedEntities,
    SpawnEntities, SpawnedEntities, methods,
};
use oxide_remote::editor::{EditorCamera, EditorState};
use oxide_remote::{AssetPart, EditorOnly, OxideRemotePlugin, internal_error, invalid_params, parse_params};
use serde_json::Value;

/// Distanza dalla camera dell'editor a cui compaiono le entità nuove.
const SPAWN_DISTANCE: f32 = 5.0;

pub(crate) fn register(plugin: OxideRemotePlugin) -> OxideRemotePlugin {
    plugin
        .with_method(methods::ENTITY_CREATE, create_method)
        .with_method(methods::ENTITY_SERIALIZE, serialize_method)
        .with_method(methods::ENTITY_SPAWN, spawn_method)
        .with_method(methods::ENTITY_DESPAWN, despawn_method)
        .with_method(methods::ENTITY_REPARENT, reparent_method)
        .with_method(methods::COMPONENT_ADD_DEFAULT, add_default_method)
}

fn json(value: impl serde::Serialize) -> BrpResult {
    serde_json::to_value(value).map_err(|err| internal_error(err.to_string()))
}

fn entity(bits: u64, world: &World) -> Result<Entity, bevy::remote::BrpError> {
    Entity::try_from_bits(bits)
        .filter(|entity| world.get_entity(*entity).is_ok())
        .ok_or_else(|| invalid_params(format!("entity {bits} does not exist")))
}

fn create_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: CreateEntity = parse_params(params)?;
    let parent = request.parent.map(|bits| entity(bits, world)).transpose()?;
    let id = create(world, request.kind, parent);
    json(EntityId { entity: id.to_bits() })
}

/// Crea un'entità del tipo scelto davanti alla camera dell'editor (o
/// nell'origine del genitore).
pub fn create(world: &mut World, kind: EntityKind, parent: Option<Entity>) -> Entity {
    let snap = world.get_resource::<EditorState>().and_then(|state| state.snap.translate);
    let world_position = world
        .query_filtered::<&GlobalTransform, With<EditorCamera>>()
        .iter(world)
        .next()
        .map(|camera| camera.translation() + camera.forward().as_vec3() * SPAWN_DISTANCE)
        .unwrap_or(Vec3::ZERO);
    let world_position = match snap {
        Some(step) if step > 0.0 => (world_position / step).round() * step,
        _ => world_position,
    };
    let transform = match parent.and_then(|parent| world.get::<GlobalTransform>(parent).copied()) {
        Some(_) => Transform::default(),
        None => Transform::from_translation(world_position),
    };

    let mut entity = world.spawn((Name::new(kind.label()), transform, Visibility::default()));
    let gray = BaseColor(Color::srgb(0.8, 0.8, 0.8));
    match kind {
        EntityKind::Empty => {}
        EntityKind::Cube => {
            entity.insert((Shape::Cuboid { size: Vec3::ONE }, gray));
        }
        EntityKind::Sphere => {
            entity.insert((Shape::Sphere { radius: 0.5 }, gray));
        }
        EntityKind::Plane => {
            entity.insert((Shape::Plane { size: Vec2::splat(4.0) }, gray));
        }
        EntityKind::Cylinder => {
            entity.insert((Shape::Cylinder { radius: 0.5, height: 1.0 }, gray));
        }
        EntityKind::Capsule => {
            entity.insert((Shape::Capsule { radius: 0.4, length: 1.0 }, gray));
        }
        EntityKind::DirectionalLight => {
            entity.insert((
                DirectionalLight::default(),
                Transform::from_translation(transform.translation).looking_to(Vec3::new(0.6, -0.4, -1.0), UP),
            ));
        }
        EntityKind::PointLight => {
            entity.insert(PointLight::default());
        }
        EntityKind::SpotLight => {
            entity.insert((
                SpotLight::default(),
                Transform::from_translation(transform.translation).looking_to(DOWN, FORWARD),
            ));
        }
        EntityKind::Camera => {
            entity.insert((Camera3d::default(), transform.with_rotation(LOOK_FORWARD)));
        }
        // Le entità del renderer: il loro aspetto lo danno i componenti di
        // `oxide_render` (senza la feature `render` restano vuote).
        EntityKind::RenderSettings => {
            #[cfg(feature = "render")]
            entity.insert(oxide_render::settings::RenderSettings::default());
        }
        // Nell'origine, come il terreno. Se la scena non ha ancora un sole se ne
        // crea uno: il cielo lo gira secondo l'ora.
        EntityKind::Sky => {
            #[cfg(feature = "render")]
            {
                entity.insert((oxide_render::sky::Sky::default(), Transform::default()));
                let has_sun = entity.world_scope(|world| world.query::<&DirectionalLight>().iter(world).next().is_some());
                if !has_sun {
                    entity.world_scope(|world| {
                        world.spawn((Name::new("Sun"), DirectionalLight { shadow_maps_enabled: true, ..default() }, Transform::default()));
                    });
                }
            }
        }
        EntityKind::FogVolume => {
            entity.insert((bevy::light::FogVolume::default(), transform.with_scale(Vec3::new(20.0, 20.0, 6.0))));
        }
        EntityKind::ReflectionProbe => {
            #[cfg(feature = "render")]
            entity.insert((oxide_render::probes::ReflectionProbe::default(), transform.with_scale(Vec3::new(20.0, 20.0, 10.0))));
        }
        EntityKind::Decal => {
            #[cfg(feature = "render")]
            entity.insert((oxide_render::decals::Decal::default(), transform.with_scale(Vec3::new(2.0, 2.0, 1.0))));
        }
        // Senza clip: si sceglie nell'inspector (o si trascina un suono dal
        // Content Browser, che crea l'emitter già con la clip).
        EntityKind::AudioEmitter => {
            #[cfg(feature = "audio")]
            entity.insert(oxide_audio::AudioEmitter::default());
        }
        EntityKind::ParticleEffect => {
            #[cfg(feature = "render")]
            entity.insert(oxide_render::vfx::ParticleEffect::default());
        }
        // Without a file: it is chosen in Details (or a `.ply`/`.spz` dragged
        // from the Content Browser creates the splat with its file).
        EntityKind::GaussianSplat => {
            #[cfg(feature = "render")]
            entity.insert(oxide_render::splat::GaussianSplat::default());
        }
        // The level's music, chosen in Level Settings.
        EntityKind::LevelSettings => {
            #[cfg(feature = "audio")]
            entity.insert(oxide_audio::music::LevelMusic::default());
        }
        // Senza documento: si sceglie nell'inspector (o si trascina un `.oxui`
        // dal Content Browser, che crea la radice già col documento).
        EntityKind::UiRoot => {
            #[cfg(feature = "ui")]
            entity.insert(oxide_ui::UiRoot::default());
        }
        // Nell'origine: è grande, davanti alla camera sarebbe fuori posto.
        EntityKind::Terrain => {
            #[cfg(feature = "terrain")]
            match entity.world_scope(|world| oxide_terrain::remote::new_asset(world, &Default::default())) {
                Ok(asset) => {
                    entity.insert((oxide_terrain::Terrain::new(asset), Transform::default()));
                }
                Err(err) => error!("terrain: {err}"),
            }
        }
        // Stage devices (Live module): they look along their -Z, like cameras.
        // Fixtures hang, so with no rotation they shine down.
        EntityKind::Fixture => {
            #[cfg(feature = "live")]
            entity.insert(oxide_live::stage::Fixture::default());
        }
        EntityKind::Projector => {
            #[cfg(feature = "live")]
            entity.insert((oxide_live::stage::Projector::default(), transform.with_rotation(LOOK_FORWARD)));
        }
        EntityKind::Screen => {
            // Towards who looks along X.
            #[cfg(feature = "live")]
            entity.insert((oxide_live::stage::Screen::default(), transform.with_rotation(Quat::from_rotation_z(std::f32::consts::PI))));
        }
        EntityKind::Laser => {
            #[cfg(feature = "live")]
            entity.insert((oxide_live::stage::LaserProjector::default(), transform.with_rotation(LOOK_FORWARD)));
        }
        // A box the size of an audience block, to scale.
        EntityKind::LaserZone => {
            #[cfg(feature = "live")]
            {
                entity.insert(oxide_live::stage::LaserZone::default());
                if let Some(mut transform) = entity.get_mut::<Transform>() {
                    transform.scale = Vec3::new(4.0, 6.0, 2.5);
                }
            }
        }
    }
    let id = entity.id();
    if let Some(parent) = parent {
        world.entity_mut(id).insert(ChildOf(parent));
    }
    id
}

/// Le radici di un insieme di entità: quelle senza antenati nell'insieme.
fn roots_of(world: &World, entities: &[Entity]) -> Vec<Entity> {
    let set: EntityHashSet = entities.iter().copied().collect();
    entities
        .iter()
        .copied()
        .filter(|entity| {
            let mut current = world.get::<ChildOf>(*entity).map(ChildOf::parent);
            while let Some(ancestor) = current {
                if set.contains(&ancestor) {
                    return false;
                }
                current = world.get::<ChildOf>(ancestor).map(ChildOf::parent);
            }
            true
        })
        .collect()
}

/// Le radici e tutti i loro discendenti (con `Transform`, non dell'editor).
fn with_descendants(world: &World, roots: &[Entity]) -> Vec<Entity> {
    let mut out = Vec::new();
    let mut stack: Vec<Entity> = roots.iter().rev().copied().collect();
    while let Some(entity) = stack.pop() {
        if world.get::<Transform>(entity).is_none()
            || world.get::<EditorOnly>(entity).is_some()
            || world.get::<AssetPart>(entity).is_some()
        {
            continue;
        }
        out.push(entity);
        if let Some(children) = world.get::<Children>(entity) {
            stack.extend(children.iter().rev());
        }
    }
    out
}

/// Serializza le entità indicate con i loro discendenti.
pub fn serialize(world: &mut World, entities: &[Entity]) -> Result<SerializedEntities, String> {
    let roots = roots_of(world, entities);
    let all = with_descendants(world, &roots);
    let detach: EntityHashSet = roots.iter().copied().collect();
    let (data, _) = scene::serialize_entities(world, all, &detach)?;
    let roots = roots
        .iter()
        .map(|root| RootInfo {
            entity: root.to_bits(),
            parent: world.get::<ChildOf>(*root).map(|child_of| child_of.parent().to_bits()),
        })
        .collect();
    Ok(SerializedEntities { data, roots })
}

fn serialize_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: EntityList = parse_params(params)?;
    let entities = request.entities.iter().map(|bits| entity(*bits, world)).collect::<Result<Vec<_>, _>>()?;
    json(serialize(world, &entities).map_err(internal_error)?)
}

/// Rigenera un gruppo serializzato, rimettendo ogni radice sotto il genitore
/// richiesto (se esiste ancora) e spostandola di `offset`.
pub fn spawn(world: &mut World, request: &SpawnEntities) -> Result<SpawnedEntities, String> {
    let map = scene::spawn_from_text(world, &request.data)?;
    let mut roots = Vec::new();
    for info in &request.roots {
        let Some(old) = Entity::try_from_bits(info.entity) else { continue };
        let Some(&new) = map.get(&old) else { continue };
        if let Some(offset) = request.offset
            && let Some(mut transform) = world.get_mut::<Transform>(new)
        {
            transform.translation += Vec3::from_array(offset);
        }
        let parent = info
            .parent
            .and_then(Entity::try_from_bits)
            .filter(|parent| world.get_entity(*parent).is_ok());
        if let Some(parent) = parent {
            world.entity_mut(new).insert(ChildOf(parent));
        }
        roots.push((info.entity, new.to_bits()));
    }
    let all = map.iter().map(|(old, new)| (old.to_bits(), new.to_bits())).collect();
    Ok(SpawnedEntities { roots, all })
}

fn spawn_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: SpawnEntities = parse_params(params)?;
    json(spawn(world, &request).map_err(internal_error)?)
}

fn despawn_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: EntityList = parse_params(params)?;
    let entities = request.entities.iter().map(|bits| entity(*bits, world)).collect::<Result<Vec<_>, _>>()?;
    let serialized = serialize(world, &entities).map_err(internal_error)?;
    for root in roots_of(world, &entities) {
        if let Ok(entity) = world.get_entity_mut(root) {
            entity.despawn();
        }
    }
    json(serialized)
}

/// Cambia genitore mantenendo la posizione nel mondo. Un'entità non può
/// diventare figlia di sé stessa o di un suo discendente.
pub fn reparent(world: &mut World, entities: &[Entity], parent: Option<Entity>) -> Vec<Entity> {
    let mut changed = Vec::new();
    for &entity in entities {
        if Some(entity) == parent || world.get::<ChildOf>(entity).map(ChildOf::parent) == parent {
            continue;
        }
        if let Some(parent) = parent {
            let mut current = Some(parent);
            let mut cycle = false;
            while let Some(ancestor) = current {
                if ancestor == entity {
                    cycle = true;
                    break;
                }
                current = world.get::<ChildOf>(ancestor).map(ChildOf::parent);
            }
            if cycle {
                continue;
            }
        }
        let global = world.get::<GlobalTransform>(entity).copied().unwrap_or_default();
        let parent_global = parent.and_then(|parent| world.get::<GlobalTransform>(parent).copied());
        let local = match parent_global {
            Some(parent_global) => global.reparented_to(&parent_global),
            None => global.compute_transform(),
        };
        let mut entity_mut = world.entity_mut(entity);
        entity_mut.insert(local);
        match parent {
            Some(parent) => {
                entity_mut.insert(ChildOf(parent));
            }
            None => {
                entity_mut.remove::<ChildOf>();
            }
        }
        changed.push(entity);
    }
    changed
}

fn reparent_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: Reparent = parse_params(params)?;
    let entities = request.entities.iter().map(|bits| entity(*bits, world)).collect::<Result<Vec<_>, _>>()?;
    let parent = request.parent.map(|bits| entity(bits, world)).transpose()?;
    let changed = reparent(world, &entities, parent);
    json(EntityList {
        entities: changed.into_iter().map(Entity::to_bits).collect(),
    })
}

/// Inserisce un componente con il suo `Default` riflesso e restituisce il
/// valore inserito, serializzato come lo serializza il BRP.
fn add_default_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: ComponentRef = parse_params(params)?;
    let target = entity(request.entity, world)?;
    let registry = world.resource::<AppTypeRegistry>().clone();
    let registry = registry.read();
    let registration = registry
        .get_with_type_path(&request.component)
        .ok_or_else(|| invalid_params(format!("{} is not registered", request.component)))?;
    let default = registration
        .data::<ReflectDefault>()
        .ok_or_else(|| invalid_params(format!("{} has no default value", request.component)))?;
    let component = registration
        .data::<ReflectComponent>()
        .ok_or_else(|| invalid_params(format!("{} is not a component", request.component)))?;
    let value = default.default();
    component.insert(&mut world.entity_mut(target), value.as_partial_reflect(), &registry);
    serde_json::to_value(TypedReflectSerializer::new(value.as_partial_reflect(), &registry))
        .map_err(|err| internal_error(err.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app() -> App {
        let mut app = App::new();
        app.add_plugins(TransformPlugin);
        app.register_type::<Shape>()
            .register_type::<BaseColor>()
            .register_type::<Name>()
            .register_type::<EditorOnly>();
        app
    }

    #[test]
    fn a_group_round_trips_with_its_hierarchy_under_a_new_parent() {
        let mut app = app();
        let world = app.world_mut();
        let holder = world.spawn((Name::new("Holder"), Transform::from_xyz(10.0, 0.0, 0.0))).id();
        let root = world.spawn((Name::new("Root"), Transform::from_xyz(1.0, 0.0, 0.0), ChildOf(holder))).id();
        let child = world.spawn((Name::new("Child"), Transform::from_xyz(0.0, 1.0, 0.0), ChildOf(root))).id();

        // Selezionare figlio e radice copia la radice una volta sola.
        let serialized = serialize(world, &[child, root]).unwrap();
        assert_eq!(serialized.roots, vec![RootInfo { entity: root.to_bits(), parent: Some(holder.to_bits()) }]);

        let spawned = spawn(
            world,
            &SpawnEntities {
                data: serialized.data,
                roots: vec![RootInfo { entity: root.to_bits(), parent: None }],
                offset: Some([0.0, 0.0, 5.0]),
            },
        )
        .unwrap();
        assert_eq!(spawned.all.len(), 2);
        let new_root = Entity::from_bits(spawned.roots[0].1);
        assert!(world.get::<ChildOf>(new_root).is_none(), "no parent, as requested");
        assert_eq!(world.get::<Transform>(new_root).unwrap().translation, Vec3::new(1.0, 0.0, 5.0));
        let children = world.get::<Children>(new_root).expect("the hierarchy stays");
        assert_eq!(children.len(), 1);
        assert_eq!(world.get::<Name>(children[0]).unwrap().as_str(), "Child");
    }

    #[test]
    fn reparent_keeps_the_world_position_and_refuses_cycles() {
        let mut app = app();
        let world = app.world_mut();
        let parent = world.spawn(Transform::from_xyz(10.0, 0.0, 0.0)).id();
        let entity = world.spawn(Transform::from_xyz(1.0, 2.0, 3.0)).id();
        app.update();

        let world = app.world_mut();
        assert_eq!(reparent(world, &[entity], Some(parent)), vec![entity]);
        assert_eq!(world.get::<Transform>(entity).unwrap().translation, Vec3::new(-9.0, 2.0, 3.0));
        // Il genitore non può diventare figlio di suo figlio.
        assert!(reparent(world, &[parent], Some(entity)).is_empty());
        app.update();

        let world = app.world_mut();
        assert_eq!(reparent(world, &[entity], None), vec![entity]);
        assert!(world.get::<ChildOf>(entity).is_none());
        assert_eq!(world.get::<Transform>(entity).unwrap().translation, Vec3::new(1.0, 2.0, 3.0));
    }
}
