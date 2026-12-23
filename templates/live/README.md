# {{title}}

Made from the **Live** template of OxideEngine: real-time visuals that follow
the music, for clubs, concerts and installations (`docs/live.md` in the
engine). The project opens on an EDM level whose effects follow the
structure of its track; the other levels show the rest of the Live module.

| Level | What it shows |
|---|---|
| [`levels/night_away.scn.ron`](Content/levels/night_away.scn.ron) (start) | EDM: build-ups, drops and breaks of "Dance the Night Away II" drive strobes, embers, moving heads, lasers, fog flashes and the camera |
| [`levels/prologue.scn.ron`](Content/levels/prologue.scn.ron) | EDM on "Electro Prologue" |
| [`levels/club.scn.ron`](Content/levels/club.scn.ron), `club_2.scn.ron` | A small club moved by bands, hits and the musical clock |
| [`levels/stage.scn.ron`](Content/levels/stage.scn.ron) | A virtual stage: moving spots, wash, LED bar, projector, LED wall, laser, DMX |
| [`levels/garden.scn.ron`](Content/levels/garden.scn.ron) | A Gaussian splat bouquet that breathes with the music |

Press Play in the editor: each EDM level starts its own track. Window ›
Live (Shift+5) shows the analysis, the clock and the patches; Window ›
Track Timeline shows the track with its beat grid and sections.

## The club

- [`src/main.rs`](src/main.rs) builds the stage as plain data (spheres, a spectrum of
  bars, a point light and a spot light, sparks, height fog) and starts the
  music on the game's music player.
- [`Content/live/club.ox`](Content/live/club.ox) holds the Tarsia patches that move it: `Club`
  (`@persistent`) binds bands and hits of the music, the musical clock and
  a learnt knob to scale, emissive colour, light intensity and colour,
  particles and fog density; `Spectrum` drives the 32 bars; `Filter` closes
  the low-pass of the Music bus with a learnt knob named "Filter"
  (`Bus("Music").low_pass.cutoff_hz`). Double-click it in the Content
  Browser to open it as a graph (Ctrl+Shift+G for the text): during Play the
  nodes show their values and the wires a small oscilloscope.
- [`Content/audio/main.oxmixer`](Content/audio/main.oxmixer) is the mixer, with a low-pass on Music for
  the `Filter` patch.
- [`Content/audio/live_demo_track.wav`](Content/audio/live_demo_track.wav) is a synthesised test track (120 BPM,
  eight bars that loop), free to redistribute, made by an example of the
  engine: `cargo run -p oxide_audio --example gen_live_track`.
- [`Content/audio/dance_the_night_away_ii.ogg`](Content/audio/dance_the_night_away_ii.ogg) and
  [`Content/audio/electro_prologue.ogg`](Content/audio/electro_prologue.ogg) are the music of the EDM levels
  (CC BY 4.0, see below).

The club is saved as [`Content/levels/club.scn.ron`](Content/levels/club.scn.ron) (what `src/main.rs`
spawns); [`Content/levels/club_2.scn.ron`](Content/levels/club_2.scn.ron) is a variant for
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

In the editor press Play. Outside the editor, with hot-restart:
`oxide-dev run .`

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

## Microphone and line-in

The line-in is off in a new project. Turn it on in the Live panel, section
Line In, or for the whole project in its `.oxideprj`:

```toml
[cvars]
"a.line_in.enabled" = true
```

The system's default input then plays on the "Line In" bus, analysed like
the others and not heard unless Monitor is on. The `Voice` patch in
`Content/live/club.ox` lights the satellites with your voice and claps
while the music is stopped (Live panel › Stop Music, or `oxide editor
music.stop`). Choose the input in the Live panel, section Line In, or

```powershell
oxide editor live.line_in
oxide editor live.line_in.set device=Snowball gain_db=24
oxide editor live.line_in.set "device=Loopback: Speakers"
```

A `Loopback:` device listens to what an output plays, music from another
program for example; "Tempo from the line-in" makes the clock follow it.
`live.midi_clock_out` sends the clock to a MIDI port (Live panel ›
Controllers › Clock out).

## Driving it from the command line

```powershell
oxide editor live.state
oxide editor live.clock bpm=128
oxide editor live.clock.tap
oxide editor music.queue path=audio/live_demo_track.wav at=next_bar bpm=120
oxide editor live.patch.set patch=Club enabled=false
```

## The stage

[`Content/levels/stage.scn.ron`](Content/levels/stage.scn.ron) is a virtual stage (`docs/live.md`, "Phase 3
decisions"): two moving spots, a wash and an LED bar on a truss, a video
projector throwing the test card on the back wall, an LED wall showing what
the audience camera sees, and a laser above the stage with a forbidden zone
over the audience. [`Content/live/stage.ox`](Content/live/stage.ox) moves it with the music: the spots
sweep and change colour, the wash breathes with the mids, the projector and
the wall flash on the kicks, the laser changes shape every four bars.

Open it from the Content Browser (or `oxide editor level.open
path=levels/stage.scn.ron`) and press Play. The laser draws only once armed:
Live panel › Arm Lasers, or

```powershell
oxide editor live.laser.arm armed=true
```

F12 (or the red button in the Live panel, or `oxide editor live.laser.stop`)
blanks every laser at once. [`Content/live/lasers/cube.ild`](Content/live/lasers/cube.ild) is an ILDA file
(a turning cube, 36 frames) to try the ILDA source of a laser.

DMX: the fixtures listen for Art-Net on port 6454 and sACN on 5568 on this
computer, all on universe 1: Spot L at channel 1, Spot R at 12 (Moving
Spot, 11 channels each), Front Wash at 23 (Moving Wash, 11 channels), LED
Bar at 34 (LED Bar 8, 26 channels). A console such as QLC+ drives them as
soon as it sends; the patch still wins on the attributes it binds. The patch
leaves the wash's pan and tilt free, so without a console try

```powershell
oxide editor live.dmx.inject universe=1 start=23 values=[40,0,190,0]
oxide editor live.dmx universe=1
oxide editor live.dmx.config output=art_net
```

The first line turns the wash to the left and down, the second reads the
universe back, the third sends what the fixtures show as Art-Net (to
127.0.0.1 unless `output_address` says otherwise).

The Live panel shows the DMX ports and a monitor of every universe.

## Outputs and show mode

[`Content/live/outputs.ron`](Content/live/outputs.ron) holds two outputs (`docs/live.md`, "Phase 4
decisions"), Left and Right: two borderless 640 × 360 windows side by side
on the primary monitor, each showing one half of a wide picture of the main
camera, with a 10 % overlap softened by an edge blend, as two projectors
would be set up on a wall.

Window › Outputs (Shift+6) lists them. Open Outputs shows the two windows;
select one, press Calibrate and drag the handles on its window (arrows nudge,
Shift ×10, Tab picks the next handle, Ctrl+Z undoes, Esc ends). Start Show
(Alt+Shift+P) plays with every output in place, Stop ends it; Launch Without
Editor runs the game on its own in show mode. Record saves an MP4 of an
output in `Saved/Recordings`; Spout › Send As shares it with other programs.

```powershell
oxide editor live.outputs.open open=true
oxide editor live.outputs.warp output=Right corner=1 x=0.95 y=0.05
oxide editor live.outputs.record output=Left record=true
oxide editor live.outputs.record output=Left record=false
oxide editor show.start
oxide editor show.stop
```

## The EDM levels: effects on the structure of the track

Two levels follow the structure of a real track, not only its beats:
[`Content/levels/night_away.scn.ron`](Content/levels/night_away.scn.ron) plays "Dance the Night Away II" and
[`Content/levels/prologue.scn.ron`](Content/levels/prologue.scn.ron) plays "Electro Prologue" (both 128 BPM).
The import analyses every track offline (`oxide_beat`: tempo, beat grid,
downbeats, energy, sections) into `<track>.oxbeat` next to it, and the
patches `NightAway` and `Prologue` in [`Content/live/edm.ox`](Content/live/edm.ox) read it as
`track.*` (`docs/live.md`, "Track analysis"):

- **build-up**: the strobe bar flashes 1, 2, 4 then 8 times a beat, embers
  rise from the floor, the moving heads close on the centre and the camera
  moves in (`track.drop_ramp(32)`, 0 → 1 over the eight bars before a drop);
- **drop**: a burst of sparks, a white flash in the fog, lasers, a new
  colour, the heads sweep fast and the camera jumps back (`track.on_drop()`,
  `track.is(Drop)`);
- **intro, breaks, outro**: slow and dim, one colour per section.

Each level starts its own track when it runs (`LevelMusic` on its Live
Settings entity, in the editor at Play) and runs only its patch. The lasers
draw once armed (Live panel › Arm Lasers). Window › Track Timeline shows the
track with its beat grid and sections; drag a section marker to correct it
(saved in the `manual` block of the `.oxbeat`, kept on reimport), or from a
terminal:

```powershell
oxide track show audio/electro_prologue.ogg
oxide track edit audio/electro_prologue.ogg move_bar=44 to_bar=46
oxide editor track.analysis path=audio/dance_the_night_away_ii.ogg
```

Detected sections (bars count from the first downbeat):

| Track | Tempo | First downbeat | Sections |
|---|---|---|---|
| Dance the Night Away II | 128.00 BPM | 1.090 s | Intro 0:00, Build-up 0:16.1, Drop 0:31.1, Build-up 0:57.3, Drop 1:01.1, Break 1:31.1, Build-up 1:49.8, Drop 2:04.8, Break 2:34.8, Build-up 2:42.3, Drop 2:49.8, Outro 3:19.8 |
| Electro Prologue | 128.00 BPM | 0.040 s | Intro 0:00, Build-up 0:22.5, Drop 0:30.0, Break 1:15.0, Build-up 1:22.5, Drop 1:30.0, Outro 2:30.0 |

Music: "Dance the Night Away II" by JMHBM (Beat Mekanik) and "Electro
Prologue" by tcarisland, both CC BY 4.0: sources and changes in
`Content/audio/*.LICENSE.md`.

## The garden: Gaussian splats

[`Content/levels/garden.scn.ron`](Content/levels/garden.scn.ron) holds a Gaussian splat capture of a bouquet,
[`Content/splats/flowers.spz`](Content/splats/flowers.spz) (100 000 Gaussians, "3D gaussian model of a
bouquet of flowers" by Jean-Eudes Marvie, CC BY 4.0: source and changes in
[`Content/splats/flowers.LICENSE.md`](Content/splats/flowers.LICENSE.md)). The `Garden` patch in
[`Content/live/garden.ox`](Content/live/garden.ox) moves it with the music: the Gaussians swell on the
kick, the cloud bursts open a little on every hit, shimmers with the hats,
glows with the mids and turns once every 32 beats (`docs/splatting.md`).

Open the level from the Content Browser (or `oxide editor level.open
path=levels/garden.scn.ron`) and press Play. Any `.ply` or `.spz` dropped in
`Content` can be dragged into the level the same way; try the deformations
from the command line while it plays:

```powershell
oxide editor splat.list
oxide editor live.patch.set patch=Garden enabled=false
```
