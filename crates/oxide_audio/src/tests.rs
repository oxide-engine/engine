//! Prove dell'audio su un'app vera, col backend muto di kira (niente scheda
//! audio): emitter spaziali, mixer, VU, colpi singoli, salvataggio.

use std::path::PathBuf;
use std::time::Duration;

use bevy::prelude::*;
use bevy::time::TimeUpdateStrategy;

use crate::clip::encode_wav;
use crate::emitter::{AudioEmitter, EmitterPlayback, PlaySound};
use crate::mixer::{AudioContent, AudioMixer};
use crate::{AudioAnalysis, AudioClip, MusicClock, MusicPlayer, OxideAudioPlugin, brp};
use oxide_protocol::live::{ClockSource, MusicPlay, Quantize};

fn temp_content(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("oxide_audio_test_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("audio")).unwrap();
    // Un tono a 440 Hz, mezzo secondo, ampiezza 0.5.
    let rate = 8_000;
    let frames: Vec<kira::Frame> = (0..rate / 2)
        .map(|i| {
            let s = (i as f32 / rate as f32 * 440.0 * std::f32::consts::TAU).sin() * 0.5;
            kira::Frame { left: s, right: s }
        })
        .collect();
    std::fs::write(dir.join("audio/tone.wav"), encode_wav(rate, &frames)).unwrap();
    dir
}

fn app(content: &std::path::Path) -> App {
    let mut app = App::new();
    app.add_plugins((
        MinimalPlugins,
        AssetPlugin { file_path: content.display().to_string(), ..default() },
        TransformPlugin,
        OxideAudioPlugin { silent: true },
    ))
    .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(16)))
    .insert_resource(AudioContent { content_dir: Some(content.to_path_buf()), exists: None });
    // Il listener: una camera finta non serve, basta un AudioListener.
    app.world_mut().spawn((crate::AudioListener, Transform::default()));
    app.finish();
    app.cleanup();
    app
}

fn run(app: &mut App, frames: usize) {
    for _ in 0..frames {
        app.update();
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn bus_peak(app: &mut App, bus: &str) -> f32 {
    let state = brp::audio_state(app.world_mut()).unwrap();
    let bus = state.buses.iter().find(|b| b.config.name == bus).unwrap();
    bus.peak_db[0].max(bus.peak_db[1])
}

fn wait_playing(app: &mut App, entity: Entity) {
    for _ in 0..300 {
        run(app, 1);
        if app.world().get::<EmitterPlayback>(entity).unwrap().playing {
            return;
        }
    }
    panic!("the emitter did not start: {:?}", app.world().get::<EmitterPlayback>(entity).unwrap().error);
}

#[test]
fn spatial_emitter_mixer_and_meters() {
    let content = temp_content("spatial");
    let mut app = app(&content);
    let near = app
        .world_mut()
        .spawn((
            Name::new("Near"),
            Transform::from_xyz(2.0, 0.0, 0.0),
            AudioEmitter { looping: true, max_distance: 20.0, ..AudioEmitter::new("audio/tone.wav") },
        ))
        .id();
    wait_playing(&mut app, near);
    run(&mut app, 10);
    let loud = bus_peak(&mut app, "SFX");
    assert!(loud > -20.0, "SFX should be playing: {loud} dB");
    assert!(bus_peak(&mut app, "Master") > -20.0);
    assert!(bus_peak(&mut app, "Music") <= -59.0);

    // Farther than the maximum distance: silence (after the meter release).
    app.world_mut().get_mut::<Transform>(near).unwrap().translation.x = 50.0;
    run(&mut app, 200);
    let far = bus_peak(&mut app, "SFX");
    assert!(far <= -55.0, "beyond max_distance: {far} dB");
    let state = brp::audio_state(app.world_mut()).unwrap();
    let row = state.emitters.iter().find(|e| e.name == "Near").unwrap();
    assert!(row.playing && (row.distance.unwrap() - 50.0).abs() < 0.1, "{row:?}");

    // Close again, then mute the SFX bus: the fader silences it.
    app.world_mut().get_mut::<Transform>(near).unwrap().translation.x = 1.0;
    run(&mut app, 30);
    assert!(bus_peak(&mut app, "SFX") > -20.0);
    app.world_mut().resource_mut::<AudioMixer>().set_muted("SFX", true);
    run(&mut app, 200);
    assert!(bus_peak(&mut app, "SFX") <= -55.0, "SFX in mute");
    let state = brp::audio_state(app.world_mut()).unwrap();
    assert!(state.mixer_dirty && state.buses.iter().find(|b| b.config.name == "SFX").unwrap().silenced);

    // Solo on Music: SFX stays silent even without mute.
    {
        let mut mixer = app.world_mut().resource_mut::<AudioMixer>();
        mixer.set_muted("SFX", false);
        mixer.edit(|config| config.bus_mut("Music").unwrap().solo = true);
    }
    run(&mut app, 200);
    assert!(bus_peak(&mut app, "SFX") <= -55.0, "SFX silenced by the Music solo");
    app.world_mut().resource_mut::<AudioMixer>().edit(|config| config.bus_mut("Music").unwrap().solo = false);

    // A new bus rebuilds the tracks: the emitter that was playing restarts on its own.
    app.world_mut().resource_mut::<AudioMixer>().edit(|config| {
        config.buses.push(crate::BusConfig::new("Footsteps", Some("SFX")));
    });
    run(&mut app, 30);
    assert!(app.world().get::<EmitterPlayback>(near).unwrap().playing);
    assert!(bus_peak(&mut app, "SFX") > -20.0, "after the rebuild");

    // Stop.
    app.world_mut().get_mut::<EmitterPlayback>(near).unwrap().stop();
    run(&mut app, 5);
    assert!(!app.world().get::<EmitterPlayback>(near).unwrap().playing);

    // Save to Content and read it back.
    let saved = {
        let content = app.world().resource::<AudioContent>().clone();
        let mut mixer = app.world_mut().resource_mut::<AudioMixer>();
        crate::mixer::save_mixer(&mut mixer, Some(&content), None).unwrap()
    };
    let text = std::fs::read_to_string(&saved).unwrap();
    let back: crate::MixerConfig = ron::from_str(&text).unwrap();
    assert!(back.bus("Footsteps").is_some());
    assert!(!app.world().resource::<AudioMixer>().dirty);
    let _ = std::fs::remove_dir_all(&content);
}

#[test]
fn oneshot_plays_and_is_released() {
    let content = temp_content("oneshot");
    let mut app = app(&content);
    let clip: Handle<AudioClip> = app.world().resource::<AssetServer>().load("audio/tone.wav");
    app.world_mut().write_message(PlaySound::new(clip, "UI").at(Vec3::new(0.0, 0.0, -3.0)));
    let mut heard = false;
    for _ in 0..300 {
        run(&mut app, 1);
        if bus_peak(&mut app, "UI") > -20.0 {
            heard = true;
            break;
        }
    }
    assert!(heard, "the one-shot must play on the UI bus");
    assert_eq!(brp::audio_state(app.world_mut()).unwrap().voices, 1);
    // Half a second of clip: after a second the voice is gone.
    run(&mut app, 70);
    assert_eq!(brp::audio_state(app.world_mut()).unwrap().voices, 0);
    let _ = std::fs::remove_dir_all(&content);
}

#[test]
fn autoplay_waits_for_play_in_editor() {
    let content = temp_content("editor");
    let mut app = app(&content);
    app.init_resource::<oxide_remote::editor::EditorState>();
    let entity = app
        .world_mut()
        .spawn((Transform::default(), AudioEmitter { looping: true, ..AudioEmitter::new("audio/tone.wav") }))
        .id();
    run(&mut app, 120);
    assert!(!app.world().get::<EmitterPlayback>(entity).unwrap().playing, "no autoplay outside Play");
    app.world_mut().resource_mut::<oxide_remote::editor::EditorState>().playing = true;
    wait_playing(&mut app, entity);
    // Silent on Stop; starts again on the next Play.
    app.world_mut().resource_mut::<oxide_remote::editor::EditorState>().playing = false;
    run(&mut app, 30);
    assert!(!app.world().get::<EmitterPlayback>(entity).unwrap().playing, "silent after Stop");
    app.world_mut().resource_mut::<oxide_remote::editor::EditorState>().playing = true;
    wait_playing(&mut app, entity);
    let _ = std::fs::remove_dir_all(&content);
}

#[test]
fn music_plays_on_the_music_bus_and_drives_the_clock() {
    let content = temp_content("music");
    let mut app = app(&content);
    app.world_mut().resource_mut::<MusicPlayer>().play(MusicPlay {
        path: "audio/tone.wav".into(),
        bpm: Some(100.0),
        looping: true,
        ..default()
    });
    let mut heard = false;
    for _ in 0..300 {
        run(&mut app, 1);
        if bus_peak(&mut app, "Music") > -20.0 {
            heard = true;
            break;
        }
    }
    assert!(heard, "the track plays on the Music bus: {:?}", app.world().resource::<MusicPlayer>().state());
    run(&mut app, 40);
    let music = app.world().resource::<AudioAnalysis>().bus("Music").cloned().unwrap();
    assert!(music.rms > 0.5, "analysis of the Music bus: {music:?}");
    let clock = app.world().resource::<MusicClock>();
    assert_eq!(clock.effective_source(), ClockSource::Music);
    assert!((clock.bpm - 100.0).abs() < 1e-6);
    // The track loops (half a second): the clock keeps going forward.
    let before = clock.beats();
    run(&mut app, 60);
    assert!(app.world().resource::<MusicClock>().beats() > before + 1.0);
    app.world_mut().resource_mut::<MusicPlayer>().stop(0.0);
    run(&mut app, 20);
    assert!(!app.world().resource::<MusicPlayer>().is_playing());
    let _ = std::fs::remove_dir_all(&content);
}

#[test]
fn queued_music_waits_for_the_next_bar() {
    let content = temp_content("queue");
    let mut app = app(&content);
    run(&mut app, 5);
    app.world_mut().resource_mut::<MusicPlayer>().queue("audio/tone.wav", Quantize::NextBar, None);
    run(&mut app, 40);
    // 120 BPM, 4/4: the first bar ends at two seconds.
    assert!(app.world().resource::<MusicPlayer>().state().queued.is_some(), "still waiting for the bar");
    assert!(app.world().resource::<MusicPlayer>().state().current.is_none());
    run(&mut app, 100);
    let state = app.world().resource::<MusicPlayer>().state();
    assert!(state.queued.is_none() && state.current.is_some(), "{state:?}");
    let _ = std::fs::remove_dir_all(&content);
}

#[test]
fn line_in_feeds_its_bus_and_the_analysis() {
    use crate::line_in::{LineIn, LineInSettings, LineInShared};
    use std::sync::Arc;
    let content = temp_content("line_in");
    let mut app = app(&content);
    let shared = Arc::new(LineInShared::default());
    app.insert_resource(LineIn::with_shared(shared.clone()));
    app.world_mut().resource_mut::<LineInSettings>().enabled = true;
    // 16 ms of a 100 Hz tone at -26 dBFS per frame at 48 kHz, as a device would deliver it
    // (quiet enough that +6 dB of gain still shows in the normalised levels).
    let mut fed = 0usize;
    let mut feed = |app: &mut App, frames: usize| {
        for _ in 0..frames {
            let block: Vec<f32> = (fed..fed + 768).map(|i| (i as f32 / 48_000.0 * 100.0 * std::f32::consts::TAU).sin() * 0.05).collect();
            shared.ring.push_interleaved(&block, 1, 48_000);
            fed += 768;
            run(app, 1);
        }
    };
    feed(&mut app, 90);
    let bus = app.world().resource::<AudioAnalysis>().bus(crate::LINE_IN_BUS).cloned().expect("the Line In bus is analysed");
    assert!(bus.rms > 0.3 && bus.low > bus.high, "analysis of the line-in: {bus:?}");
    // Monitor off: nothing reaches Master.
    assert!(bus_peak(&mut app, "Master") < -50.0, "not monitored: {}", bus_peak(&mut app, "Master"));
    app.world_mut().resource_mut::<LineInSettings>().monitor = true;
    feed(&mut app, 30);
    assert!(bus_peak(&mut app, "Master") > -40.0, "monitored: {}", bus_peak(&mut app, "Master"));
    // Gain: +6 dB doubles the level of the bus (an eighth of the normalised range).
    app.world_mut().resource_mut::<LineInSettings>().gain_db = 6.0;
    feed(&mut app, 30);
    let louder = app.world().resource::<AudioAnalysis>().bus(crate::LINE_IN_BUS).cloned().unwrap();
    assert!(louder.rms > bus.rms + 0.08, "gain: {} -> {}", bus.rms, louder.rms);
    // Off: the bus goes away.
    app.world_mut().resource_mut::<LineInSettings>().enabled = false;
    run(&mut app, 3);
    assert!(app.world().resource::<AudioAnalysis>().bus(crate::LINE_IN_BUS).is_none());
    let _ = std::fs::remove_dir_all(&content);
}

#[test]
fn new_audio_systems_have_valid_access() {
    let mut world = World::new();
    IntoSystem::into_system(crate::line_in::apply_line_in).initialize(&mut world);
    IntoSystem::into_system(crate::sync_mixer).initialize(&mut world);
    IntoSystem::into_system(crate::analysis::update_analysis).initialize(&mut world);
    IntoSystem::into_system(crate::clock::advance_clock).initialize(&mut world);
    IntoSystem::into_system(crate::music::drive_music).initialize(&mut world);
}
