//! Water (`docs/water.md`): two systems that are one water on screen.
//!
//! - **Surface** ([`body`]): oceans, lakes and rivers with waves from a
//!   spectrum and by hand, drawn by `oxide_render::water`. Fast, beautiful,
//!   the same on every machine.
//! - **Flow** ([`flow`]): real shallow water dynamics in domains over the
//!   level, simulated and baked into `.oxflow` states, with three modes
//!   (Baked, Baked + local, Live) as the main scalability control.
//!
//! Everything that is not drawing asks the same question, [`WaterQuery`]:
//! the height, normal, velocity and depth of the water at a point. Buoyancy
//! ([`buoyancy`]), the camera under water ([`camera`]) and the editor's
//! `water.query` use only that.

pub mod body;
pub mod buoyancy;
pub mod camera;
pub mod flow;
pub mod methods;
pub mod query;
pub mod surface;
pub mod spray;
pub mod wakes;

use bevy::prelude::*;

pub use body::{GerstnerWave, LevelWind, WaterBody, WaterExclusion, WaterLook, WaterShape, Waves, WaveQuality, WindSource};
pub use buoyancy::{Buoyancy, BuoyancyHull, BuoyancyMode, Pontoon};
pub use camera::{CameraWater, SurfAudio};
pub use flow::{FlowDomain, FlowEdge, FlowMode, FlowModifier, FlowModifierKind};
pub use methods::register_methods;
pub use query::{WaterHit, WaterQuery};

/// The cameras someone looks through: the editor's and the level's. The
/// engine's own capture cameras (Patina's cards, internal passes) get no
/// water state and no underwater pass: nobody sees them.
pub type Viewers = (
    With<Camera3d>,
    Without<oxide_render::settings::RenderInternal>,
    Without<oxide_render::patina::surface_cache::PatinaInternal>,
);

/// Components the water writes on cameras every frame: level files never
/// save them.
pub const RUNTIME_TYPES: &[&str] = &[
    "oxide_water::camera::CameraWater",
    "oxide_render::lens_wetness::LensWetness",
];

/// The water's clock: seconds that run in the editor too (the sea moves
/// while you build the level) and the same for the CPU query and the GPU.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq)]
pub struct WaterClock(pub f64);

impl WaterClock {
    /// Seconds as the shaders take them: wrapped every hour of water time so
    /// `f32` keeps its precision. The waves jump once an hour.
    pub fn seconds(&self) -> f32 {
        (self.0 % 3600.0) as f32
    }
}

/// The water systems, in order each frame.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub enum WaterSystems {
    /// The clock, the waves, the Flow solvers.
    Simulate,
    /// The meshes and materials of the surfaces.
    Draw,
}

/// Content folder of the project (for `.oxflow` files), set by the runtime.
#[derive(Resource, Clone, Debug, Default)]
pub struct WaterContent(pub std::path::PathBuf);

pub struct OxideWaterPlugin;

impl Plugin for OxideWaterPlugin {
    fn build(&self, app: &mut App) {
        app.register_type::<WaterBody>()
            .register_type::<WaterExclusion>()
            .register_type::<Buoyancy>()
            .register_type::<FlowDomain>()
            .register_type::<FlowModifier>()
            .register_type::<SurfAudio>()
            .init_resource::<WaterClock>()
            .init_resource::<LevelWind>()
            .init_resource::<WaterContent>()
            .init_resource::<SurfAudio>()
            .init_resource::<wakes::Wakes>()
            .init_resource::<wakes::WakeInputs>()
            .init_resource::<spray::Bows>()
            .configure_sets(Update, (WaterSystems::Simulate, WaterSystems::Draw).chain())
            .add_systems(First, tick_clock)
            .add_systems(
                Update,
                (
                    body::update_waves,
                    flow::run_domains,
                    buoyancy::build_hulls,
                    (wakes::step_wakes, wakes::gather_wakes, spray::spray).chain(),
                    spray::fall_spray.after(flow::run_domains),
                    spray::crest_spray.after(body::update_waves),
                )
                    .in_set(WaterSystems::Simulate),
            )
            .add_systems(PostUpdate, camera::update_cameras.after(bevy::transform::TransformSystems::Propagate))
            .add_systems(
                FixedUpdate,
                buoyancy::float.before(oxide_physics::PhysicsSystems),
            );
        surface::build(app);
        flow::build(app);
    }
}

fn tick_clock(mut clock: ResMut<WaterClock>, time: Res<Time<Real>>) {
    clock.0 += time.delta_secs_f64();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_clock_wraps_for_the_shaders() {
        assert_eq!(WaterClock(3601.5).seconds(), 1.5);
    }

    #[test]
    fn runtime_types_are_the_real_paths() {
        use bevy::reflect::TypePath;
        assert_eq!(
            RUNTIME_TYPES,
            [
                crate::camera::CameraWater::type_path(),
                oxide_render::lens_wetness::LensWetness::type_path(),
            ]
        );
    }

    #[test]
    fn clock_system_has_compatible_access() {
        IntoSystem::into_system(tick_clock).initialize(&mut World::new());
    }
}
