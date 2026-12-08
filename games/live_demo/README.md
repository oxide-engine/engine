# Live Demo

![The Live demo playing in the editor](screenshot.png)

A small club that follows the music: the first demo of the Live module of
OxideEngine (`docs/live.md`).

- `src/main.rs` builds the stage as plain data (spheres, a spectrum of
  bars, a point light and a spot light, sparks, height fog) and starts the
  music on the game's music player.
- `Content/live/club.ox` holds the Tarsia patches that move it: `Club`
  (`@persistent`) binds bands and hits of the music, the musical clock and
  a learnt knob to scale, emissive colour, light intensity and colour,
  particles and fog density; `Spectrum` drives the 32 bars; `Filter` closes
  the low-pass of the Music bus with a learnt knob named "Filter"
  (`Bus("Music").low_pass.cutoff_hz`). Double-click it in the Content
  Browser to open it as a graph (Ctrl+Shift+G for the text): during Play the
  nodes show their values and the wires a small oscilloscope.
- `Content/audio/main.oxmixer` is the mixer, with a low-pass on Music for
  the `Filter` patch.
- `Content/audio/live_demo_track.wav` is a synthesised test track (120 BPM,
  eight bars that loop), free to redistribute. Regenerate it with
  `cargo run -p oxide_audio --example gen_live_track`.

The stage is saved as the start level `Content/levels/club.scn.ron` (what
`src/main.rs` spawns); `Content/levels/club_2.scn.ron` is a variant for
trying a runtime level change: during Play,
`oxide editor level.open path=levels/club_2.scn.ron at=next_bar` swaps the
level on the next bar while the music, the clock and the `@persistent`
patch go on (the binds to the missing `Orbit` stay still). Each level can
choose its level patches in the Live panel (the level icon next to each
patch, saved with the level), or with
`oxide editor live.level_patches patches='["Filter"]'`; with none chosen all
of them run. `club_2` chooses `Spectrum` only: after the change the
`Filter` patch stops (and the Music low-pass opens again).

## Run it

In the editor: open `Live Demo.oxideprj`, press Play. Window › Live (Shift+5)
shows the analysis, the clock, the patch with its signals and the
controllers; Details shows the live value of every field a patch drives.

Outside the editor: `cargo run -p live_demo` (or `oxide-dev run games/live_demo`).

Keys while playing: Space taps the tempo, Enter switches the patch on and
off, 1 queues the track again on the next bar, 2 crossfades to it.

## Controllers

- MIDI: `oxide editor live.midi.connect all=true` (or "Connect MIDI" in the
  Live panel), then `oxide editor live.learn name=Intensity` and move a knob:
  the knob drives the brightness of the core.
- OSC: the game listens on UDP port 9000 on this computer (`live.osc_port`,
  `live.osc_lan` to listen on the network); `osc.get("/address")` in a patch.

A patch edited outside the editor reaches the running game when it is saved
from the editor's script view, or with `oxide.tarsia.reload` through
`oxide editor game.brp`.

## Driving it from the command line

```powershell
oxide editor live.state
oxide editor live.clock bpm=128
oxide editor live.clock.tap
oxide editor music.queue path=audio/live_demo_track.wav at=next_bar bpm=120
oxide editor live.patch.set patch=Club enabled=false
```
