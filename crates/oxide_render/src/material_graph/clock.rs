//! The clock the shaders read (`globals.time`: the Time node, Panner, Rotator,
//! wind, clouds).
//!
//! In a game it is the game's time: it stops when the game pauses. Inside the
//! editor the level is paused outside Play, and animated materials would stand
//! still while they are being made: there the clock keeps running with the
//! wall clock, as a realtime viewport in another engine does. It never jumps: Play only
//! changes how fast it advances.

use bevy::prelude::*;
use bevy::render::extract_resource::{ExtractResource, ExtractResourcePlugin};
use bevy::render::{Render, RenderApp, RenderSystems};
use bevy::time::TimeSystems;
use std::time::Duration;

/// The time of the shaders, advanced in `First` after Bevy's clocks.
#[derive(Resource, Clone, Default, Debug, ExtractResource)]
#[extract_app(RenderApp)]
pub struct MaterialClock {
    /// Advance with the wall clock while the game is paused (inside the editor).
    pub realtime_when_paused: bool,
    pub elapsed: Duration,
    pub delta: Duration,
}

impl MaterialClock {
    /// `true` when the materials move by themselves this frame.
    pub fn running(&self) -> bool {
        !self.delta.is_zero()
    }
}

pub(crate) fn build(app: &mut App) {
    app.init_resource::<MaterialClock>()
        .add_plugins(ExtractResourcePlugin::<MaterialClock>::default())
        .add_systems(First, tick.after(TimeSystems));
    if let Some(render_app) = app.get_sub_app_mut(RenderApp) {
        // After the extraction (Bevy copies the game's `Time` there) and before
        // the globals buffer and Facet read it.
        render_app.add_systems(Render, apply.in_set(RenderSystems::PrepareAssets));
    }
}

fn tick(mut clock: ResMut<MaterialClock>, game: Res<Time<Virtual>>, real: Res<Time<Real>>) {
    let delta = if !game.is_paused() {
        game.delta()
    } else if clock.realtime_when_paused {
        // A long stall (a breakpoint, a dragged window) is not an animation step.
        real.delta().min(Duration::from_millis(250))
    } else {
        Duration::ZERO
    };
    clock.delta = delta;
    clock.elapsed += delta;
}

/// The render world's `Time` becomes the material clock.
fn apply(clock: Option<Res<MaterialClock>>, mut time: ResMut<Time>) {
    let Some(clock) = clock else { return };
    let mut shader_time = Time::<()>::default();
    shader_time.advance_to(clock.elapsed.saturating_sub(clock.delta));
    shader_time.advance_to(clock.elapsed);
    *time = shader_time;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_clock_systems_have_no_access_conflicts() {
        IntoSystem::into_system(tick).initialize(&mut World::new());
        IntoSystem::into_system(apply).initialize(&mut World::new());
    }

    #[test]
    fn the_clock_runs_in_the_editor_while_the_game_is_paused() {
        let mut world = World::new();
        let mut game = Time::<Virtual>::default();
        game.pause();
        world.insert_resource(game);
        let mut real = Time::<Real>::default();
        let start = real.startup();
        real.update_with_instant(start + Duration::from_millis(10));
        real.update_with_instant(start + Duration::from_millis(26));
        world.insert_resource(real);
        world.insert_resource(MaterialClock::default());
        let mut system = IntoSystem::into_system(tick);
        system.initialize(&mut world);
        // In a game, paused is paused.
        system.run((), &mut world).unwrap();
        assert!(!world.resource::<MaterialClock>().running());
        // In the editor it follows the wall clock.
        world.resource_mut::<MaterialClock>().realtime_when_paused = true;
        system.run((), &mut world).unwrap();
        let clock = world.resource::<MaterialClock>();
        assert_eq!(clock.delta, Duration::from_millis(16));
        assert_eq!(clock.elapsed, Duration::from_millis(16));
    }
}
