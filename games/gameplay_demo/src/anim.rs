//! Il giocatore animato (`oxide_runtime::animation`): il manichino della
//! Universal Animation Library (Quaternius, CC0) con la macchina a stati
//! `Content/characters/mannequin/player.oxanim`.
//!
//! - camminata, corsa e sprint da un blend space guidato dalla velocità vera
//!   del character controller (oltre lo sprint il passo accelera con `rate`);
//! - salto in tre fasi (stacco, volo, atterraggio) da `grounded` e dallo
//!   stacco chiesto al controller;
//! - colpo subito (layer additivo), morte e rinascita, saluto quando vince;
//! - testa e collo che seguono la minaccia più vicina (look-at);
//! - piedi appoggiati su rampa e gradino (`FootIk`, ossa del manichino);
//! - i passi (eventi delle clip) li suona `sounds.rs`.

use bevy::prelude::*;
use oxide_runtime::animation::prelude::*;
use oxide_runtime::gameplay::prelude::*;
use oxide_runtime::instances::AssetInstance;
use oxide_runtime::physics::{CharacterInput, CharacterState};

use crate::game::{Enemy, GameSet, Player};
use crate::hunter::Hunter;

pub const GRAPH: &str = "characters/mannequin/player.oxanim";
pub const MODEL: &str = "characters/mannequin/Mannequin.glb";
/// Il manichino è alto 1,8 m, la capsula 1 m.
pub const MODEL_SCALE: f32 = 0.6;
/// Velocità del root motion dello sprint alla scala del modello.
const SPRINT: f32 = 8.25 * MODEL_SCALE;
/// Distanza oltre la quale il giocatore non guarda più le minacce.
const LOOK_DISTANCE: f32 = 7.0;

pub fn plugin(app: &mut App) {
    app.add_systems(Update, (drive_animation, look_at_threats).in_set(GameSet::Present));
}

/// Componenti del giocatore animato: macchina a stati, look-at e piedi sul suolo.
pub fn player_animation() -> impl Bundle {
    (
        Animator::new(GRAPH),
        LookAt {
            enabled: false,
            bones: vec![("spine_03".into(), 0.2), ("neck_01".into(), 0.3), ("Head".into(), 0.5)],
            target_offset: Vec3::Y * 0.2,
            max_angle: 75.0,
            ..default()
        },
        // Le ossa di default sono quelle del manichino; le misure sono in
        // metri del mondo (il modello è in scala 0,6).
        FootIk { max_pelvis_drop: 0.3, ..default() },
    )
}

/// Il modello, figlio della capsula: piedi alla base della capsula, girato
/// verso -Z (il glTF guarda +Z).
pub fn player_model() -> impl Bundle {
    (
        Name::new("Player Model"),
        AssetInstance { path: MODEL.into() },
        Transform::from_xyz(0.0, -0.5, 0.0).with_rotation(Quat::from_rotation_y(std::f32::consts::PI)).with_scale(Vec3::splat(MODEL_SCALE)),
        Visibility::default(),
    )
}

fn drive_animation(
    matches: Res<MatchState>,
    game: Res<State<GameState>>,
    mut flow: MessageReader<GameFlow>,
    mut players: Query<(&CharacterState, &CharacterInput, &mut Animator), With<Player>>,
    mut jumping: Local<bool>,
) {
    let died = flow.read().any(|m| matches!(m, GameFlow::PlayerDied));
    for (state, input, mut animator) in &mut players {
        let speed = Vec2::new(state.velocity.x, state.velocity.z).length();
        animator.set_float("speed", speed);
        animator.set_float("rate", (speed / SPRINT).max(1.0));
        animator.set_bool("grounded", state.grounded);
        // Lo stacco chiesto al controller (una volta per salto).
        let jump = input.jump_speed > 0.0;
        if jump && !*jumping {
            animator.trigger("jump");
        }
        *jumping = jump;
        if died {
            animator.trigger("hit");
        }
        animator.set_bool("dead", matches.respawn_in.is_some());
        let cheer = matches!(game.get(), GameState::MainMenu) || matches.result == Some(MatchResult::Won);
        animator.set_bool("cheer", cheer);
    }
}

/// La testa segue la guardia o il cacciatore più vicini, se sono vicini.
fn look_at_threats(
    mut players: Query<(&Transform, &mut LookAt), With<Player>>,
    threats: Query<(Entity, &Transform), (Or<(With<Enemy>, With<Hunter>)>, Without<Player>)>,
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
