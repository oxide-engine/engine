//! The shades: where they come from, what they feel, and what their touch does.
//!
//! What they *want* is a Tarsia script, `Content/scripts/shade.ox`: change it while the game
//! plays and save it, and they change their mind. Rust tells the script what a shade feels.

use bevy::prelude::*;
use bevy::time::common_conditions::on_timer;
use oxide_runtime::actors::Actor;
use oxide_runtime::axes::{ground, over_ground};
use oxide_runtime::gameplay::prelude::*;
use oxide_runtime::tarsia_lang::bevy_runtime::{TarsiaRuntime, TarsiaSchedule};
use oxide_runtime::tarsia_lang::vm::Value;
use std::time::Duration;

use crate::dice;
use crate::fire::{Fire, in_the_light};
use crate::health::{Downed, Health};
use crate::night::Camp;

const SHADE: &str = "characters/shade.oxactor";
/// Where the trees are thick (m from the campfire).
const FROM: f32 = 27.0;
const MOST: usize = 14;

#[derive(Component, Reflect, Clone, Debug, PartialEq)]
#[reflect(Component, Default)]
pub struct Shade {
    /// How far it reaches (m).
    pub reach: f32,
    /// What its touch takes, in a second.
    pub harm: f32,
}

impl Default for Shade {
    fn default() -> Self {
        Self { reach: 1.4, harm: 18.0 }
    }
}

/// How often a touch is felt (s).
const TOUCH: f32 = 0.25;

pub fn plugin(app: &mut App) {
    app.share::<Shade>()
        .add_observer(go_with_the_night)
        .add_systems(FixedUpdate, come_out.in_set(GameplaySystems).run_if(on_timer(Duration::from_secs(2))))
        .add_systems(FixedUpdate, feel.in_set(GameplaySystems).before(TarsiaSchedule::StepScripts))
        .add_systems(FixedUpdate, touch.in_set(GameplaySystems).run_if(on_timer(Duration::from_secs_f32(TOUCH))))
        .add_systems(Update, float.run_if(game_running));
}

/// More of them every night, with every player, and as the night goes on.
fn wanted(night: u32, players: usize, passed: f32) -> usize {
    let most = (1 + night as usize + players).min(MOST);
    // A moment to look around, then one after the other.
    let grown = ((passed - 12.0) / 90.0).clamp(0.0, 1.0);
    if passed < 12.0 { 0 } else { (most as f32 * (0.3 + 0.7 * grown)).ceil() as usize }
}

fn come_out(
    camp: Res<Camp>,
    night: Res<MatchState>,
    step: Res<Step>,
    shades: Query<(), With<Shade>>,
    players: Query<(), With<PlayerState>>,
    mut commands: Commands,
) {
    if shades.iter().count() >= wanted(camp.night, players.iter().count(), night.elapsed_secs) {
        return;
    }
    let angle = dice(step.0) as f32 % std::f32::consts::TAU;
    let at = over_ground(Vec2::from_angle(angle) * FROM, 1.0);
    commands.spawn((Actor::new(SHADE), Transform::from_translation(at), MatchScoped));
}

/// What the script of each shade knows of the world.
fn feel(mut scripts: ResMut<TarsiaRuntime>, shades: Query<(Entity, &GlobalTransform), With<Shade>>, fires: Query<(&Fire, &GlobalTransform)>) {
    for (shade, place) in &shades {
        let Some(script) = scripts.instances.get_mut(&shade) else { continue };
        let here = place.translation();
        let bright = in_the_light(here, &fires);
        script.fields.insert("in_the_light".into(), Value::Bool(bright));
        if bright {
            // Straight away from the nearest fire.
            let nearest = fires.iter().map(|(_, at)| at.translation()).min_by(|a, b| a.distance(here).total_cmp(&b.distance(here))).unwrap_or_default();
            let away = ground(here - nearest).normalize_or(Vec2::X) * 9.0;
            script.fields.insert("dark".into(), Value::Vec3((here + over_ground(away, 0.0)).to_array()));
        }
    }
}

fn touch(shades: Query<(&Shade, &GlobalTransform)>, fires: Query<(&Fire, &GlobalTransform)>, mut players: Query<(&mut Health, &GlobalTransform), Without<Downed>>) {
    for (mut health, place) in &mut players {
        let place = place.translation();
        let harm: f32 = shades
            .iter()
            .filter(|(shade, at)| at.translation().distance(place) < shade.reach && !in_the_light(at.translation(), &fires))
            .map(|(shade, _)| shade.harm * TOUCH)
            .sum();
        if harm > 0.0 && health.left > 0.0 {
            health.left = (health.left - harm).max(0.0);
        }
    }
}

/// At dawn they are gone.
fn go_with_the_night(_: On<MatchEnded>, shades: Query<Entity, With<Shade>>, mut commands: Commands) {
    for shade in &shades {
        commands.entity(shade).despawn();
    }
}

/// They do not walk.
fn float(time: Res<Time>, shades: Query<(Entity, &Children), With<Shade>>, mut parts: Query<(&Name, &mut Transform), Without<Shade>>) {
    for (shade, children) in &shades {
        for part in children.iter() {
            if let Ok((name, mut place)) = parts.get_mut(part)
                && name.as_str() == "Model"
            {
                let now = time.elapsed_secs() * 1.7 + shade.index_u32() as f32;
                place.translation.z = -0.95 + 0.12 * now.sin();
                place.rotation = Quat::from_rotation_y(0.08 + 0.05 * (now * 0.7).sin());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shades_grow_in_number() {
        assert_eq!(wanted(1, 1, 5.0), 0, "nobody comes at once");
        assert!(wanted(1, 1, 30.0) >= 1);
        assert!(wanted(1, 1, 200.0) > wanted(1, 1, 15.0));
        assert!(wanted(3, 4, 200.0) > wanted(1, 1, 200.0));
        assert_eq!(wanted(100, 8, 200.0), MOST);
    }
}
