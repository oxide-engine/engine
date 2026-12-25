---
name: oxide-editor
description: Drive the OxideEngine editor from the command line with `oxide editor <method>`. Use it to look at or change the open level (entities, components, fields), create and open assets, start and stop Play, read the Output Log, take screenshots of the editor, or check that a change works in the running game. Use it whenever you work on an OxideEngine project (a folder with a `.oxideprj` file).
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
much faster.

## Everyday methods

| Goal | Methods |
|---|---|
| State of the editor, game and selection | `editor.status` |
| See the editor | `editor.screenshot path=<file.png>` (screenshots of the desktop show the editor as a plain grey window) |
| Read errors and messages | `log.read`, `log.read min_level=warn` |
| Entities of the level | `entity.list`, `entity.select`, `entity.components entity=<id>` |
| Change a value, as in Details | `entity.set_field`, `entity.reset_field`, `edit.undo`, `edit.redo` |
| Add things | `entity.create kind=cube`, `component.types`, `component.add`, `content.spawn path=<glTF>` |
| Save and open levels | `scene.save path=<levels/x.scn.ron>`, `level.open path=<levels/x.scn.ron>`, `level.current` |
| Actors: objects made once and placed many times (`.oxactor`, or declared in the game's code; the engine has some) | `actor.list`, `content.spawn path=<actor>`, `actor.create path=<x.oxactor> entities=[…]`, `actor.tree entity=<id>`, `actor.reset`, `actor.unpack` |
| Edit an Actor in its window | `actor.open path=<x.oxactor>`, `actor.add`, `actor.move`, `entity.set_field` on its objects, `actor.save` |
| Assets in `Content/` | `content.list`, `content.search text=<words>`, `content.create kind=<kind> name=<name>`, `asset.open path=<path>` |
| Play | `play.start`, `play.stop` |
| Run a menu command | `command.run command=<id>` |

Paths of assets are relative to the project's `Content/` folder, with forward slashes:
`levels/main.scn.ron`, `scripts/door.ox`.

## During Play

There is no way to press game keys from the command line. Drive the game through the
Bevy Remote Protocol instead: move an entity, or write a component that the game's
controller reads.

```powershell
oxide editor game.brp method=world.query params='{"data": {"components": ["bevy_transform::components::transform::Transform"]}}'
oxide editor game.brp method=world.get_components params='{"entity": 42, "components": ["…"]}'
oxide editor game.brp method=world.mutate_components params='{"entity": 42, "component": "…", "path": ".translation.x", "value": 3.0}'
```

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

## Axes and units

OxideEngine uses the usual axes everywhere a number is seen or written: **X forward, Y
right, Z up, in metres**. A height is `.z`; the ground is the XY plane. A rotation of a
body turns its front, which is its local +X. Cameras and lights look along their local
-Z with +Y on top.

## Checking your work

1. `log.read min_level=warn` after every change: import errors, script errors and
   build errors all end up there.
2. `oxide editor wait` after a change to Rust code.
3. `editor.screenshot` to see the result, and `entity.components` to read exact values.
4. `scene.save path=<the level>` when the level should keep the change (`level.current` tells which level is open).

For gameplay scripts in `.ox` files, see the `oxide-tarsia` skill.
