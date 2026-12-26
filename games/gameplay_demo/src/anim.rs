//! The animated player (`oxide_runtime::animation`): the mannequin of the
//! Universal Animation Library (Quaternius, CC0) with the state machine
//! `Content/characters/mannequin/player.oxanim`.
//!
//! - walk, run and sprint from a blend space driven by the real speed
//!   of the character controller (beyond sprint the stride speeds up with `rate`);
//! - jump in three phases (take-off, flight, landing) from `grounded` and from the
//!   take-off asked of the controller;
//! - hit taken (additive layer), death and respawn, wave when winning;
//! - head and neck that follow the nearest threat (look-at);
//! - feet resting on ramp and step (`FootIk`, mannequin bones);
//! - the footsteps (clip events) are played by `sounds.rs`.

use bevy::ecs::entity::EntityHashMap;
use bevy::prelude::*;
use oxide_runtime::animation::prelude::*;
use oxide_runtime::gameplay::prelude::*;
use oxide_runtime::instances::AssetInstance;
use oxide_runtime::physics::CharacterState;
use oxide_runtime::axes::{UP, ground};

use crate::game::{Enemy, GameSet, Hero};
use crate::hunter::Hunter;

pub const GRAPH: &str = "characters/mannequin/player.oxanim";
pub const MODEL: &str = "characters/mannequin/Mannequin.glb";
/// The mannequin is 1.8 m tall, the capsule 1 m.
pub const MODEL_SCALE: f32 = 0.6;
/// Root motion speed of the sprint at the model's scale.
const SPRINT: f32 = 8.25 * MODEL_SCALE;
/// Distance beyond which the player no longer looks at threats.
const LOOK_DISTANCE: f32 = 7.0;

pub fn plugin(app: &mut App) {
    app.add_systems(Update, (drive_animation, look_at_threats).in_set(GameSet::Present));
}

/// Components of the animated player: state machine, look-at and feet on the ground.
pub fn player_animation() -> impl Bundle {
    (
        Animator::new(GRAPH),
        LookAt {
            enabled: false,
            bones: vec![("spine_03".into(), 0.2), ("neck_01".into(), 0.3), ("Head".into(), 0.5)],
            target_offset: UP * 0.2,
            max_angle: 75.0,
            ..default()
        },
        // The default bones are those of the mannequin; the measures are in
        // world metres (the model is at scale 0.6).
        FootIk { max_pelvis_drop: 0.3, ..default() },
    )
}

/// The model, child of the capsule: its feet at the bottom of the capsule.
/// Like the capsule, it faces +X.
pub fn player_model() -> impl Bundle {
    (
        Name::new("Player Model"),
        AssetInstance { path: MODEL.into() },
        Transform::from_xyz(0.0, 0.0, -0.5).with_scale(Vec3::splat(MODEL_SCALE)),
        Visibility::default(),
    )
}

fn drive_animation(
    matches: Res<MatchState>,
    game: Res<State<GameState>>,
    players: Query<&PlayerState>,
    mut heroes: Query<(Entity, &CharacterState, &mut Animator, Option<&ControlledBy>), With<Hero>>,
    // Who was in the air, and who was down, in the last frame.
    mut before: Local<EntityHashMap<(bool, bool)>>,
) {
    before.retain(|hero, _| heroes.contains(*hero));
    for (entity, state, mut animator, controlled) in &mut heroes {
        let dead = controlled.and_then(|controlled| players.get(controlled.0).ok()).is_some_and(|player| player.respawn_in.is_some());
        let rising = !state.grounded && state.velocity.z > 0.5;
        let (rose, was_dead) = before.insert(entity, (rising, dead)).unwrap_or_default();
        let speed = ground(state.velocity).length();
        animator.set_float("speed", speed);
        animator.set_float("rate", (speed / SPRINT).max(1.0));
        animator.set_bool("grounded", state.grounded);
        // From how it moves, not from the keys: the heroes of the others jump too.
        if rising && !rose {
            animator.trigger("jump");
        }
        if dead && !was_dead {
            animator.trigger("hit");
        }
        animator.set_bool("dead", dead);
        let cheer = matches!(game.get(), GameState::MainMenu) || matches.result == Some(MatchResult::Won);
        animator.set_bool("cheer", cheer);
    }
}

/// The head follows the nearest guard or hunter, if they are close.
fn look_at_threats(
    mut players: Query<(&Transform, &mut LookAt), With<Hero>>,
    threats: Query<(Entity, &Transform), (Or<(With<Enemy>, With<Hunter>)>, Without<Hero>)>,
) {
    for (transform, mut look) in &mut players {
        let nearest = threats
            .iter()
            .map(|(e, t)| (e, t.translation.distance(transform.translation)))
            .filter(|(_, d)| *d < LOOK_DISTANCE)
            .min_by(|a, b| a.1.total_cmp(&b.1));
        let target = nearest.map(|(e, _)| e);
        if look.target != target || look.enabled != target.is_some() {
            look.target = target;
            look.enabled = target.is_some();
        }
    }
}
