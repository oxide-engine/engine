//! Live Demo: a small club that follows the music (`docs/live.md`).
//!
//! The scene is plain data (shapes, lights, particles, fog); what moves it is
//! the Tarsia patch `Content/live/club.ox`: bands and hits of the music, the
//! musical clock and, if a controller is connected, a learnt knob, bound to
//! scale, emissive colour, light intensity, particles and fog.
//!
//! - The track (`Content/audio/live_demo_track.wav`, 120 BPM, synthesised
//!   by `cargo run -p oxide_audio --example gen_live_track`) plays on the
//!   Music bus through the game's [`MusicPlayer`]: outside the editor at
//!   start, in the editor when Play starts.
//! - The clock follows the track (its tempo is given), so `clock.*` in the
//!   patch stays on the beat.
//! - Keys: Space taps the tempo, Enter switches the patch on and off, 1 and
//!   2 queue the track again on the next bar or crossfade to it.
//!
//! Development with hot-restart: `oxide-dev run games/live_demo`.

use bevy::prelude::*;
use oxide_runtime::audio::{MusicClock, MusicPlayer};
use oxide_runtime::live::LivePatches;
use oxide_runtime::renderer::settings::RenderSettings;
use oxide_runtime::renderer::vfx::{EffectDef, EmitterShape, ParticleEffect};
use oxide_runtime::{BaseColor, EditorState, OxidePlugins, Shape};
use oxide_runtime::audio::music::{MusicPlay, Quantize};

/// The test track and its tempo.
const TRACK: &str = "audio/live_demo_track.wav";
const TRACK_BPM: f64 = 120.0;
/// Bars of the spectrum behind the stage (one per band of the analysis).
const BANDS: usize = 16;

fn main() {
    App::new()
        .add_plugins(OxidePlugins::new("Live Demo"))
        .insert_resource(ClearColor(Color::srgb(0.01, 0.01, 0.015)))
        .insert_resource(GlobalAmbientLight { brightness: 40.0, ..default() })
        .add_systems(Startup, spawn_stage)
        .add_systems(Update, (start_music, keys))
        .run();
}

/// Music while the game runs: at start outside the editor, at Play inside it
/// (the music player stops it at Stop).
fn start_music(mut music: ResMut<MusicPlayer>, editor: Option<Res<EditorState>>, mut was_running: Local<bool>) {
    let running = editor.is_none_or(|editor| editor.playing);
    if running && !*was_running {
        music.play(MusicPlay { path: TRACK.into(), fade: 0.5, bpm: Some(TRACK_BPM), looping: true, ..default() });
    }
    *was_running = running;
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
        music.queue(TRACK, Quantize::NextBar, Some(TRACK_BPM));
    }
    if input.just_pressed(KeyCode::Digit2) {
        music.crossfade(TRACK, 2.0, Some(TRACK_BPM));
    }
}

fn spawn_stage(mut commands: Commands) {
    // Scene-wide rendering: bloom for the emissive core, height fog so the
    // lights draw beams. The patch drives the fog density.
    let mut settings = RenderSettings::default();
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
        Transform::from_xyz(0.0, 3.2, 11.0).looking_at(Vec3::new(0.0, 1.6, 0.0), Vec3::Y),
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
        Transform::from_xyz(0.0, 1.8, 0.0),
    ));

    // Satellites turning once every four bars (the patch drives `Orbit`).
    commands
        .spawn((Name::new("Orbit"), Transform::from_xyz(0.0, 1.8, 0.0), Visibility::default()))
        .with_children(|orbit| {
            for i in 0..8 {
                let angle = i as f32 / 8.0 * std::f32::consts::TAU;
                let hue = i as f32 / 8.0 * 360.0;
                orbit.spawn((
                    Name::new(format!("Satellite {i}")),
                    Shape::Sphere { radius: 0.22 },
                    BaseColor(Color::hsl(hue, 0.7, 0.55)),
                    Transform::from_xyz(angle.cos() * 3.2, (angle * 2.0).sin() * 0.4, angle.sin() * 3.2),
                ));
            }
        });

    // The spectrum: one bar per band, their height follows the analysis.
    for i in 0..BANDS {
        let x = (i as f32 - (BANDS as f32 - 1.0) * 0.5) * 0.75;
        let hue = 200.0 + i as f32 / BANDS as f32 * 140.0;
        commands.spawn((
            Name::new(format!("Band {i}")),
            Shape::Cuboid { size: Vec3::new(0.5, 1.0, 0.5) },
            BaseColor(Color::hsl(hue % 360.0, 0.8, 0.5)),
            Transform::from_xyz(x, 0.5, -6.0),
        ));
    }

    // Lights: one pulses with the kick, one washes the stage with colour.
    commands.spawn((
        Name::new("Kick Light"),
        PointLight { color: Color::srgb(1.0, 0.55, 0.25), intensity: 200_000.0, range: 25.0, shadow_maps_enabled: true, ..default() },
        Transform::from_xyz(0.0, 5.0, 1.5),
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
        Transform::from_xyz(-6.0, 8.0, 6.0).looking_at(Vec3::new(0.0, 1.0, 0.0), Vec3::Y),
    ));

    // Sparks from the floor under the core: the patch opens them on the hits.
    let sparks = EffectDef {
        capacity: 4096,
        spawn_rate: 20.0,
        burst_count: 0,
        lifetime: Vec2::new(0.6, 1.4),
        shape: EmitterShape::Point,
        cone_angle: 40.0,
        direction: Vec3::Y,
        speed: Vec2::new(3.0, 6.0),
        gravity: Vec3::new(0.0, -9.81, 0.0),
        drag: 0.4,
        color_start: Color::LinearRgba(LinearRgba::new(1.0, 0.85, 0.5, 1.0)),
        color_mid: Color::LinearRgba(LinearRgba::new(1.0, 0.45, 0.2, 1.0)),
        color_end: Color::LinearRgba(LinearRgba::new(0.6, 0.2, 0.9, 0.0)),
        intensity: 10.0,
        size_start: 0.04,
        size_end: 0.015,
        stretch: 0.06,
        soft_distance: 0.0,
        ..default()
    };
    commands.spawn((
        Name::new("Sparks"),
        ParticleEffect { effect: String::new(), playing: true, definition: sparks },
        Transform::from_xyz(0.0, 0.05, 0.0),
    ));
}
