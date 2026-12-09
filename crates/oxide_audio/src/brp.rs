//! Metodi BRP dell'audio (`oxide.audio.*`), per l'editor e per le prove.
//! Nomi e parametri in `oxide_protocol::audio`.

use bevy::prelude::*;
use bevy::remote::BrpResult;
use oxide_protocol::audio::{
    self as protocol, AddBus, AudioState, BusName, BusState, EmitterAction, EmitterCommand, EmitterRow, ListenerRow, MixerSaved,
    PlayClip, SaveMixer, SetBus, SetEffects, methods,
};
use oxide_remote::{OxideRemotePlugin, internal_error, invalid_params, parse_params};
use serde_json::{Value, json};

use crate::emitter::{AudioEmitter, EmitterPlayback, PlaySound};
use crate::mixer::{AudioContent, AudioMixer, save_mixer};
use crate::{AudioAnalysis, AudioClip, AudioEngine, ListenerState, MusicClock, MusicPlayer};
use oxide_protocol::live;

pub fn register_methods(plugin: OxideRemotePlugin) -> OxideRemotePlugin {
    plugin
        .with_method(methods::STATE, state)
        .with_method(methods::SET_BUS, set_bus)
        .with_method(methods::ADD_BUS, add_bus)
        .with_method(methods::REMOVE_BUS, remove_bus)
        .with_method(methods::SET_EFFECTS, set_effects)
        .with_method(methods::SAVE_MIXER, save)
        .with_method(methods::EMITTER, emitter)
        .with_method(methods::PLAY, play)
        .with_method(methods::STOP_PREVIEWS, stop_previews)
        .with_method(live::methods::ANALYSIS, analysis_method)
        .with_method(live::methods::CLOCK, clock_method)
        .with_method(live::methods::CLOCK_TAP, clock_tap_method)
        .with_method(live::methods::LINE_IN, line_in_method)
        .with_method(live::methods::MUSIC, music_method)
        .with_method(live::methods::MUSIC_PLAY, music_play_method)
        .with_method(live::methods::MUSIC_STOP, music_stop_method)
}

/// Params that may be missing or `null`, or an object to parse.
fn optional_params<T: serde::de::DeserializeOwned + Default>(params: Option<Value>) -> Result<T, bevy::remote::BrpError> {
    match params {
        None | Some(Value::Null) => Ok(T::default()),
        Some(Value::Object(map)) if map.is_empty() => Ok(T::default()),
        params => parse_params(params),
    }
}

fn analysis_method(In(_): In<Option<Value>>, world: &mut World) -> BrpResult {
    let analysis = world.get_resource::<AudioAnalysis>().ok_or_else(no_audio)?;
    to_json(analysis.state())
}

fn clock_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let set: live::ClockSet = optional_params(params)?;
    if let Some(bus) = &set.tempo_bus
        && let Some(mut analysis) = world.get_resource_mut::<AudioAnalysis>()
    {
        analysis.tempo_bus = bus.trim().to_owned();
    }
    let mut clock = world.get_resource_mut::<MusicClock>().ok_or_else(no_audio)?;
    clock.apply(&set);
    to_json(clock.state())
}

fn clock_tap_method(In(_): In<Option<Value>>, world: &mut World) -> BrpResult {
    let now = world.resource::<Time<Real>>().elapsed_secs_f64();
    let mut clock = world.get_resource_mut::<MusicClock>().ok_or_else(no_audio)?;
    clock.tap(now);
    to_json(clock.state())
}

fn line_in_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let query: live::LineInQuery = optional_params(params)?;
    to_json(line_in_state(world, query.refresh).ok_or_else(no_audio)?)
}

/// The line-in state (devices, status, input peak). Starts the thread that
/// lists the devices, never the input itself.
pub fn line_in_state(world: &mut World, refresh: bool) -> Option<live::LineInState> {
    let settings = world.get_resource::<crate::LineInSettings>()?.clone();
    let mut line_in = world.get_resource_mut::<crate::LineIn>()?;
    Some(line_in.state(&settings, refresh))
}

fn music_method(In(_): In<Option<Value>>, world: &mut World) -> BrpResult {
    let player = world.get_resource::<MusicPlayer>().ok_or_else(no_audio)?;
    to_json(player.state())
}

fn music_play_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: live::MusicPlay = parse_params(params)?;
    if request.path.trim().is_empty() {
        return Err(invalid_params("`path`: the Content path of the track"));
    }
    let mut player = world.get_resource_mut::<MusicPlayer>().ok_or_else(no_audio)?;
    player.play(request);
    to_json(player.state())
}

fn music_stop_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: live::MusicStop = optional_params(params)?;
    let mut player = world.get_resource_mut::<MusicPlayer>().ok_or_else(no_audio)?;
    player.stop(request.fade.max(0.0));
    to_json(player.state())
}

fn to_json<T: serde::Serialize>(value: T) -> BrpResult {
    serde_json::to_value(value).map_err(|err| internal_error(err.to_string()))
}

fn no_audio() -> bevy::remote::BrpError {
    internal_error("audio is not enabled in this game")
}

/// Lo stato completo, letto anche dal pannello Audio Mixer ~10 volte al secondo.
pub fn audio_state(world: &mut World) -> Option<AudioState> {
    let mixer = world.get_resource::<AudioMixer>()?.clone();
    let listener = world.get_resource::<ListenerState>().cloned().unwrap_or_default();
    let paused;
    let mut voices_per_bus = std::collections::HashMap::<String, usize>::new();
    let (backend, sample_rate, meters, oneshots) = {
        let mut engine = world.get_resource_mut::<AudioEngine>()?;
        let inner = engine.inner.get();
        paused = inner.paused;
        for shot in &inner.oneshots {
            *voices_per_bus.entry(shot.bus.clone()).or_default() += 1;
        }
        (
            if inner.manager.is_device() { "device" } else { "silent" },
            inner.manager.sample_rate(),
            inner.tracks.meters(),
            inner.oneshots.len(),
        )
    };
    let mut emitters = Vec::new();
    let mut query = world.query::<(Entity, &AudioEmitter, &EmitterPlayback, &GlobalTransform, Option<&Name>)>();
    for (entity, emitter, playback, transform, name) in query.iter(world) {
        if playback.playing {
            *voices_per_bus.entry(emitter.bus.clone()).or_default() += 1;
        }
        emitters.push(EmitterRow {
            entity: entity.to_bits(),
            name: name.map_or_else(|| format!("Entity {}", entity.index()), |n| n.as_str().to_owned()),
            clip: emitter.clip.clone(),
            bus: emitter.bus.clone(),
            playing: playback.playing,
            spatial: emitter.spatial,
            position: transform.translation().to_array(),
            distance: playback.distance,
            doppler: playback.doppler,
            error: playback.error.clone(),
        });
    }
    emitters.sort_by(|a, b| a.name.cmp(&b.name).then(a.entity.cmp(&b.entity)));
    let voices = oneshots + emitters.iter().filter(|e| e.playing).count();
    // Zittito: mute proprio o di un antenato, oppure solo di un altro bus.
    let solo_silenced = mixer.config.silenced_by_solo();
    let muted_chain = |name: &str| {
        let mut current = mixer.config.bus(name);
        while let Some(bus) = current {
            if bus.muted {
                return true;
            }
            current = bus.parent.as_deref().and_then(|p| mixer.config.bus(p));
        }
        false
    };
    let buses = mixer
        .config
        .buses
        .iter()
        .map(|bus| {
            let (peak_db, rms_db) = meters.get(&bus.name).map(|m| m.read_db()).unwrap_or(([-60.0; 2], [-60.0; 2]));
            BusState {
                config: bus.clone(),
                silenced: solo_silenced.contains(&bus.name) || muted_chain(&bus.name),
                peak_db,
                rms_db,
                voices: voices_per_bus.get(&bus.name).copied().unwrap_or(0),
            }
        })
        .collect();
    let listener = listener.entity.map(|entity| ListenerRow {
        entity: entity.to_bits(),
        name: world.get::<Name>(entity).map_or_else(|| format!("Entity {}", entity.index()), |n| n.as_str().to_owned()),
        position: listener.position.to_array(),
    });
    Some(AudioState {
        backend: backend.to_owned(),
        sample_rate,
        mixer_path: mixer.path.clone(),
        mixer_dirty: mixer.dirty,
        listener,
        buses,
        emitters,
        voices,
        game_paused: paused,
    })
}

fn state(In(_): In<Option<Value>>, world: &mut World) -> BrpResult {
    to_json(audio_state(world).ok_or_else(no_audio)?)
}

fn mixer_mut(world: &mut World) -> Result<Mut<'_, AudioMixer>, bevy::remote::BrpError> {
    world.get_resource_mut::<AudioMixer>().ok_or_else(no_audio)
}

fn set_bus(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: SetBus = parse_params(params)?;
    let mut mixer = mixer_mut(world)?;
    if mixer.config.bus(&request.bus).is_none() {
        return Err(invalid_params(format!("no bus {:?}", request.bus)));
    }
    if let Some(parent) = &request.parent
        && (mixer.config.bus(parent).is_none() || mixer.config.subtree(&request.bus).contains(parent))
    {
        return Err(invalid_params(format!("{parent:?} cannot be the parent of {:?}", request.bus)));
    }
    mixer.edit(|config| {
        let bus = config.bus_mut(&request.bus).expect("controllato sopra");
        if let Some(volume) = request.volume_db {
            bus.volume_db = volume.clamp(-60.0, 12.0);
        }
        if let Some(muted) = request.muted {
            bus.muted = muted;
        }
        if let Some(solo) = request.solo {
            bus.solo = solo;
        }
        if let Some(pause) = request.pause_with_game {
            bus.pause_with_game = pause;
        }
        if let Some(parent) = request.parent.clone()
            && bus.name != "Master"
        {
            bus.parent = Some(parent);
        }
    });
    to_json(mixer.config.bus(&request.bus).cloned())
}

fn add_bus(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: AddBus = parse_params(params)?;
    let name = request.name.trim().to_owned();
    if name.is_empty() {
        return Err(invalid_params("the bus needs a name"));
    }
    let mut mixer = mixer_mut(world)?;
    if mixer.config.bus(&name).is_some() {
        return Err(invalid_params(format!("bus {name:?} already exists")));
    }
    let parent = request.parent.unwrap_or_else(|| "Master".to_owned());
    if mixer.config.bus(&parent).is_none() {
        return Err(invalid_params(format!("no bus {parent:?}")));
    }
    mixer.edit(|config| config.buses.push(protocol::BusConfig::new(&name, Some(&parent))));
    to_json(mixer.config.bus(&name).cloned())
}

fn remove_bus(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: BusName = parse_params(params)?;
    if protocol::BUILTIN_BUSES.contains(&request.bus.as_str()) {
        return Err(invalid_params(format!("{:?} is a built-in bus", request.bus)));
    }
    let mut mixer = mixer_mut(world)?;
    if mixer.config.bus(&request.bus).is_none() {
        return Err(invalid_params(format!("no bus {:?}", request.bus)));
    }
    let removed = mixer.config.subtree(&request.bus);
    mixer.edit(|config| config.buses.retain(|bus| !removed.contains(&bus.name)));
    // Gli emitter sui bus tolti suonano su Master.
    to_json(json!({ "removed": removed }))
}

fn set_effects(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: SetEffects = parse_params(params)?;
    let mut mixer = mixer_mut(world)?;
    if mixer.config.bus(&request.bus).is_none() {
        return Err(invalid_params(format!("no bus {:?}", request.bus)));
    }
    if request.effects.len() > 8 {
        return Err(invalid_params("at most 8 effects per bus"));
    }
    mixer.edit(|config| config.bus_mut(&request.bus).expect("controllato sopra").effects = request.effects.clone());
    to_json(mixer.config.bus(&request.bus).cloned())
}

fn save(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: SaveMixer = match params {
        None | Some(Value::Null) => SaveMixer::default(),
        params => parse_params(params)?,
    };
    let content = world.get_resource::<AudioContent>().cloned();
    let mut mixer = mixer_mut(world)?;
    let file = save_mixer(&mut mixer, content.as_ref(), request.path).map_err(internal_error)?;
    info!("audio mixer saved to {}", file.display());
    to_json(MixerSaved { path: mixer.path.clone(), file: file.display().to_string() })
}

fn emitter(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: EmitterCommand = parse_params(params)?;
    let entity = Entity::try_from_bits(request.entity).ok_or_else(|| invalid_params("invalid entity"))?;
    let mut playback = world.get_mut::<EmitterPlayback>(entity).ok_or_else(|| invalid_params("the entity has no AudioEmitter"))?;
    match request.action {
        EmitterAction::Play => playback.play(),
        EmitterAction::Stop => playback.stop(),
    }
    to_json(json!({ "entity": request.entity, "action": request.action }))
}

fn play(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: PlayClip = parse_params(params)?;
    if request.clip.is_empty() {
        return Err(invalid_params("clip required"));
    }
    let handle: Handle<AudioClip> = world.resource::<AssetServer>().load(request.clip.clone());
    let mut sound = PlaySound::new(handle, request.bus.clone().unwrap_or_else(|| "UI".to_owned())).volume_db(request.volume_db);
    sound.looping = request.looping;
    sound.position = request.position.map(Vec3::from_array);
    let mut engine = world.get_resource_mut::<AudioEngine>().ok_or_else(no_audio)?;
    let inner = engine.inner.get();
    inner.next_preview += 1;
    let voice = inner.next_preview;
    // Come anteprima: la ferma `stop_previews`.
    inner.pending.push((sound, true, 0.0));
    to_json(json!({ "voice": voice }))
}

fn stop_previews(In(_): In<Option<Value>>, world: &mut World) -> BrpResult {
    let mut engine = world.get_resource_mut::<AudioEngine>().ok_or_else(no_audio)?;
    let inner = engine.inner.get();
    inner.pending.retain(|(_, preview, _)| !preview);
    let mut stopped = 0;
    for shot in inner.oneshots.iter_mut().filter(|shot| shot.preview) {
        shot.voice.stop();
        stopped += 1;
    }
    to_json(json!({ "stopped": stopped }))
}
