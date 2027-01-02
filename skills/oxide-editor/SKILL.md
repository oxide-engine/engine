---
name: oxide-editor
description: Drive the OxideEngine editor from the command line with `oxide editor <method>`. Use it to look at or change the open level (entities, components, fields), create and open assets, start and stop Play, press the keys and the mouse of the running game, read the Output Log, take screenshots of the editor, or check that a change works in the running game. Use it whenever you work on an OxideEngine project (a folder with a `.oxideprj` file).
---

# Driving the OxideEngine editor

The OxideEngine editor can be driven from the command line: every action of the mouse
has a method you call with `oxide editor <method>`. The answer is always JSON. Work
through these methods instead of editing level files (`.scn.ron`) by hand while the
editor is open: the editor keeps undo, the Outliner and the game in step.

## The editor and the game

The editor and the game are two programs. The editor builds the game from the
project's Rust code (`src/`, `Cargo.toml`) and shows it in the viewport. A change to the
Rust code rebuilds and restarts the game. A change to a file in `Content/` (levels,
materials, Tarsia scripts, textures) is imported again and reloaded in the running
game without restarting it.

## Finding what exists

The list of methods changes with the engine version. Ask the editor:

```powershell
oxide editor help            # every method with its parameters
oxide editor command.list    # the editor commands (menus, shortcuts), for command.run
```

`oxide --help` lists the other commands of `oxide` (assets, import, packaging, Tarsia,
materials, music tracks).

## Calling a method

Parameters are `key=value` pairs (the value is read as JSON when it is valid JSON,
otherwise as a string) or one JSON object:

```powershell
oxide editor entity.select name=Cube
oxide editor entity.set_field entity=42 component=bevy_transform::components::transform::Transform path=.translation.z value=2.5
oxide editor entity.set_field '{"entity": 42, "component": "…", "path": ".translation", "value": [1, 0, 0.5]}'
```

### Which editor answers

Without `--port`, `oxide editor` talks to the editor that started last on this
computer (or to the port in `OXIDE_EDITOR_CONTROL_PORT`). If the user already has the
editor open on this project, use that one. To start your own, give it a port of its
own and use the same port on every call, so you never drive someone else's editor:

```powershell
oxide editor launch --project <project folder> --port 47900
oxide editor wait --port 47900
oxide editor editor.status --port 47900
oxide editor editor.quit --port 47900
```

Start `oxide editor launch` detached, with its output going to a file: reading it
through a pipe can hang. Stop editors you started with `editor.quit`, never by killing
every process with the same name.

### Waiting for the game

After a change that rebuilds the game, run `oxide editor wait`: it returns when the game
built from the current code shows the level. Until then the previous game stays on
screen. The first build of a new project can take 15 minutes or more; later ones are
much faster. `wait` gives up after two minutes, and what you try after that runs in the old
game: give it the time the build needs, and check that it succeeded.

```powershell
oxide editor wait --timeout 1800
```

## Everyday methods

| Goal | Methods |
|---|---|
| State of the editor, game and selection | `editor.status` |
| See the editor | `editor.screenshot path=<file.png>` (screenshots of the desktop show the editor as a plain grey window) |
| Read errors and messages | `log.read`, `log.read min_level=warn` |
| Entities of the level | `entity.list`, `entity.select`, `entity.components entity=<id>` |
| Rename, group, copy | `entity.rename`, `entity.reparent`, `entity.duplicate`, `entity.delete`, `folder.create`, `folder.move_entities` |
| Change a value, as in Details | `entity.set_field`, `entity.reset_field`, `edit.undo`, `edit.redo` |
| Add things | `entity.create kind=cube`, `component.types`, `component.add`, `content.spawn path=<glTF>` |
| Where the player starts | `entity.create kind=player_start`; its `actor` field names the Actor (`.oxactor`) the player is made from |
| Save and open levels | `scene.save path=<levels/x.scn.ron>`, `level.open path=<levels/x.scn.ron>`, `level.current` |
| Actors: objects made once and placed many times (`.oxactor`, or declared in the game's code; the engine has some) | `actor.list`, `content.spawn path=<actor>`, `actor.create path=<x.oxactor> entities=[…]`, `actor.tree entity=<id>`, `actor.reset`, `actor.unpack` |
| Edit an Actor in its window | `actor.open path=<x.oxactor>`, `actor.add`, `actor.move`, `entity.set_field` on its objects, `actor.save` |
| Assets in `Content/` | `content.list`, `content.search text=<words>`, `content.create kind=<kind> name=<name>`, `asset.open path=<path>` |
| Play | `play.start`, `play.stop`, `play.eject`, `play.possess`; keys and mouse of the game below |
| Collision of a model | `mesh.collision.get`, `mesh.collision.set`, `mesh.collision.regenerate` |
| Play with others | `play.players players=3 network=far`, then `play.start`; `player=2` on `play.key`, `play.mouse` and `game.brp` speaks with the game of another player; `net.status` says who is in and how late they are |
| Watch the level run without the player | `play.simulate`: you keep the camera of the editor; `play.possess` enters the game, `play.stop` ends |
| Paint vertex colors | `paint.fill color=[0,0,0,1]`, `paint.stroke points=[[x,y,z]] radius=0.6 color=[1,0,0] strength=1`, `paint.tool view=red` to look; the material reads them with the Vertex Color node |
| Paths of characters | `viewport.show navmesh=true colliders=true` draws the map they walk on and what makes it |
| Settings of the project and of the editor | `project.settings`, `project.set`, `project.start_level`, `preferences.list`, `preferences.set` |
| Console variables and commands of the game | `cvar.list prefix=<text>`, `cvar.set name=<name> value=<value>`, `console.run line="stat fps"` |
| How long a frame takes | `viewport.stats`, `profiler.snapshot`, `profiler.capture frames=120` |
| Make the game to give to others | `project.package`, then `project.package_status` until it is `done` |
| Run a menu command | `command.run command=<id>` |

### The other areas

These have methods of their own. Read their parameters with `oxide editor help` before the
first call: they are many and they grow with the engine.

| Area | Start from |
|---|---|
| Landscape: relief, layers, plants, roads and rivers along a line | `terrain.list`, `terrain.stroke`, `terrain.layer`, `terrain.sample x=<m> y=<m>` (the height of the ground), `foliage.set`, `foliage.paint`, `spline.edit` |
| Woods, orchards and fences placed by rules (`.oxproc`) | `procedural.nodes`, `procedural.edit`, `procedural.convert` |
| Sky, weather, water, zones with their own mood | `weather.state`, `weather.set preset=rain`, `water.query`, `zone.state` |
| Materials (`.oxmat`) as graphs, and their instances | `material.node_types`, `material.new`, `material.set`, `material.assign` |
| Effects, interface, texts in more languages, sounds, music | `effect.set`, `ui.set`, `strings.set`, `wave.edit`, `music.state` |
| Animation of characters (`.oxanim`): graph of the pose, state machines, blend spaces, motion matching (`docs/motion-matching.md`) | `animation.graph`, `animation.edit` (its op `add_clips` takes the animations of another file), `animation.open place=<Body/Fall>`, `animation.preview` (`steer` sends a character with motion matching around), `animation.inspect` (states, weights and curves of a character while it plays) |
| Add-ons of the editor and what they do | `addon.list`, `command.list` (theirs have `args`), `command.run command=<addon>.<id> <arg>=… wait=true`, `task.list`, `task.wait`, `addon.view` / `addon.event` (their panels as data). Installing and accepting licences is for the user: `addon.open` shows the question |
| Characters that decide by themselves | `ai.debug`, `ai.query.run` |
| Large levels, loaded in tiles around who looks | `world.state`, `world.go x=<m> y=<m>`, `world.why name=<entity>` (why it is or is not loaded) |
| The history of the project | `git.status`, `git.commit` (only when the user asks) |

Paths of assets are relative to the project's `Content/` folder, with forward slashes:
`levels/main.scn.ron`, `scripts/door.ox`.

## During Play

Play the game as a person would: keys, mouse, text and gamepad go to the running game only,
never to the user's own keyboard and pointer. Each call answers when it is over.

```powershell
oxide editor play.start
oxide editor play.key key=KeyW seconds=1.5          # hold W; without seconds it is a tap
oxide editor play.key key=ShiftLeft press=down      # held until press=up or play.release
oxide editor play.mouse by=[300,0] seconds=0.5      # look right, in a game that holds the mouse
oxide editor play.mouse button=Left                 # shoot
oxide editor play.mouse at=[640,360] button=Left    # click a menu, in the pixels of editor.screenshot
oxide editor play.text text=Ann
oxide editor play.gamepad axis=LeftStickX value=1 seconds=1
oxide editor play.release                           # let go of everything
oxide editor play.stop
```

For something that needs exact times (a jump while running) send it as one
`play.sequence`, whose `steps` run one after the other with the times kept by the game:

```powershell
oxide editor play.sequence '{"steps": [{"do": "key", "key": "KeyW", "press": "down"}, {"do": "wait", "seconds": 0.5}, {"do": "key", "key": "Space"}, {"do": "wait", "seconds": 1}, {"do": "key", "key": "KeyW", "press": "up"}]}'
```

These methods do not move the pointer of the computer: what depends on it (where it is after
a real click on Play, going back to the editor with Shift+F1) is for the user to try. Say so
instead of calling it tested.

To read or change what the game holds in memory, use the Bevy Remote Protocol:

```powershell
oxide editor game.brp method=world.query params='{"data": {"components": ["bevy_transform::components::transform::Transform"]}}'
oxide editor game.brp method=world.get_components params='{"entity": 42, "components": ["…"]}'
oxide editor game.brp method=world.mutate_components params='{"entity": 42, "component": "…", "path": ".translation.x", "value": 3.0}'
```

Play works on a copy: `play.stop` puts the level back as it was, and changes made during
Play with it.

## How the picture looks

Find out what is there before you change it: `render.state` lists the cameras, the settings,
the lights, the probes and the fog volumes of the level.

```powershell
oxide editor render.state
oxide editor cvar.list prefix=r.shadows             # what can be tuned, with help and ranges
oxide editor cvar.set name=sg.shadows value=Ultra   # a quality level for a whole group
oxide editor cvar.reset name=sg.shadows
oxide editor viewport.view_mode mode=unlit          # the colours without the light
```

- **Where a choice belongs.** The look of a level (exposure, tone curve, fog, how far the sun
  casts) goes in the level: its `RenderSettings`, its sky, its lights. Console variables are
  the quality of the machine that plays: a value set from the console lasts for the session
  (with `save=true` it stays on this computer), and a level must not count on it.
- **Shadows of the sun.** From the Medium level of the shadows up they are virtual shadow maps:
  as fine as the screen at any distance, with nothing to set. `viewport.view_mode
  mode=virtual_shadow.mask` shows the shadow by itself, `virtual_shadow.cache` what is drawn
  again; `cvar.set name=r.shadows.virtual value=0` goes back to the cascades, to compare. With
  those (at Low, or on a card without Virtual Geometry) the level says how far shadows reach, in
  the last bound of the Cascade Shadow Config of the light. Plants of
  the landscape cast shadows when `cast_shadows` is on: turn it on for grass and flowers too,
  `foliage.set name=Grass cast_shadows=true`. How far each one casts goes with its height.
- **Dark rooms.** With global illumination a surface gets only the sky it sees: a room far from its
  windows is dark. Try automatic exposure and lamps first; `global_illumination.sky_leaking` of the
  `RenderSettings` (0.05) lifts everything the sky does not reach, evenly.
- **Blurred or flickering detail.** The default of the templates is TSR, which draws fewer
  pixels and fills in the rest from the frames before. `r.temporal_sharpness` makes it sharper
  or softer. AMD's FSR 3.1 is the other choice of that kind: `anti_aliasing: Fsr` in the
  `RenderSettings`, `viewport.quality anti_aliasing=fsr` for the view. To know whether it is the cause, look once with `viewport.quality anti_aliasing=off`,
  then put it back with `anti_aliasing=scene`.
- **Comparing two pictures.** Hold time with `sim.set_paused paused=true`, or the wind, the
  clouds and the exposure change between one and the other. Change one thing, wait a few
  seconds for the light to settle, take `editor.screenshot`, and look at the picture before
  you say it is better.
- **Times.** `viewport.stats` and `profiler.snapshot`, with the same view and nothing else
  using the graphics card. A second editor or game doubles them.

## A game without the editor

A game that runs on its own, a packaged one too, is driven with `oxide game` (JSON replies,
except for `run`, which prints the text of the console):

```powershell
oxide game launch <game.exe> --port 4242
oxide game window mode=fullscreen --port 4242
oxide game run r.screen_percentage 80 --port 4242
oxide game world.query '{"data": {"components": ["bevy_transform::components::transform::Transform"]}}' --port 4242
```

A packaged game (Shipping) listens only when it is started this way.

It reads the imported copies of the files in `Content/`. The editor makes them by itself while
it is open; with the editor closed, run `oxide import` after you change a file by hand, or the
game keeps showing the old one.

## Axes and units

OxideEngine uses the same axes everywhere a number is seen or written: **X forward, Y
right, Z up, in metres**. A height is `.z`; the ground is the XY plane. A rotation of a
body turns its front, which is its local +X. Cameras and lights look along their local
-Z with +Y on top.

## Checking your work

1. `oxide editor wait` after a change to Rust code, with a `--timeout` long enough.
2. `log.read min_level=warn` after every change: import errors, script errors and
   build errors all end up there.
3. `play.start`, then do with `play.key` and `play.mouse` what the player will do.
4. `editor.screenshot` to see the result, and `entity.components` to read exact values.
   What only a hand can do in a panel is tried with `editor.mouse at=[x,y]` (pixels of the
   screenshot; `to` drags, `clicks` 2) and `editor.key`: the computer's own pointer stays still.
5. `scene.save path=<the level>` when the level should keep the change (`level.current` tells which level is open).

For gameplay scripts in `.ox` files, see the `oxide-tarsia` skill.

These instructions come with the engine and change with it. Opening the project in the editor
brings the copies in the project up to date; `oxide skills update` does it by hand, with
`--user` for those in the home folder.
