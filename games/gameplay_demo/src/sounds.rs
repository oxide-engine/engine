//! I suoni della demo (`oxide_runtime::audio`):
//!
//! - la musica: un `AudioEmitter` non spaziale sul bus Music, in loop;
//! - i passi del giocatore: colpi singoli spaziali sul bus Footsteps (figlio di
//!   SFX, definito in `Content/audio/main.oxmixer`), uno ogni tanti metri
//!   percorsi a terra, con un pitch che varia un po';
//! - le monete e i colpi subiti: colpi singoli spaziali dove succedono;
//! - il cacciatore: un ronzio spaziale in loop sul suo corpo (col doppler si
//!   sente passare) e un allarme quando avvista il giocatore.
//!
//! I suoni li genera `cargo run -p oxide_audio --example gen_sounds`.

use bevy::prelude::*;
use oxide_runtime::audio::prelude::*;
use oxide_runtime::gameplay::prelude::*;
use oxide_runtime::physics::CharacterState;

use crate::game::{Coin, GameSet, Player};
use crate::hunter::Hunter;

pub const MUSIC: &str = "audio/music.wav";
pub const STEP: &str = "audio/step.wav";
pub const COIN: &str = "audio/coin.wav";
pub const HURT: &str = "audio/hurt.wav";
pub const ALARM: &str = "audio/alarm.wav";
pub const HUM: &str = "audio/hum.wav";

/// Metri a terra fra due passi.
const STRIDE: f32 = 1.4;

pub fn plugin(app: &mut App) {
    app.add_systems(Startup, (spawn_music, load_clips))
        .add_systems(Update, (footsteps, coin_sounds, hurt_sounds, hunter_alarm).in_set(GameSet::Present));
}

/// Le clip dei colpi singoli, caricate una volta.
#[derive(Resource)]
struct Clips {
    step: Handle<AudioClip>,
    coin: Handle<AudioClip>,
    hurt: Handle<AudioClip>,
    alarm: Handle<AudioClip>,
}

fn load_clips(mut commands: Commands, server: Res<AssetServer>) {
    commands.insert_resource(Clips { step: server.load(STEP), coin: server.load(COIN), hurt: server.load(HURT), alarm: server.load(ALARM) });
}

fn spawn_music(mut commands: Commands) {
    commands.spawn((Name::new("Music"), Transform::default(), AudioEmitter { volume_db: -4.0, ..AudioEmitter::music(MUSIC) }));
}

/// Il ronzio del cacciatore: va aggiunto al suo bundle.
pub fn hunter_hum() -> AudioEmitter {
    AudioEmitter { looping: true, min_distance: 1.5, max_distance: 14.0, falloff: Falloff::Steep, volume_db: -6.0, ..AudioEmitter::new(HUM) }
}

fn footsteps(
    clips: Res<Clips>,
    mut sounds: MessageWriter<PlaySound>,
    players: Query<(&Transform, &CharacterState), With<Player>>,
    mut walked: Local<f32>,
    mut last: Local<Option<Vec3>>,
    mut left: Local<bool>,
) {
    let Ok((transform, state)) = players.single() else { return };
    let position = transform.translation;
    let step = last.map_or(0.0, |previous| (position - previous).with_y(0.0).length());
    *last = Some(position);
    // Un teletrasporto (rinascita, caricamento) non è un passo.
    if !state.grounded || step > 1.0 {
        return;
    }
    *walked += step;
    if *walked >= STRIDE {
        *walked = 0.0;
        *left = !*left;
        let pitch = if *left { 0.94 } else { 1.06 };
        sounds.write(PlaySound::new(clips.step.clone(), "Footsteps").at(position - Vec3::Y * 0.8).pitch(pitch));
    }
}

fn coin_sounds(clips: Res<Clips>, mut sounds: MessageWriter<PlaySound>, coins: Query<(&Coin, &Transform), Changed<Coin>>) {
    for (coin, transform) in &coins {
        if coin.collected {
            sounds.write(PlaySound::new(clips.coin.clone(), "SFX").at(transform.translation));
        }
    }
}

fn hurt_sounds(
    clips: Res<Clips>,
    mut sounds: MessageWriter<PlaySound>,
    mut flow: MessageReader<GameFlow>,
    players: Query<&Transform, With<Player>>,
) {
    for message in flow.read() {
        if matches!(message, GameFlow::PlayerDied) {
            let at = players.single().map(|t| t.translation).unwrap_or_default();
            sounds.write(PlaySound::new(clips.hurt.clone(), "SFX").at(at));
        }
    }
}

fn hunter_alarm(
    clips: Res<Clips>,
    mut sounds: MessageWriter<PlaySound>,
    hunters: Query<(Entity, &Transform, &Blackboard), With<Hunter>>,
    mut seen: Local<bevy::platform::collections::HashMap<Entity, bool>>,
) {
    for (entity, transform, blackboard) in &hunters {
        let visible = blackboard.flag("player_visible");
        let before = seen.insert(entity, visible).unwrap_or(false);
        if visible && !before {
            sounds.write(PlaySound::new(clips.alarm.clone(), "SFX").at(transform.translation).volume_db(-3.0));
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn mixer_file_is_valid() {
        let config = oxide_runtime::audio::mixer::from_ron(include_str!("../Content/audio/main.oxmixer")).unwrap();
        let footsteps = config.bus("Footsteps").expect("bus dei passi");
        assert_eq!(footsteps.parent.as_deref(), Some("SFX"));
        assert_eq!(config.bus("SFX").unwrap().effects.len(), 1);
        assert_eq!(config.buses.len(), 6);
    }
}
