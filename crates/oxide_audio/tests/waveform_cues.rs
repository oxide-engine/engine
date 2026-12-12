//! A clip edited in the waveform editor, played without a sound card: its
//! markers are reported and the loop region repeats.

use std::time::Duration;

use bevy::prelude::*;
use bevy::time::TimeUpdateStrategy;
use oxide_audio::{AudioClip, AudioEmitter, AudioMarker, OxideAudioPlugin};

/// A second of silence, 48 kHz, mono, 16 bit.
fn silent_wav() -> Vec<u8> {
    let data = 96_000u32;
    let mut bytes = Vec::new();
    bytes.extend(b"RIFF");
    bytes.extend((36 + data).to_le_bytes());
    bytes.extend(b"WAVEfmt ");
    bytes.extend(16u32.to_le_bytes());
    bytes.extend([1u16, 1].into_iter().flat_map(u16::to_le_bytes));
    bytes.extend([48_000u32, 96_000].into_iter().flat_map(u32::to_le_bytes));
    bytes.extend([2u16, 16].into_iter().flat_map(u16::to_le_bytes));
    bytes.extend(b"data");
    bytes.extend(data.to_le_bytes());
    bytes.resize(bytes.len() + data as usize, 0);
    bytes
}

#[derive(Resource, Default)]
struct Heard(Vec<String>);

fn hear(mut markers: MessageReader<AudioMarker>, mut heard: ResMut<Heard>) {
    heard.0.extend(markers.read().map(|marker| marker.name.clone()));
}

#[test]
fn an_emitter_reports_its_markers_and_repeats_the_loop_region() {
    let content = std::env::temp_dir().join(format!("oxide-audio-cues-{}", std::process::id()));
    std::fs::create_dir_all(&content).unwrap();
    std::fs::write(content.join("steps.wav"), silent_wav()).unwrap();
    let edit = r#"(
        markers: [(name: "start", at: 0.0), (name: "left", at: 0.3), (name: "right", at: 0.5), (name: "never", at: 0.9)],
        loops: [(name: "walk", start: 0.2, end: 0.6)],
        play_loop: Some("walk"),
    )"#;
    std::fs::write(content.join("steps.wav.oxwave"), edit).unwrap();

    let mut app = App::new();
    app.add_plugins((
        MinimalPlugins,
        TransformPlugin,
        AssetPlugin { file_path: content.to_string_lossy().into_owned(), ..default() },
        OxideAudioPlugin { silent: true },
    ))
    .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(10)))
    .init_resource::<Heard>()
    .add_systems(Last, hear);

    let clip: Handle<AudioClip> = app.world().resource::<AssetServer>().load("steps.wav");
    for _ in 0..500 {
        app.update();
        if app.world().resource::<Assets<AudioClip>>().contains(&clip) {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let loaded = app.world().resource::<Assets<AudioClip>>().get(&clip).expect("the clip loads");
    assert_eq!(loaded.markers().len(), 4);
    assert_eq!(loaded.loop_range(), (0.2, 0.6));

    app.world_mut().spawn((Transform::default(), AudioEmitter { clip: "steps.wav".into(), looping: true, spatial: false, ..default() }));
    // 1.2 seconds: the intro, then the region twice and a half.
    for _ in 0..120 {
        app.update();
        std::thread::sleep(Duration::from_millis(1));
    }
    let heard = &app.world().resource::<Heard>().0;
    assert_eq!(heard[..6], ["start", "left", "right", "left", "right", "left"], "{heard:?}");
    assert!(!heard.iter().any(|name| name == "never"), "{heard:?}");
    std::fs::remove_dir_all(&content).unwrap();
}
