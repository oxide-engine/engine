//! {{title}}: made from the Live template of OxideEngine (`docs/live.md`).
//!
//! The project opens on `Content/levels/night_away.scn.ron`, an EDM level
//! whose effects follow the structure of its track (build-ups, drops,
//! breaks) through the Tarsia patch `Content/live/edm.ox`. The other levels
//! are a small club (`club`, `club_2`), a virtual stage with moving heads,
//! lasers and DMX (`stage`), a second EDM level (`prologue`) and a Gaussian
//! splat garden (`garden`): open them from the Content Browser. See
//! `README.md`.
//!
//! The scene is plain data (shapes, lights, particles, fog); what moves it
//! are the Tarsia patches in `Content/live/`: bands and hits of the music,
//! the musical clock, the track's sections and, if a controller is
//! connected, a learnt knob.
//!
//! - A level with its own music (`LevelMusic`, the EDM levels) starts it at
//!   Play: tempo, bars and sections come from the track's analysis.
//! - The other levels play the test track (`Content/audio/live_demo_track.wav`,
//!   120 BPM) on the Music bus through the game's [`MusicPlayer`]: outside
//!   the editor at start, in the editor when Play starts.
//! - Keys: Space taps the tempo, Enter switches the `Club` patch on and off,
//!   1 and 2 queue the track that plays again on the next bar or crossfade
//!   to it.
//!
//! Run it with hot-restart, outside the editor: `oxide-dev run .`.

use bevy::prelude::*;
use oxide_runtime::audio::{MusicClock, MusicPlayer};
use oxide_runtime::live::LivePatches;
use oxide_runtime::renderer::settings::RenderSettings;
use oxide_runtime::renderer::vfx::ParticleEffect;
use oxide_runtime::axes::UP;
use oxide_runtime::{BaseColor, EditorState, OxidePlugins, Shape};
use oxide_runtime::audio::music::{LevelMusic, MusicPlay, Quantize};

/// The test track and its tempo.
const TRACK: &str = "audio/live_demo_track.wav";
const TRACK_BPM: f64 = 120.0;
/// Bars of the spectrum behind the stage (one per band of the analysis).
const BANDS: usize = 16;

fn main() {
    App::new()
        .add_plugins(OxidePlugins::new("{{title}}"))
        .insert_resource(ClearColor(Color::srgb(0.01, 0.01, 0.015)))
        .insert_resource(GlobalAmbientLight { brightness: 40.0, ..default() })
        .add_systems(Startup, spawn_stage)
        .add_systems(Update, (start_music, keys))
        .run();
}

/// Music while the game runs: at start outside the editor, at Play inside it
/// (the music player stops it at Stop). A level with its own music starts
/// that one (`LevelMusic`).
fn start_music(
    mut music: ResMut<MusicPlayer>,
    editor: Option<Res<EditorState>>,
    level_music: Query<(), With<LevelMusic>>,
    mut was_running: Local<bool>,
) {
    let running = editor.is_none_or(|editor| editor.playing);
    if running && !*was_running && level_music.is_empty() {
        music.play(MusicPlay { path: TRACK.into(), fade: 0.5, bpm: Some(TRACK_BPM), looping: true, ..default() });
    }
    *was_running = running;
}

/// The track that plays (the test track has its tempo given).
fn current_track(music: &MusicPlayer) -> (String, Option<f64>) {
    match music.current_path() {
        Some(path) if path != TRACK => (path.to_owned(), None),
        _ => (TRACK.to_owned(), Some(TRACK_BPM)),
    }
}

fn keys(
    input: Res<ButtonInput<KeyCode>>,
    time: Res<Time<Real>>,
    mut clock: ResMut<MusicClock>,
    mut music: ResMut<MusicPlayer>,
    mut patches: ResMut<LivePatches>,
) {
    if input.just_pressed(KeyCode::Space) {
        clock.tap(time.elapsed_secs_f64());
    }
    if input.just_pressed(KeyCode::Enter) {
        if !patches.disabled.remove("Club") {
            patches.disabled.insert("Club".into());
        }
    }
    if input.just_pressed(KeyCode::Digit1) {
        let (track, bpm) = current_track(&music);
        music.queue(track, Quantize::NextBar, bpm);
    }
    if input.just_pressed(KeyCode::Digit2) {
        let (track, bpm) = current_track(&music);
        music.crossfade(track, 2.0, bpm);
    }
}

fn spawn_stage(mut commands: Commands) {
    // Scene-wide rendering: bloom for the emissive core, height fog so the
    // lights draw beams. The patch drives the fog density.
    let mut settings = RenderSettings::default();
    // Saturated lights on a dark stage: the neutral curve keeps their hues.
    settings.tonemapping = bevy::core_pipeline::tonemapping::Tonemapping::TonyMcMapface;
    // Without global illumination the occlusion is the screen-space one, which turns
    // multisampling off: the stage stays as it was.
    settings.ambient_occlusion.enabled = false;
    settings.bloom.enabled = true;
    settings.bloom.intensity = 0.25;
    settings.height_fog.enabled = true;
    settings.height_fog.density = 0.03;
    settings.height_fog.base_height = 0.0;
    settings.height_fog.falloff = 0.25;
    settings.height_fog.color = Color::srgb(0.6, 0.65, 0.8);
    settings.height_fog.ambient_intensity = 0.0;
    commands.spawn((Name::new("Render Settings"), settings, Transform::default()));

    commands.spawn((
        Name::new("Camera"),
        Camera3d::default(),
        Transform::from_xyz(-11.0, 0.0, 3.2).looking_at(Vec3::new(0.0, 0.0, 1.6), UP),
    ));

    commands.spawn((
        Name::new("Floor"),
        Shape::Plane { size: Vec2::splat(40.0) },
        BaseColor(Color::srgb(0.08, 0.08, 0.09)),
        Transform::default(),
    ));

    // The core: scale and emissive colour follow the kick and the clock.
    commands.spawn((
        Name::new("Core"),
        Shape::Sphere { radius: 1.0 },
        BaseColor(Color::srgb(0.05, 0.05, 0.05)),
        Transform::from_xyz(0.0, 0.0, 1.8),
    ));

    // Satellites turning once every four bars (the patch drives `Orbit`).
    commands
        .spawn((Name::new("Orbit"), Transform::from_xyz(0.0, 0.0, 1.8), Visibility::default()))
        .with_children(|orbit| {
            for i in 0..8 {
                let angle = i as f32 / 8.0 * std::f32::consts::TAU;
                let hue = i as f32 / 8.0 * 360.0;
                orbit.spawn((
                    Name::new(format!("Satellite {i}")),
                    Shape::Sphere { radius: 0.22 },
                    BaseColor(Color::hsl(hue, 0.7, 0.55)),
                    Transform::from_xyz(-angle.sin() * 3.2, angle.cos() * 3.2, (angle * 2.0).sin() * 0.4),
                ));
            }
        });

    // The spectrum: one bar per band, their height follows the analysis.
    for i in 0..BANDS {
        let x = (i as f32 - (BANDS as f32 - 1.0) * 0.5) * 0.75;
        let hue = 200.0 + i as f32 / BANDS as f32 * 140.0;
        commands.spawn((
            Name::new(format!("Band {i}")),
            Shape::Cuboid { size: Vec3::new(0.5, 0.5, 1.0) },
            BaseColor(Color::hsl(hue % 360.0, 0.8, 0.5)),
            Transform::from_xyz(6.0, x, 0.5),
        ));
    }

    // Lights: one pulses with the kick, one washes the stage with colour.
    commands.spawn((
        Name::new("Kick Light"),
        PointLight { color: Color::srgb(1.0, 0.55, 0.25), intensity: 200_000.0, range: 25.0, shadow_maps_enabled: true, ..default() },
        Transform::from_xyz(-1.5, 0.0, 5.0),
    ));
    commands.spawn((
        Name::new("Wash"),
        SpotLight {
            color: Color::srgb(0.3, 0.5, 1.0),
            intensity: 400_000.0,
            range: 40.0,
            outer_angle: 0.6,
            inner_angle: 0.35,
            shadow_maps_enabled: true,
            ..default()
        },
        Transform::from_xyz(-6.0, -6.0, 8.0).looking_at(Vec3::new(0.0, 0.0, 1.0), UP),
    ));

    // Sparks from the floor under the core: the patch opens them on the hits.
    commands.spawn((
        Name::new("Sparks"),
        ParticleEffect { effect: "effects/sparks.oxfx".into(), ..default() },
        Transform::from_xyz(0.0, 0.0, 0.05),
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn music_systems_have_valid_access() {
        IntoSystem::into_system(start_music).initialize(&mut World::new());
        IntoSystem::into_system(keys).initialize(&mut World::new());
    }
}
