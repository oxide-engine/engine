//! People who walk around: from a place to another, with a rest now and then.
//!
//! They only say where they want to go, as a player does with the keys. Their animation finds
//! the steps, and moves them. All of them share a motion set with the ways to walk of several
//! people: the parameter with the name of the [`Walker::style`] chooses one.

use bevy::prelude::*;
use oxide_runtime::animation::prelude::*;
use oxide_runtime::axes::{facing, ground};
use oxide_runtime::gameplay::prelude::*;
use oxide_runtime::physics::{CharacterInput, CharacterState};

#[derive(Component, Reflect, Debug, Clone)]
#[reflect(Component, Default)]
#[require(CharacterInput, Steps)]
pub struct Walker {
    /// The parameter of its animation graph: `relaxed`, `old`, `proud`…
    pub style: String,
    /// Metres per second.
    pub speed: f32,
    /// It stays this near to `center`: metres.
    pub center: Vec3,
    pub radius: f32,
    /// Seconds it rests when it gets somewhere.
    pub rest: f32,
}

impl Default for Walker {
    fn default() -> Self {
        Self { style: String::new(), speed: 0.8, center: Vec3::ZERO, radius: 6.0, rest: 2.5 }
    }
}

/// Where it is going. It is not saved with the level.
#[derive(Component, Default)]
pub struct Steps {
    goal: Option<Vec3>,
    /// Seconds left to rest.
    rest: f32,
    /// Seconds since it was last getting on.
    stuck: f32,
    count: u32,
}

pub fn plugin(app: &mut App) {
    app.add_systems(FixedUpdate, walk.in_set(CharacterControlSystems));
}

/// This near, it is there (metres).
const THERE: f32 = 0.6;
/// Somebody nearer than this is not walked into (metres).
const ROOM: f32 = 1.1;

/// A number between 0 and 1 that looks like chance: the same for the same walk.
fn chance(entity: Entity, count: u32, which: u32) -> f32 {
    let mixed = (entity.index_u32().wrapping_mul(0x9E37_79B9) ^ count.wrapping_mul(0x85EB_CA6B) ^ which.wrapping_mul(0xC2B2_AE35)).wrapping_mul(0x27D4_EB2F);
    ((mixed ^ (mixed >> 15)) % 10_000) as f32 / 10_000.0
}

#[allow(clippy::type_complexity)]
fn walk(
    time: Res<Time>,
    mut walkers: Query<(Entity, &Walker, &mut Steps, &mut CharacterInput, &mut Transform, &mut Animator)>,
    others: Query<(Entity, &GlobalTransform), With<CharacterState>>,
) {
    let dt = time.delta_secs();
    for (entity, walker, mut steps, mut input, mut transform, mut animator) in &mut walkers {
        // The graph starts with this one on, for who is seen while the level is edited.
        animator.set_bool("relaxed", false);
        animator.set_bool(if walker.style.is_empty() { "relaxed" } else { &walker.style }, true);
        let here = transform.translation;
        steps.rest -= dt;
        let goal = match steps.goal {
            Some(goal) => goal,
            None if steps.rest > 0.0 => {
                input.velocity = Vec3::ZERO;
                continue;
            }
            None => {
                steps.count += 1;
                let angle = chance(entity, steps.count, 1) * std::f32::consts::TAU;
                let far = chance(entity, steps.count, 2).sqrt() * walker.radius;
                let goal = walker.center + Vec3::new(angle.cos(), angle.sin(), 0.0) * far;
                (steps.goal, steps.stuck) = (Some(goal), 0.0);
                goal
            }
        };
        let way = Vec3::from((ground(goal - here), 0.0));
        let ahead = way.normalize_or_zero();
        // Somebody in front: it goes somewhere else.
        let blocked = others.iter().any(|(other, at)| {
            let to = Vec3::from((ground(at.translation() - here), 0.0));
            other != entity && to.length() < ROOM && to.normalize_or_zero().dot(ahead) > 0.5
        });
        steps.stuck = if blocked { steps.stuck + dt * 4.0 } else { steps.stuck + dt };
        if way.length() < THERE || steps.stuck > 20.0 || (blocked && steps.stuck > 2.0) {
            steps.goal = None;
            // Not every time: who takes a walk goes on, more often than not.
            steps.rest = if chance(entity, steps.count, 3) < 0.5 { walker.rest } else { 0.0 };
            continue;
        }
        input.velocity = ahead * walker.speed;
        // Its animation turns it: this only keeps it on the way.
        let own = 1.0 - input.root_motion.turns.clamp(0.0, 1.0);
        transform.rotation = transform.rotation.slerp(facing(ahead), 1.0 - (-8.0 * own * dt).exp());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systems_have_no_access_conflicts() {
        IntoSystem::into_system(walk).initialize(&mut World::new());
    }

    #[test]
    fn chance_is_spread() {
        let sum: f32 = (0..1000).map(|count| chance(Entity::PLACEHOLDER, count, 1)).sum();
        assert!((400.0..600.0).contains(&sum), "{sum}");
    }
}
