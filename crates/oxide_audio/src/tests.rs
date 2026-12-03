//! Prove dell'audio su un'app vera, col backend muto di kira (niente scheda
//! audio): emitter spaziali, mixer, VU, colpi singoli, salvataggio.

use std::path::PathBuf;
use std::time::Duration;

use bevy::prelude::*;
use bevy::time::TimeUpdateStrategy;

use crate::clip::encode_wav;
use crate::emitter::{AudioEmitter, EmitterPlayback, PlaySound};
use crate::mixer::{AudioContent, AudioMixer};
use crate::{AudioClip, OxideAudioPlugin, brp};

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
    panic!("l'emitter non è partito: {:?}", app.world().get::<EmitterPlayback>(entity).unwrap().error);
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
    assert!(loud > -20.0, "SFX dovrebbe suonare: {loud} dB");
    assert!(bus_peak(&mut app, "Master") > -20.0);
    assert!(bus_peak(&mut app, "Music") <= -59.0);

    // Lontano oltre la distanza massima: silenzio (dopo il rilascio del VU).
    app.world_mut().get_mut::<Transform>(near).unwrap().translation.x = 50.0;
    run(&mut app, 200);
    let far = bus_peak(&mut app, "SFX");
    assert!(far <= -55.0, "oltre max_distance: {far} dB");
    let state = brp::audio_state(app.world_mut()).unwrap();
    let row = state.emitters.iter().find(|e| e.name == "Near").unwrap();
    assert!(row.playing && (row.distance.unwrap() - 50.0).abs() < 0.1, "{row:?}");

    // Di nuovo vicino, poi mute del bus SFX: il fader lo zittisce.
    app.world_mut().get_mut::<Transform>(near).unwrap().translation.x = 1.0;
    run(&mut app, 30);
    assert!(bus_peak(&mut app, "SFX") > -20.0);
    app.world_mut().resource_mut::<AudioMixer>().set_muted("SFX", true);
    run(&mut app, 200);
    assert!(bus_peak(&mut app, "SFX") <= -55.0, "SFX in mute");
    let state = brp::audio_state(app.world_mut()).unwrap();
    assert!(state.mixer_dirty && state.buses.iter().find(|b| b.config.name == "SFX").unwrap().silenced);

    // Solo su Music: SFX resta zittito anche senza mute.
    {
        let mut mixer = app.world_mut().resource_mut::<AudioMixer>();
        mixer.set_muted("SFX", false);
        mixer.edit(|config| config.bus_mut("Music").unwrap().solo = true);
    }
    run(&mut app, 200);
    assert!(bus_peak(&mut app, "SFX") <= -55.0, "SFX zittito dal solo di Music");
    app.world_mut().resource_mut::<AudioMixer>().edit(|config| config.bus_mut("Music").unwrap().solo = false);

    // Un bus nuovo ricostruisce le tracce: l'emitter che suonava riparte da solo.
    app.world_mut().resource_mut::<AudioMixer>().edit(|config| {
        config.buses.push(crate::BusConfig::new("Footsteps", Some("SFX")));
    });
    run(&mut app, 30);
    assert!(app.world().get::<EmitterPlayback>(near).unwrap().playing);
    assert!(bus_peak(&mut app, "SFX") > -20.0, "dopo la ricostruzione");

    // Stop.
    app.world_mut().get_mut::<EmitterPlayback>(near).unwrap().stop();
    run(&mut app, 5);
    assert!(!app.world().get::<EmitterPlayback>(near).unwrap().playing);

    // Salvataggio nel Content e rilettura.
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
    assert!(heard, "il colpo deve suonare sul bus UI");
    assert_eq!(brp::audio_state(app.world_mut()).unwrap().voices, 1);
    // Mezzo secondo di clip: dopo un secondo la voce non c'è più.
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
    assert!(!app.world().get::<EmitterPlayback>(entity).unwrap().playing, "niente autoplay fuori dal Play");
    app.world_mut().resource_mut::<oxide_remote::editor::EditorState>().playing = true;
    wait_playing(&mut app, entity);
    // Allo Stop tace; al Play dopo ricomincia.
    app.world_mut().resource_mut::<oxide_remote::editor::EditorState>().playing = false;
    run(&mut app, 30);
    assert!(!app.world().get::<EmitterPlayback>(entity).unwrap().playing, "dopo lo Stop tace");
    app.world_mut().resource_mut::<oxide_remote::editor::EditorState>().playing = true;
    wait_playing(&mut app, entity);
    let _ = std::fs::remove_dir_all(&content);
}
