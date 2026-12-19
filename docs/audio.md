# Audio

Oxide's audio lives in the `oxide_audio` crate, exported by `oxide_runtime` as
`oxide_runtime::audio` behind the `audio` feature (on by default, like
`physics` and `gameplay`). Underneath is [kira](https://docs.rs/kira) 0.12, used
directly.

## The choice of backend

Candidates, all compatible with Bevy 0.20:

| | Bevy 0.20 audio (rodio 0.22) | bevy_kira_audio 0.27 (kira 0.12) | kira 0.12 direct |
|---|---|---|---|
| Spatial | listener with two "ears" (`SpatialListener`), volume by distance with rodio's fixed formula, global scale | computed in an ECS system: volume and panning of each instance from an attenuation curve | spatial tracks in the audio thread: minimum and maximum distance, attenuation curve, panning per ear, positions interpolated inside the audio block |
| Mixer, buses | no: only `GlobalVolume` and volume per sink | channels: typed resources (one Rust type per channel), so decided at compile time | nestable sub-tracks, created and destroyed at runtime, with volume, pause and sends |
| Effects | no | yes, on channels | filter (low-pass/high-pass/band), reverb, delay, compressor, EQ, distortion; custom effects with the `Effect` trait |
| Doppler | no | no | no, but the playback speed is changed with a tween: we compute it ourselves |
| Streaming | no (everything is decoded) | yes | yes, decoded in a kira thread |
| Where the work runs | rodio thread; positions updated from the ECS | kira thread; spatial volume/panning from the ECS every frame | kira thread; only positions from the ECS |

**Direct kira** was chosen:

- It is the only one with a mixer of buses *defined at runtime* and effects. The
  project's buses live in a file that the editor modifies: with bevy_kira_audio's
  typed channels a new bus would need a new Rust type and a
  recompile.
- Kira's spatialization works per sample in the audio thread, with the
  position interpolated inside the block. bevy_kira_audio's updates
  volume and panning once per frame from the ECS: it costs work per frame and, at
  low frame rates, you hear it in steps.
- The components must be ours anyway (`Reflect`, saved in scenes,
  editable from the inspector, readable via BRP). bevy_kira_audio would be a
  layer in between to translate, with its API to follow at every version;
  kira does not depend on Bevy, so a Bevy update does not touch it.
- Bevy's audio has no buses or effects: for Master/Music/SFX with
  reverb and filters almost everything would have to be rewritten.

With the `audio` feature, `OxidePlugins` disables Bevy's `AudioPlugin`:
two open outputs on the sound card and two loaders for the same files are not
needed.

## What is there

- **[`AudioEmitter`]** (component, saved in the scene, editable
  in the inspector): clip from the Content, bus, volume (dB), pitch, loop, autoplay,
  spatial yes/no, minimum and maximum distance, curve (`Linear`, `Gentle`,
  `Steep`, `Constant`), panning, doppler. The playback state is in
  `EmitterPlayback` (added on its own): `play()`, `stop()`, `playing`,
  `distance`, `doppler`, `error`.
- **`AudioListener`**: whoever listens. Without one, the game's active 3D camera with
  the highest order. In the editor, outside Play, the editor's camera.
- **`PlaySound`** (message): a single shot with no entity (footsteps, gunshots),
  spatial if it has a position. The voice goes away when it ends.
- **`AudioMixer`** (resource): the bus configuration. `edit`,
  `set_volume`, `set_muted`; `dirty` if there are unsaved changes.
- **`AudioClip`** (asset): `.ogg`, `.wav`, `.flac`, `.mp3`.
- **`AudioMarker`** (message): an emitter has reached a marker of its clip
  (see "Waveform editor").

### Spatial audio

Every spatial emitter plays on a kira spatial track that is a child of its
bus. Kira, in the audio thread:

- attenuates the volume between `min_distance` and `max_distance`, in decibels, with the
  chosen curve;
- distributes the signal between the ears according to direction (`panning`:
  0 mono, 1 all on one side).

The listener follows the camera's position and rotation (a camera looks along its
-Z, see [axes.md](axes.md)). Every frame, in parallel, these are updated:

- the positions (with a tween as long as the frame, no steps);
- the doppler: speed ratio `(c + v_listener) / (c - v_source)`
  along the line joining them, with `c` = 343 m/s, clamped between 0.5 and 2;
- volume and pitch if changed.

### Buses and mixer

Predefined buses: `Master` (root), `Music`, `SFX`, `UI`, `Voice`. The
project can add more (for example `Footsteps` under `SFX`).

Each bus has:

- volume in dB;
- mute;
- solo: if at least one bus is soloed, only the soloed ones play, their children
  and the ancestors that lead them to Master;
- `pause_with_game`: voices stop when virtual time is paused.
  By default it is on for `SFX` and `Voice`, off for `Music`, `UI` and `Master`;
- up to 8 effects in a chain: `low_pass`, `high_pass`, `reverb`.

Each bus is a kira sub-track. At the end of the effects come the fader
(volume and mute) and the meter, so the VU is *after* the fader. The
meter is an effect of ours: it writes peak and RMS value per channel into
atomics, with a release of about 300 ms, and the game reads them without locks.

Volume, mute, solo and effect parameters change on the fly, with a 50 ms
tween. If the shape of the mixer changes (buses added or removed, parents, type or
number of effects), the tracks are rebuilt and the emitters that were playing
restart on their own.

The mixer is saved in `Content/audio/main.oxmixer` (RON, `AssetKind::AudioMixer`):

```ron
MixerConfig(
    buses: [
        BusConfig(name: "Master", parent: None, volume_db: 0.0, muted: false, solo: false, pause_with_game: false, effects: []),
        BusConfig(name: "SFX", parent: Some("Master"), volume_db: -3.0, muted: false, solo: false, pause_with_game: true,
            effects: [{"type": "reverb", "feedback": 0.8, "damping": 0.3, "stereo_width": 1.0, "mix": 0.2}]),
    ],
)
```

At startup the game loads it as an asset, if the project has one; otherwise it
uses the predefined buses. When the editor reimports it, the game reloads it
live. `oxide.audio.save_mixer` writes it from the game into the Content, like the bake
of reflection probes.

### Clips and import

`AssetKind::Audio` (`.ogg`, `.wav`, `.flac`, `.mp3`): the import copies the file
as it is. The loader runs in Bevy's asset threads:

- clips up to 1 MiB (compressed) are decoded immediately, only once:
  playing them costs only copying an `Arc`;
- larger ones (music) stay compressed in memory and are decoded by
  streaming in the kira thread while they play.

Every track is also analysed at import (crate `oxide_beat`, about a second
per track): tempo, beat grid, downbeats, energy and sections go into
`<track>.oxbeat` next to it, which the clip loader reads with the track.
See `docs/live.md`, "Track analysis".

### Waveform editor

The edits of a clip (trim, fades, normalisation, markers, loop regions) live in
`<clip>.oxwave` next to it (RON, `oxide_protocol::wave::WaveEdit`). The clip
itself is never changed. The file appears at the first save and goes away when
the edits are the ones the clip already carries; it is renamed, copied and
deleted with the clip. Times are in seconds of the original file.

What the import does with it (`crates/oxide_import/src/sound.rs`):

- when the edits change the sound (trim, fades, normalisation), the game gets a
  16-bit WAV made from the clip, under the same path. Its name is a hash of the
  clip and of those edits: moving a marker does not make it again. A long `.ogg`
  that is edited takes more space in the package, because it becomes a WAV;
- markers and loop regions are written with their times counted from the cut;
  what the trim removes is dropped;
- the analysis of a trimmed track starts at the cut too: grid, bars and
  sections stay where they sound.

Without an `.oxwave`, the markers and loops written inside a `.wav` (`cue `,
`LIST adtl` and `smpl` chunks, as other audio programs write them) are used.

In the game:

- an `AudioEmitter` with `looping`, `PlaySound { looping: true, .. }` and looping
  music repeat the region chosen in the editor (`play_loop`): the part before it
  plays once, as an intro. Without one, the whole clip repeats;
- an emitter that goes past a marker sends `AudioMarker { entity, clip, name }`,
  again at every turn of a loop. `AudioClip::markers()` lists them.

```rust
fn footsteps(mut markers: MessageReader<AudioMarker>) {
    for marker in markers.read().filter(|marker| marker.name == "step") {
        info!("{} at a step", marker.entity);
    }
}
```

The calculations are in the crate `oxide_wave` (no Bevy, no audio output),
shared by the import and the editor: the sound heard in the editor is the one
the game gets.

- Fade curves: linear, exponential (slow at the quiet end), logarithmic (fast at
  the quiet end), sigmoid. The gain at the two ends is always 0 and 1.
- Normalisation: peak and RMS in dB, or integrated loudness in LUFS (ITU-R
  BS.1770-4 with both gates). The gain never goes above `max_gain`, and it stops
  when the highest sample is 0.1 dB below full scale.
- Zero crossings are those of the mix of the two channels.

### Multithreading

| work | where |
|---|---|
| mixing, effects, spatialization, VU | kira's audio thread (WASAPI through cpal) |
| decoding of short clips | Bevy's asset threads |
| streaming decode | kira's decoding thread |
| positions, doppler, volume, pitch of emitters | `par_iter_mut` on the compute pool |
| starting and stopping voices | serial system, only when something changes |

From the game frame to the audio only commands pass, on lock-free queues.

### Without a sound card

If there is no output device (servers, virtual machines, CI), or with
`OXIDE_AUDIO=silent`, kira's fake backend is used, advanced on every
frame with real time. Mixer, VU, end of voices and state via BRP work
the same, you just hear nothing. The tests run this way.

### In the editor

- Outside Play, emitters with autoplay do not start, as in Unreal. Previews
  and explicit Plays do play.
- Bus pausing (`pause_with_game`) applies only during Play.
- **Attenuation in the viewport** (`crates/oxide_audio/src/radii.rs`), as in
  Unreal: a selected spatial emitter shows two spheres, the inner radius
  (`min_distance`, full volume, light violet) and the outer one
  (`max_distance`, silence, blue). Each sphere is drawn by its outline as the
  camera sees it, plus its three great circles fainter; where a line passes
  behind the geometry it stays visible, thinner and fainter. A ramp from the
  emitter to the outer outline shows how loud the sound is at each distance
  with the chosen falloff curve (bright where it is loud, fading out towards
  silence), with the two radii written in metres. A playing emitter is a
  little brighter. Emitters that are not spatial, or with the `Constant`
  falloff, have no attenuation to show.
- **Dragging the radii**: the outline of each sphere of the selected emitter
  is a handle (the small squares on it show where; the whole outline can be
  grabbed). It turns yellow under the cursor; dragging it changes the
  radius live, with the grid snap when it is on, and the inner radius never
  passes the outer one. The release is one undo step and Details follows;
  Escape during the drag puts the radius back. Handles hide with Show ›
  Transform Gizmo off. The mechanism is generic (`oxide_remote`'s
  `RadiusHandles`): any crate can offer a radius of one of its components.
- **Show › Sound Attenuation** shows the radii of every spatial emitter,
  faint, not only of the selected ones (`viewport.show audio_radii=true`):
  each sphere by its outline and its level ring, which still shows how far
  it reaches when the camera is close to it or inside it (then the outline
  goes round the whole picture). Game View and Play hide them.

## Usage

```rust
use oxide_runtime::audio::prelude::*;

// Music
commands.spawn(AudioEmitter::music("audio/music.ogg"));

// A sound in the world
commands.spawn((
    Transform::from_xyz(2.0, 3.0, 0.0),
    AudioEmitter { looping: true, max_distance: 15.0, ..AudioEmitter::new("audio/fire.ogg") },
));

// A single shot
fn shoot(mut sounds: MessageWriter<PlaySound>, server: Res<AssetServer>) {
    sounds.write(PlaySound::new(server.load("audio/shot.wav"), "SFX").at(Vec3::new(1.0, 0.0, 0.0)));
}

// Game options
fn options(mut mixer: ResMut<AudioMixer>) {
    mixer.set_volume("Music", -12.0);
}
```

## Editor

- **Audio Mixer** (panel, tab next to the Content Browser): one channel per
  bus with a fader (-60…+12 dB), stereo VU (bar = RMS, tick = peak, green,
  yellow above -12 dB, red above -3 dB), M (mute), S (solo), ⏸ (pause with the
  game), active voices. A click picks the bus: its effects appear below
  (add, remove, parameter sliders). Further below, the scene's emitters
  with ▶/■, clip, bus, distance from the listener and doppler ratio.
  "+ Bus" adds a bus under the selected one, "Save Mixer" writes the file
  (the dot shows unsaved changes), "Stop Previews" stops the
  previews. The state is re-read ten times a second.
- **Content Browser**: "Audio" filter; sounds have a ▶/■ button on the
  tile; a double click opens the waveform editor. The preview, with the edits
  of the clip, is played by the editor itself with kira: the game is not needed. A
  sound dragged into the viewport becomes an Audio Emitter with that clip; a
  double click on an `.oxmixer` opens the Audio Mixer.
- **Waveform editor** (double click on a sound): the waveform of each channel,
  with the ruler in seconds or frames. The wheel zooms, the right button
  pans, the strip below shows the whole clip. Orange handles trim, yellow ones set the
  fades, markers are on the ruler (double click to add one) and loop regions
  right below it. Cuts snap to the zero crossings. The panel on the right has the
  numbers, the fade curves, the normalisation and the measures before and after
  the edits: LUFS, loudest 400 ms, sample peak, RMS, clipped samples, DC offset,
  zero crossings. Space plays the edited sound from the cursor, M adds a
  marker, L a loop region from the selection, T trims to the selection, `[` and
  `]` trim at the cursor, F fits the view. "Export WAV…" writes a new file, mono
  or stereo, 16 or 24 bit or 32 bit float, with markers, loops and title;
  "Reimport From…" puts another file in the place of the clip and keeps the edits.
- **Add › Audio Emitter** (menu, palette, `entity.create` with
  `audio_emitter`): a spatial emitter without a clip, to be picked
  in the inspector.
- **Attenuation**: selected spatial emitters show the radius of full
  volume and that of silence, which can be dragged in the viewport (see
  "In the editor" above); Show › Sound Attenuation shows them for every emitter.

### Control API (version 7)

`audio.state`, `audio.set_bus`, `audio.add_bus`, `audio.remove_bus`,
`audio.set_effects`, `audio.save_mixer`, `audio.emitter` and `audio.play`
pass the BRP methods below on to the game. `audio.stop` stops the clips played
by the game and the editor's preview. `audio.preview { "path" }` plays a sound
from the Content in the editor; with `{ "stop": true }` it stops it.

`wave.show`, `wave.edit`, `wave.play`, `wave.export`, `wave.reimport` and
`wave.list` drive the waveform editor (parameters in `oxide editor help`):

```powershell
oxide editor wave.edit path=audio/hit.wav trim_start=0.12 'fade_out={"seconds":0.4,"curve":"sigmoid"}' 'normalize={"mode":"lufs","target":-16}' --port 17803
oxide editor wave.edit path=audio/hit.wav 'add_loop=[0.5,1.8]' name=body play_loop=body --port 17803
oxide editor wave.export path=audio/hit.wav to=audio/hit_short.wav channels=1 --port 17803
```

```powershell
oxide editor audio.state --port 17803
oxide editor audio.set_bus bus=Music volume_db=-12 --port 17803
oxide editor audio.preview path=audio/step.wav --port 17803
```

## BRP (`oxide.audio.*`)

Names and parameters are in `oxide_protocol::audio`.

| method | parameters | response |
|---|---|---|
| `oxide.audio.state` | — | `AudioState`: backend, sample rate, listener, buses with peak/RMS in dBFS and voices, emitters (position, distance, doppler, error), total voices, pause |
| `oxide.audio.set_bus` | `{ bus, volume_db?, muted?, solo?, pause_with_game?, parent? }` | the bus |
| `oxide.audio.add_bus` | `{ name, parent? }` | the bus |
| `oxide.audio.remove_bus` | `{ bus }` | `{ removed: [...] }` (custom buses only, with their children) |
| `oxide.audio.set_effects` | `{ bus, effects: [BusEffect] }` | the bus |
| `oxide.audio.save_mixer` | `{ path? }` | `{ path, file }` |
| `oxide.audio.emitter` | `{ entity, action: "play" \| "stop" }` | — |
| `oxide.audio.play` | `{ clip, bus?, position?, volume_db?, looping? }` | `{ voice }` |
| `oxide.audio.stop_previews` | — | `{ stopped }` |
