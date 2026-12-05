//! Hot-restart: salvataggio e ripristino dello stato di gameplay.
//!
//! L'orchestratore (`oxide_devloop`) chiede uno snapshot via BRP prima di
//! uccidere il processo, poi riavvia il gioco ricompilato con
//! [`ENV_RESTORE_SNAPSHOT`] che punta al file salvato. Il ripristino avviene in
//! `PostStartup`: il codice nuovo ha già creato il mondo con i suoi `Startup`,
//! e noi ci riapplichiamo sopra lo stato vecchio prima del primo frame.
//!
//! # Cosa si preserva
//!
//! - Le entità con un [`Name`]: il nome (più l'ordine tra omonimi) è l'identità
//!   con cui un'entità vecchia ritrova quella nuova. Le entità senza nome non
//!   hanno un'identità stabile tra due processi e non vengono preservate.
//! - Di quelle entità, i componenti reflect serializzabili che rappresentano
//!   stato di gameplay: tutti quelli definiti fuori dall'engine (i componenti
//!   del gioco) più [`Transform`] e [`Visibility`]. Lo si regola con
//!   [`HotRestartPolicy`].
//! - Le risorse reflect serializzabili del gioco (stesso criterio).
//!
//! # Cosa non si preserva
//!
//! - Componenti e risorse senza `Reflect`, o con campi non serializzabili.
//! - Asset caricati o creati a runtime (mesh, materiali, texture): li ricrea il
//!   codice. Gli handle non sono serializzabili.
//! - Lo stato interno dell'engine (finestre, camera, rendering, fisica...):
//!   lo ricostruisce il codice nuovo.
//! - Entità spawnate a runtime senza `Name`, e quelle che il codice nuovo non
//!   crea più (finiscono in [`RestoreReport::missing_entities`]).
//! - Riferimenti tra entità dentro i componenti del gioco: gli `Entity` cambiano
//!   da un processo all'altro.
//!
//! Nota: i valori impostati dal codice allo spawn (per esempio la velocità
//! iniziale in `Startup`) vengono sovrascritti da quelli dello snapshot. Per
//! vedere subito un nuovo valore iniziale si esclude il tipo dalla policy o si
//! riavvia senza ripristino.

use std::any::TypeId;
use std::collections::{BTreeMap, HashMap, HashSet};

use bevy::ecs::component::ComponentId;
use bevy::prelude::*;
use bevy::reflect::serde::{TypedReflectDeserializer, TypedReflectSerializer};
use bevy::reflect::{TypePath, TypeRegistry};
use bevy::remote::{BrpError, BrpResult, RemoteMethodSystemId, RemoteMethods, error_codes};
use oxide_protocol::devloop::{ENV_RESTORE_SNAPSHOT, RestoreReport, methods};
use serde::de::DeserializeSeed;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Versione del formato dello snapshot. Uno snapshot di un'altra versione
/// viene ignorato invece di essere applicato a metà.
const SNAPSHOT_VERSION: u32 = 1;

/// Registra i metodi BRP del ciclo di sviluppo e, se richiesto, ripristina uno
/// snapshot all'avvio. Va aggiunto dopo `OxideRemotePlugin`.
pub struct HotRestartPlugin;

impl Plugin for HotRestartPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<HotRestartPolicy>();

        let world = app.world_mut();
        let snapshot = world.register_system(snapshot_method);
        let restore = world.register_system(restore_method);
        let report = world.register_system(restore_report_method);
        let mut remote = world.resource_mut::<RemoteMethods>();
        remote.insert(methods::SNAPSHOT, RemoteMethodSystemId::Instant(snapshot));
        remote.insert(methods::RESTORE, RemoteMethodSystemId::Instant(restore));
        remote.insert(methods::RESTORE_REPORT, RemoteMethodSystemId::Instant(report));

        if let Some(path) = std::env::var_os(ENV_RESTORE_SNAPSHOT) {
            app.insert_resource(PendingRestore(path.into()))
                .add_systems(PostStartup, restore_at_startup);
        }
    }
}

/// Quali tipi finiscono nello snapshot.
///
/// Di default: i tipi del gioco (il cui crate non è dell'engine) più
/// [`Transform`] e [`Visibility`].
#[derive(Resource, Debug, Clone)]
pub struct HotRestartPolicy {
    /// Tipi dell'engine da preservare comunque (type path completo).
    pub include: HashSet<String>,
    /// Tipi da non preservare mai, anche se del gioco (type path completo).
    pub exclude: HashSet<String>,
    /// Prefissi dei type path considerati "engine".
    pub engine_prefixes: Vec<String>,
}

impl Default for HotRestartPolicy {
    fn default() -> Self {
        Self {
            include: [Transform::type_path(), Visibility::type_path()]
                .into_iter()
                .chain(gameplay_types())
                .chain(audio_types())
                .chain(animation_types())
                .chain(terrain_types())
                .map(str::to_owned)
                .collect(),
            exclude: HashSet::new(),
            engine_prefixes: ["bevy", "oxide_", "core::", "alloc::", "std::"]
                .into_iter()
                .chain(physics_prefixes())
                .map(str::to_owned)
                .collect(),
        }
    }
}

/// Lo stato di partita, AI e navigazione del gameplay framework è stato di
/// gioco anche se vive in un crate dell'engine.
fn gameplay_types() -> impl Iterator<Item = &'static str> {
    #[cfg(feature = "gameplay")]
    return oxide_gameplay::hot_restart_type_paths().into_iter();
    #[cfg(not(feature = "gameplay"))]
    std::iter::empty()
}

/// Gli emitter e il listener dell'audio sono dati della scena del gioco.
fn audio_types() -> impl Iterator<Item = &'static str> {
    #[cfg(feature = "audio")]
    return oxide_audio::persistent_type_paths().into_iter();
    #[cfg(not(feature = "audio"))]
    std::iter::empty()
}

/// Macchina a stati, look-at e IK di un'entità sono dati della scena del gioco.
fn animation_types() -> impl Iterator<Item = &'static str> {
    #[cfg(feature = "animation")]
    return oxide_animation::persistent_type_paths().into_iter();
    #[cfg(not(feature = "animation"))]
    std::iter::empty()
}

/// Il terreno di un'entità è un dato della scena del gioco.
fn terrain_types() -> impl Iterator<Item = &'static str> {
    #[cfg(feature = "terrain")]
    return oxide_terrain::persistent_type_paths().into_iter();
    #[cfg(not(feature = "terrain"))]
    std::iter::empty()
}

/// I tipi interni del motore di fisica sono "engine" anche se non lo dice il nome.
fn physics_prefixes() -> impl Iterator<Item = &'static str> {
    #[cfg(feature = "physics")]
    return oxide_physics::ENGINE_TYPE_PREFIXES.iter().copied();
    #[cfg(not(feature = "physics"))]
    std::iter::empty()
}

impl HotRestartPolicy {
    pub fn preserves(&self, type_path: &str) -> bool {
        if self.exclude.contains(type_path) {
            return false;
        }
        self.include.contains(type_path) || !self.engine_prefixes.iter().any(|p| type_path.starts_with(p.as_str()))
    }

    /// Esclude un tipo dallo snapshot.
    pub fn exclude<T: TypePath>(&mut self) -> &mut Self {
        self.exclude.insert(T::type_path().to_owned());
        self
    }

    /// Include un tipo dell'engine nello snapshot.
    pub fn include<T: TypePath>(&mut self) -> &mut Self {
        self.include.insert(T::type_path().to_owned());
        self
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct WorldSnapshot {
    version: u32,
    entities: Vec<EntitySnapshot>,
    /// type path → valore.
    resources: BTreeMap<String, Value>,
}

#[derive(Debug, Serialize, Deserialize)]
struct EntitySnapshot {
    name: String,
    /// Posizione tra le entità con lo stesso nome, in ordine di creazione.
    occurrence: u32,
    /// type path → valore.
    components: BTreeMap<String, Value>,
}

#[derive(Resource)]
struct PendingRestore(std::path::PathBuf);

/// Esito del ripristino fatto all'avvio, letto dall'orchestratore.
#[derive(Resource)]
struct LastRestoreReport(RestoreReport);

/// Entità con nome, ordinate per creazione, con l'indice tra gli omonimi.
fn named_entities(world: &mut World) -> Vec<(Entity, String, u32)> {
    let mut entities: Vec<(Entity, String)> = world
        .query::<(Entity, &Name)>()
        .iter(world)
        .map(|(entity, name)| (entity, name.as_str().to_owned()))
        .collect();
    entities.sort_by_key(|(entity, _)| *entity);
    let mut seen: HashMap<String, u32> = HashMap::new();
    entities
        .into_iter()
        .map(|(entity, name)| {
            let counter = seen.entry(name.clone()).or_default();
            let occurrence = *counter;
            *counter += 1;
            (entity, name, occurrence)
        })
        .collect()
}

fn type_id_of(world: &World, component: ComponentId) -> Option<TypeId> {
    world.components().get_info(component).and_then(|info| info.type_id())
}

/// Serializza un componente (o una risorsa, che in Bevy 0.20 è un componente
/// su un'entità dedicata) se la policy lo vuole e se è serializzabile.
fn serialize_component(
    world: &World,
    entity: Entity,
    component: ComponentId,
    registry: &TypeRegistry,
    policy: &HotRestartPolicy,
) -> Option<(String, Value)> {
    let registration = registry.get(type_id_of(world, component)?)?;
    let type_path = registration.type_info().type_path();
    if !policy.preserves(type_path) {
        return None;
    }
    let reflect_component = registration.data::<ReflectComponent>()?;
    let reflected = reflect_component.reflect(world.entity(entity))?;
    let serializer = TypedReflectSerializer::new(reflected.as_partial_reflect(), registry);
    match serde_json::to_value(&serializer) {
        Ok(value) => Some((type_path.to_owned(), value)),
        Err(err) => {
            warn_once!("hot-restart: `{type_path}` cannot be serialized and will not be kept: {err}");
            None
        }
    }
}

fn take_snapshot(world: &mut World) -> WorldSnapshot {
    let entities = named_entities(world);
    let registry = world.resource::<AppTypeRegistry>().clone();
    let registry = registry.read();
    let policy = world.resource::<HotRestartPolicy>().clone();

    let entities = entities
        .into_iter()
        .map(|(entity, name, occurrence)| {
            let ids: Vec<ComponentId> = world.entity(entity).archetype().components().to_vec();
            let components = ids
                .into_iter()
                .filter_map(|id| serialize_component(world, entity, id, &registry, &policy))
                .collect();
            EntitySnapshot { name, occurrence, components }
        })
        .collect();

    let resources = world
        .resource_entities()
        .iter()
        .collect::<Vec<_>>()
        .into_iter()
        .filter_map(|(id, entity)| serialize_component(world, entity, id, &registry, &policy))
        .collect();

    WorldSnapshot {
        version: SNAPSHOT_VERSION,
        entities,
        resources,
    }
}

fn deserialize_value(
    registry: &TypeRegistry,
    type_path: &str,
    value: &Value,
) -> Result<Box<dyn PartialReflect>, String> {
    let registration = registry
        .get_with_type_path(type_path)
        .ok_or_else(|| format!("{type_path}: type no longer registered"))?;
    if registration.data::<ReflectComponent>().is_none() {
        return Err(format!("{type_path}: missing #[reflect(Component)]"));
    }
    TypedReflectDeserializer::new(registration, registry)
        .deserialize(value)
        .map_err(|err| format!("{type_path}: formato cambiato ({err})"))
}

fn apply_snapshot(world: &mut World, snapshot: WorldSnapshot) -> RestoreReport {
    let mut report = RestoreReport::default();
    if snapshot.version != SNAPSHOT_VERSION {
        report
            .skipped
            .push(format!("snapshot versione {} ignorato", snapshot.version));
        return report;
    }

    let by_identity: HashMap<(String, u32), Entity> = named_entities(world)
        .into_iter()
        .map(|(entity, name, occurrence)| ((name, occurrence), entity))
        .collect();
    let registry = world.resource::<AppTypeRegistry>().clone();
    let registry = registry.read();

    for saved in snapshot.entities {
        let Some(&entity) = by_identity.get(&(saved.name.clone(), saved.occurrence)) else {
            report.missing_entities.push(saved.name);
            continue;
        };
        report.matched_entities += 1;
        for (type_path, value) in &saved.components {
            match deserialize_value(&registry, type_path, value) {
                Ok(reflected) => {
                    let reflect_component = registry
                        .get_with_type_path(type_path)
                        .and_then(|r| r.data::<ReflectComponent>())
                        .expect("verificato in deserialize_value");
                    reflect_component.insert(&mut world.entity_mut(entity), &*reflected, &registry);
                    report.restored_values += 1;
                }
                Err(reason) => report.skipped.push(format!("{}: {reason}", saved.name)),
            }
        }
    }

    for (type_path, value) in &snapshot.resources {
        let reflected = match deserialize_value(&registry, type_path, value) {
            Ok(reflected) => reflected,
            Err(reason) => {
                report.skipped.push(format!("risorsa {reason}"));
                continue;
            }
        };
        let component = registry
            .get_with_type_path(type_path)
            .and_then(|r| world.components().get_id(r.type_id()));
        // Una risorsa che il codice nuovo non inizializza più resta fuori:
        // inserirla la farebbe rivivere senza che nessuno la gestisca.
        match component.filter(|id| world.resource_entities().get(*id).is_some()) {
            Some(id) => {
                world.insert_reflect_resource(id, reflected);
                report.restored_values += 1;
            }
            None => report
                .skipped
                .push(format!("resource {type_path}: no longer present")),
        }
    }
    report
}

fn snapshot_method(In(_): In<Option<Value>>, world: &mut World) -> BrpResult {
    // Subito dopo il processo si chiude.
    #[cfg(feature = "terrain")]
    oxide_terrain::remote::keep_copy(world, true);
    serde_json::to_value(take_snapshot(world)).map_err(internal)
}

fn restore_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let snapshot: WorldSnapshot = params
        .ok_or_else(|| BrpError {
            code: error_codes::INVALID_PARAMS,
            message: "missing snapshot".to_owned(),
            data: None,
        })
        .and_then(|value| serde_json::from_value(value).map_err(internal))?;
    let report = apply_snapshot(world, snapshot);
    serde_json::to_value(report).map_err(internal)
}

fn restore_report_method(In(_): In<Option<Value>>, report: Option<Res<LastRestoreReport>>) -> BrpResult {
    serde_json::to_value(report.map(|r| r.0.clone())).map_err(internal)
}

pub(crate) fn restore_at_startup(world: &mut World) {
    let Some(PendingRestore(path)) = world.remove_resource::<PendingRestore>() else {
        return;
    };
    #[cfg(feature = "terrain")]
    oxide_terrain::remote::recover(world);
    let snapshot = std::fs::read(&path)
        .map_err(|err| err.to_string())
        .and_then(|bytes| serde_json::from_slice::<WorldSnapshot>(&bytes).map_err(|err| err.to_string()));
    let report = match snapshot {
        Ok(snapshot) => apply_snapshot(world, snapshot),
        Err(err) => {
            error!("hot-restart: cannot read {}: {err}", path.display());
            RestoreReport {
                skipped: vec![format!("snapshot illeggibile: {err}")],
                ..default()
            }
        }
    };
    info!(
        "hot-restart: {} entities found, {} values restored, {} missing, {} discarded",
        report.matched_entities,
        report.restored_values,
        report.missing_entities.len(),
        report.skipped.len()
    );
    world.insert_resource(LastRestoreReport(report));
}

fn internal(err: impl std::fmt::Display) -> BrpError {
    BrpError {
        code: error_codes::INTERNAL_ERROR,
        message: err.to_string(),
        data: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Component, Reflect, Default, Debug, PartialEq)]
    #[reflect(Component)]
    struct Speed(f32);

    #[derive(Resource, Reflect, Default, Debug, PartialEq)]
    #[reflect(Resource)]
    struct Score(u32);

    /// I tipi di prova vivono in `oxide_runtime::`, che la policy considera
    /// engine: qui li si tratta come tipi del gioco.
    fn test_policy() -> HotRestartPolicy {
        let mut policy = HotRestartPolicy::default();
        policy.engine_prefixes.retain(|p| p != "oxide_");
        policy
    }

    fn world() -> World {
        let mut world = World::new();
        world.init_resource::<AppTypeRegistry>();
        world.insert_resource(test_policy());
        {
            let registry = world.resource::<AppTypeRegistry>();
            let mut registry = registry.write();
            registry.register::<Speed>();
            registry.register::<Score>();
            registry.register::<Transform>();
            registry.register::<Name>();
        }
        world
    }

    #[test]
    fn snapshot_and_restore_by_name() {
        let mut old = world();
        old.spawn((Name::new("A"), Speed(1.0), Transform::from_xyz(1.0, 2.0, 3.0)));
        old.spawn((Name::new("A"), Speed(2.0)));
        old.spawn((Name::new("Gone"), Speed(9.0)));
        old.spawn(Speed(5.0)); // senza nome: non preservata
        old.insert_resource(Score(42));
        let snapshot = take_snapshot(&mut old);
        let json = serde_json::to_value(&snapshot).unwrap();

        let mut new = world();
        let a0 = new.spawn((Name::new("A"), Speed(10.0), Transform::default())).id();
        let a1 = new.spawn((Name::new("A"), Speed(10.0))).id();
        new.insert_resource(Score(0));
        let report = apply_snapshot(&mut new, serde_json::from_value(json).unwrap());

        assert_eq!(new.get::<Speed>(a0), Some(&Speed(1.0)));
        assert_eq!(new.get::<Transform>(a0).unwrap().translation, Vec3::new(1.0, 2.0, 3.0));
        assert_eq!(new.get::<Speed>(a1), Some(&Speed(2.0)));
        assert_eq!(new.resource::<Score>(), &Score(42));
        assert_eq!(report.matched_entities, 2);
        assert_eq!(report.missing_entities, vec!["Gone".to_owned()]);
        assert!(report.skipped.is_empty(), "{:?}", report.skipped);
    }

    #[test]
    fn policy_keeps_game_types_and_transform() {
        let policy = test_policy();
        assert!(policy.preserves(Speed::type_path()));
        assert!(!HotRestartPolicy::default().preserves(Speed::type_path()));
        assert!(policy.preserves(Transform::type_path()));
        assert!(!policy.preserves(GlobalTransform::type_path()));
        assert!(!policy.preserves(Name::type_path()));
    }
}
