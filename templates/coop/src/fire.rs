//! What burns: the campfire and the torches.

use bevy::prelude::*;
use bevy::time::common_conditions::on_timer;
use oxide_runtime::gameplay::prelude::*;
use oxide_runtime::renderer::vfx::ParticleEffect;
use std::time::Duration;

/// How long a log burns (s).
pub const LOG_SECS: f32 = 18.0;

/// A fire. The Actors `props/campfire.oxactor` and `props/torch.oxactor` have one.
#[derive(Component, Reflect, Clone, Debug, PartialEq)]
#[reflect(Component, Default)]
pub struct Fire {
    /// How long it still burns (s).
    pub wood: f32,
    /// How much wood it takes (s).
    pub most: f32,
    /// How far its light keeps the shades with all that wood (m).
    pub reach: f32,
    /// The night is lost when this one goes out.
    pub campfire: bool,
}

impl Default for Fire {
    fn default() -> Self {
        Self { wood: 60.0, most: 120.0, reach: 8.0, campfire: false }
    }
}

impl Fire {
    /// 0 out, 1 with all the wood it takes.
    pub fn strength(&self) -> f32 {
        (self.wood / self.most.max(1.0)).clamp(0.0, 1.0)
    }

    /// How far its light keeps the shades now (m).
    pub fn light(&self) -> f32 {
        if self.wood <= 0.0 { 0.0 } else { self.reach * (0.4 + 0.6 * self.strength()) }
    }

    pub fn feed(&mut self, logs: u32) {
        self.wood = (self.wood.max(0.0) + logs as f32 * LOG_SECS).min(self.most);
    }
}

pub fn plugin(app: &mut App) {
    // The other players see how each fire burns.
    app.share::<Fire>()
        .add_observer(light_the_campfire)
        // Once a second and not at every step: what is shared travels when it changes.
        .add_systems(FixedUpdate, burn.in_set(GameplaySystems).run_if(on_timer(Duration::from_secs(1))))
        .add_systems(Update, glow.run_if(game_running));
}

/// Whether a place is in the light of a fire.
pub fn in_the_light<'a>(place: Vec3, fires: impl IntoIterator<Item = (&'a Fire, &'a GlobalTransform)>) -> bool {
    fires.into_iter().any(|(fire, at)| at.translation().distance(place) < fire.light())
}

fn light_the_campfire(_: On<MatchStarted>, mut fires: Query<&mut Fire>) {
    for mut fire in fires.iter_mut().filter(|fire| fire.campfire) {
        fire.wood = fire.most * 0.6;
    }
}

fn burn(mut fires: Query<&mut Fire>, players: Query<(), With<PlayerState>>, mut flow: MessageWriter<GameFlow>) {
    // More hands bring more wood: with more players the campfire is hungrier.
    let hunger = 1.0 + 0.3 * players.iter().count().saturating_sub(1) as f32;
    for mut fire in fires.iter_mut().filter(|fire| fire.wood > 0.0) {
        fire.wood = (fire.wood - if fire.campfire { hunger } else { 1.0 }).max(0.0);
        if fire.wood == 0.0 && fire.campfire {
            flow.write(GameFlow::End { result: MatchResult::Lost, reason: "the fire went out".into() });
        }
    }
}

/// The parts of the Actor follow the fire: the light, the flames, the smoke.
fn glow(
    time: Res<Time>,
    fires: Query<(Entity, &Fire)>,
    children: Query<&Children>,
    mut parts: Query<(&Name, &mut Transform, Option<&mut PointLight>, Option<&mut ParticleEffect>)>,
) {
    for (index, (entity, fire)) in fires.iter().enumerate() {
        let strength = fire.strength();
        let burning = fire.wood > 0.0;
        let now = time.elapsed_secs() * 7.0 + index as f32 * 11.0;
        let flicker = 0.9 + 0.06 * now.sin() + 0.04 * (now * 2.7).sin();
        for part in children.iter_descendants(entity) {
            let Ok((name, mut place, light, effect)) = parts.get_mut(part) else { continue };
            if let Some(mut light) = light {
                let full = if fire.campfire { 480_000.0 } else { 130_000.0 };
                light.intensity = if burning { full * (0.25 + 0.75 * strength) * flicker } else { 0.0 };
                light.range = (fire.light() * 3.0).max(1.0);
            }
            if let Some(mut effect) = effect
                && effect.playing != burning
            {
                effect.playing = burning;
            }
            if name.as_str() == "Flames" {
                let size = Vec3::splat(0.5 + 0.8 * strength);
                if place.scale != size {
                    place.scale = size;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fire_takes_only_so_much_wood() {
        let mut fire = Fire { wood: 0.0, most: 60.0, reach: 10.0, campfire: true };
        assert_eq!(fire.light(), 0.0, "a dead fire scares nobody");
        fire.feed(2);
        assert_eq!(fire.wood, 2.0 * LOG_SECS);
        let little = fire.light();
        fire.feed(100);
        assert_eq!(fire.wood, 60.0);
        assert!(fire.light() > little);
        assert_eq!(fire.light(), 10.0);
    }
}
