# Gameplay Demo

Collect the 8 coins of the arena in 150 seconds without being caught by the red
guards (state machine: patrol, chase, return) or by the purple
hunter, who walks the arena on the navmesh with a behavior tree and chases
you when he sees you. You have 3 lives; after a capture you respawn in the centre,
invulnerable for 2.5 s. It uses the whole Oxide gameplay framework (see
`docs/gameplay-framework.md`); the interface is in English.

| Action | Keyboard | Gamepad |
|---|---|---|
| Move | WASD or arrows | left stick or d-pad |
| Jump | Space (remappable from the pause menu) | A (South) |
| Pause | Esc | Start |
| New game | R | Select |
| Confirm / back in menus | Enter, Space / Esc | A / B |
| Quick save / quick load | F5 / F9 | |

## Development

```powershell
cargo run -p gameplay_demo
```

```powershell
.\target\debug\oxide-dev.exe run games/gameplay_demo
```

With `oxide-dev run` every save recompiles and restarts the game: positions,
collected coins, score and game state stay (see `docs/gameplay.md`).

In the editor (the game path must be absolute: the editor does not find a relative one):

```powershell
.\target\debug\oxide.exe editor launch --game "$PWD\target\debug\gameplay_demo.exe"
```

## Structure

- `src/game.rs`: rules (movement and jump, coins, guards, lives, new
  game), with tests that run without a window (`cargo test -p gameplay_demo`).
- `src/hunter.rs`: the hunter (navmesh, behavior tree, sight with raycast).
- `src/level.rs`: level entities and the camera that follows the player.
- `src/anim.rs`: the animated player, the mannequin of Quaternius's Universal Animation
  Library (CC0, `Content/characters/mannequin/Mannequin.glb`)
  with the state machine `Content/characters/mannequin/player.oxanim`:
  idle/walk/run/sprint from the character controller's speed,
  jump in three phases, hit (additive layer), death, victory wave,
  head that follows the nearest threat; footsteps sound from the events of the
  clips (see `docs/animation.md`). The model is seen when the game has the
  project's assets: in the editor with `--project games/gameplay_demo`.
- `src/input.rs`: input actions and contexts.
- `src/ui.rs`: HUD and menus.
- `Content/ai/hunter.bt.ron`, `Content/ai/guard.fsm.ron`: the AI in RON.

Components and resources are `Reflect`: they show up in the editor's inspector, are
saved, and are read and written via BRP.

**Simulated input.** The framework's BRP methods drive the game from outside:

```json
{"jsonrpc": "2.0", "id": 1, "method": "oxide.gameplay.state", "params": {"command": "start"}}
{"jsonrpc": "2.0", "id": 2, "method": "oxide.input.inject", "params": {"action": "move", "value": [-1.0, 0.0]}}
```

Saves and bindings live in `%LOCALAPPDATA%\Gameplay Demo\` (`saves\`,
`input.ron`).

## Packaging

The folder is also an Oxide project (`Gameplay Demo.oxideprj`, assets in `Content/`, empty
for now); the executable's metadata is in `Gameplay Demo.oxideprj`.

```powershell
.\target\debug\oxide.exe package --project games/gameplay_demo --game games/gameplay_demo
```

The result goes in `Build/`. The shipped game has no console and writes its log to
`%LOCALAPPDATA%\Gameplay Demo\logs\game.log`.
