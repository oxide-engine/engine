# {{title}}

Made from the **First Person** template of OxideEngine: walk, run, jump and
look around through the player's eyes on a simple level with blocks, steps and
a ramp.

| Input | Action |
|---|---|
| W A S D | walk |
| Shift | run |
| Space | jump |
| Mouse | look around |
| Shift+F1 (editor), Esc (game) | free the mouse; click to capture it again |

- [`Content/levels/main.scn.ron`](Content/levels/main.scn.ron): the level. The **Player** entity has a
  `FirstPersonController` (speeds, jump, eye height) and the **Camera** a
  `FirstPersonCamera` (mouse sensitivity): both come with the engine
  (`oxide_runtime::gameplay::character`) and are tuned in the Details panel.
  Every block is a cube shape with a static collider: duplicate, move and
  scale them in the editor.
- [`src/main.rs`](src/main.rs): the game; it only starts without a main menu. Add gameplay
  as components and systems.

Run it with hot-restart, outside the editor: `oxide-dev run .`
