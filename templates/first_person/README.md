# {{title}}

Made from the **First Person** template of OxideEngine: walk, run, jump and
look around through the player's eyes on a simple level with blocks, steps,
a ramp, crates to push, a door, a moving platform and a jump pad.

| Input | Action |
|---|---|
| W A S D | walk |
| Shift | run |
| Space | jump |
| Mouse | look around |
| Shift+F1 (editor), Esc (game) | free the mouse; click to capture it again |

- [`Content/levels/main.scn.ron`](Content/levels/main.scn.ron): the level. The **Player** is an Actor of the engine
  with a `FirstPersonController` (speeds, jump, eye height) and the **Camera** a
  `FirstPersonCamera` (mouse sensitivity): both come with the engine
  (`oxide_runtime::gameplay::character`) and are tuned in the Details panel.
  Every block is a cube shape with a static collider: duplicate, move and
  scale them in the editor.
- [`Content/props/crate.oxactor`](Content/props/crate.oxactor): the crate, an Actor. Double-click it to change it: every
  crate of the level changes. Drag it from the Content Browser to place another one.
- **Door**, **Moving Platform**, **Jump Pad** and the coins (**Pickup**) are Actors that come with the engine: find them
  in the Add menu, change them in Details.
- [`src/main.rs`](src/main.rs): the game; it only starts without a main menu. Add gameplay
  as components and systems.

Run it with hot-restart, outside the editor: `oxide-dev run .`
