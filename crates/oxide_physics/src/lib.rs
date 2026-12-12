//! La fisica di Oxide.
//!
//! Sotto c'è [Rapier](https://rapier.rs) attraverso `bevy_rapier3d` (scelto
//! con i numeri di `docs/physics.md`), ma il gioco usa solo i tipi di questo
//! crate:
//!
//! - componenti: [`RigidBody`], [`Collider`], [`PhysicsMaterial`], [`Mass`],
//!   [`Damping`], [`Sensor`], [`CollisionLayers`], [`Velocity`];
//! - messaggi dei sensori: [`TriggerEntered`], [`TriggerExited`];
//! - interrogazioni: la `SystemParam` [`PhysicsQuery`];
//! - character controller cinematico: [`CharacterController`];
//! - impostazioni globali: la risorsa [`PhysicsSettings`].
//!
//! La simulazione gira a passo fisso in `FixedUpdate` (il gameplay a passo
//! fisso va messo `.before(PhysicsSystems)`) e i corpi che si muovono vengono
//! interpolati fra due passi. Usa il tempo virtuale: con la simulazione in
//! pausa (l'editor la mette in pausa all'avvio) la fisica è ferma.

pub mod character;
pub mod components;
pub mod heightfield;
pub mod query;
#[cfg(test)]
mod tests;

use bevy::prelude::*;
use bevy_rapier3d::prelude as rp;
use bevy_transform_interpolation::prelude::TransformInterpolationPlugin;
use bevy::remote::BrpResult;
use bevy::tasks::available_parallelism;
use oxide_axes::DOWN;
use oxide_protocol::{PhysicsDebugDraw, methods};
use oxide_remote::{OxideRemotePlugin, internal_error, parse_params};
use serde_json::Value;

pub use character::{CharacterController, CharacterInput, CharacterState, CharacterSystems};
pub use components::{
    Collider, CollisionLayers, Damping, Mass, PhysicsMaterial, RigidBody, Sensor, TriggerEntered, TriggerExited,
    Velocity,
};
pub use heightfield::{ColliderOf, Heightfield, HeightfieldCollider};
pub use query::{PhysicsQuery, QueryFilter, RayHit, ShapeHit};

/// Prefissi dei type path dei tipi interni del motore. Non vanno salvati
/// nelle scene né preservati dall'hot-restart: si ricostruiscono dai nostri
/// componenti.
pub const ENGINE_TYPE_PREFIXES: &[&str] = &["bevy_rapier3d::", "rapier3d::", "parry3d::", "bevy_transform_interpolation::"];

/// Il gioco usa la fisica attraverso questo plugin (`OxidePlugins` lo aggiunge
/// da solo quando la feature `physics` di `oxide_runtime` è attiva).
#[derive(Default)]
pub struct OxidePhysicsPlugin;

/// Impostazioni globali della simulazione, modificabili dall'inspector.
#[derive(Resource, Reflect, Clone, Debug, PartialEq)]
#[reflect(Resource, Default)]
pub struct PhysicsSettings {
    /// Acceleration of gravity (m/s²): downwards is -Z.
    pub gravity: Vec3,
    /// Iterazioni (sotto-passi) del solver per ogni passo fisso: più sono,
    /// più le pile sono stabili e più costa.
    pub solver_iterations: u32,
    /// Disegna collider e contatti (anche con `oxide.physics.debug_draw`).
    pub debug_draw: bool,
}

impl Default for PhysicsSettings {
    fn default() -> Self {
        Self { gravity: DOWN * 9.81, solver_iterations: 4, debug_draw: false }
    }
}

/// Il passo di fisica in `FixedUpdate`: sincronizzazione, simulazione e
/// scrittura dei risultati. I sistemi del gioco che muovono corpi a passo
/// fisso vanno prima, quelli che leggono i risultati dopo.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct PhysicsSystems;

impl Plugin for OxidePhysicsPlugin {
    fn build(&self, app: &mut App) {
        configure_rayon();
        // I collider dalle mesh leggono gli asset `Mesh`; nelle app senza
        // rendering (test, server) li si crea qui.
        if !app.is_plugin_added::<AssetPlugin>() {
            app.add_plugins(AssetPlugin::default());
        }
        if !app.world().contains_resource::<Assets<Mesh>>() {
            app.init_asset::<Mesh>();
        }
        app.add_plugins(rp::RapierPhysicsPlugin::<rp::NoUserData>::default().in_fixed_schedule())
            .add_plugins(TransformInterpolationPlugin::default())
            .insert_resource(rp::TimestepMode::Fixed { dt: 1.0 / 64.0, substeps: 1 })
            .configure_sets(
                FixedUpdate,
                (rp::PhysicsSet::SyncBackend, rp::PhysicsSet::StepSimulation, rp::PhysicsSet::Writeback)
                    .in_set(PhysicsSystems),
            )
            .register_type::<PhysicsSettings>()
            .init_resource::<PhysicsSettings>()
            .add_plugins((components::plugin, character::plugin))
            .add_systems(PreUpdate, apply_settings)
            // Teletrasporti: vedi `reset_easing_on_teleport`.
            .add_systems(RunFixedMainLoop, reset_easing_on_teleport.in_set(RunFixedMainLoopSystems::BeforeFixedMainLoop))
            .add_systems(FixedFirst, follow_fixed_timestep);
        // Il disegno di debug serve i gizmo, che mancano nelle app senza
        // rendering (test, server).
        if app.is_plugin_added::<bevy::gizmos::GizmoPlugin>() {
            app.add_plugins(rp::RapierDebugRenderPlugin { enabled: false, ..default() })
                .add_systems(PostUpdate, apply_debug_draw);
        }
    }
}

/// Il solver parallelo di Rapier usa il pool globale di rayon. Con l'SMT il
/// secondo thread di ogni core non aiuta, anzi: sul 5950X 16 thread fanno
/// 6,5 ms per passo, 32 ne fanno 7,4 bruciando il doppio della CPU (vedi
/// `docs/physics.md`). Si usa quindi un thread per core fisico, stimato come
/// metà dei processori logici dalle 8 unità in su. `RAYON_NUM_THREADS`
/// resta la via per sceglierlo a mano.
fn configure_rayon() {
    if std::env::var_os("RAYON_NUM_THREADS").is_some() {
        return;
    }
    let logical = available_parallelism();
    let threads = if logical >= 8 { logical / 2 } else { logical };
    // Fallisce solo se il pool esiste già (un secondo `App` nello stesso processo).
    let _ = rayon::ThreadPoolBuilder::new().num_threads(threads).build_global();
}

/// Un corpo interpolato spostato dal gioco in `Update` (nuova partita,
/// rinascita, caricamento) deve restare dove l'ha messo. La libreria
/// d'interpolazione se ne accorge solo dopo il passo fisso, e intanto
/// `FixedFirst` rimette la posizione di fine interpolazione: il teletrasporto
/// andrebbe perso. Qui, prima del passo, si azzera l'interpolazione dei corpi
/// lontani dal segmento che stavano percorrendo. Gli spostamenti piccoli (per
/// esempio solo la rotazione scritta dal gameplay) non contano.
fn reset_easing_on_teleport(mut bodies: Query<(&Transform, &mut bevy_transform_interpolation::TranslationEasingState)>) {
    for (transform, mut easing) in &mut bodies {
        let (Some(start), Some(end)) = (easing.start, easing.end) else { continue };
        let segment = end - start;
        let t = if segment.length_squared() > 0.0 {
            ((transform.translation - start).dot(segment) / segment.length_squared()).clamp(0.0, 1.0)
        } else {
            0.0
        };
        if transform.translation.distance(start + segment * t) > character::TELEPORT_DISTANCE {
            easing.start = None;
            easing.end = None;
        }
    }
}

/// Rapier fa un passo lungo quanto il passo fisso di Bevy, anche se il gioco lo cambia.
fn follow_fixed_timestep(fixed: Res<Time<Fixed>>, mut mode: ResMut<rp::TimestepMode>) {
    let dt = fixed.timestep().as_secs_f32();
    if !matches!(*mode, rp::TimestepMode::Fixed { dt: current, .. } if current == dt) {
        *mode = rp::TimestepMode::Fixed { dt, substeps: 1 };
    }
}

fn apply_settings(
    settings: Res<PhysicsSettings>,
    mut configs: Query<&mut rp::RapierConfiguration>,
    mut contexts: Query<&mut rp::RapierContextSimulation>,
    mut applied: Local<bool>,
) {
    // Il contesto di Rapier nasce in `PreStartup`: si applica appena c'è.
    if *applied && !settings.is_changed() {
        return;
    }
    let mut any = false;
    for mut config in &mut configs {
        config.gravity = settings.gravity;
        any = true;
    }
    for mut context in &mut contexts {
        context.integration_parameters.num_solver_iterations = settings.solver_iterations.max(1) as usize;
    }
    *applied = any;
}

fn apply_debug_draw(settings: Res<PhysicsSettings>, mut debug: ResMut<rp::DebugRenderContext>) {
    if debug.enabled != settings.debug_draw {
        debug.enabled = settings.debug_draw;
    }
}

/// Aggiunge i metodi BRP della fisica (`oxide.physics.*`).
pub fn register_methods(plugin: OxideRemotePlugin) -> OxideRemotePlugin {
    plugin.with_method(methods::PHYSICS_DEBUG_DRAW, debug_draw_method)
}

/// `oxide.physics.debug_draw`: `{"enabled": bool}` lo imposta, senza
/// parametri lo inverte. Risponde con lo stato attuale.
fn debug_draw_method(In(params): In<Option<Value>>, settings: Option<ResMut<PhysicsSettings>>) -> BrpResult {
    let mut settings = settings.ok_or_else(|| internal_error("physics is not enabled in this game"))?;
    let enabled = match params {
        Some(Value::Null) | None => !settings.debug_draw,
        params => parse_params::<PhysicsDebugDraw>(params)?.enabled,
    };
    settings.debug_draw = enabled;
    serde_json::to_value(PhysicsDebugDraw { enabled }).map_err(|err| internal_error(err.to_string()))
}

/// Configurazione dei task pool di Bevy pensata per la fisica: il pool di
/// calcolo (quello usato dal motore e dai `par_iter`) prende tutti i core
/// tranne quelli riservati a IO e lavori asincroni, che qui sono al più 2
/// ciascuno invece dei 4 di Bevy. Vedi `docs/physics.md` per le misure.
pub fn task_pool_options() -> bevy::app::TaskPoolOptions {
    let mut options = bevy::app::TaskPoolOptions::default();
    options.io.max_threads = 2;
    options.async_compute.max_threads = 2;
    // Con meno di 8 core resta la ripartizione di Bevy.
    if available_parallelism() < 8 {
        return bevy::app::TaskPoolOptions::default();
    }
    options
}
