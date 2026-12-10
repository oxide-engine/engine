# {{title}}

Made from the **Landscape** template of OxideEngine: a 512 m valley with grass
and pines, explored on foot.

| Input | Action |
|---|---|
| W A S D | walk |
| Shift | run |
| Space | jump |
| Mouse | look around |
| Shift+F1 (editor), Esc (game) | free the mouse; click to capture it again |

- `Content/terrains/valley.oxterrain`: the terrain, with its ground layers
  (`Content/ground/`) and foliage (`Content/foliage/`). Sculpt it, paint it
  and change the foliage with the Landscape panel of the editor.
- `Content/levels/main.scn.ron`: the level: the terrain, the sun, the sky,
  the **Player** (`FirstPersonController`) and the **Camera**
  (`FirstPersonCamera`). The controllers come with the engine
  (`oxide_runtime::gameplay::character`) and are tuned in the Details panel.
- `src/main.rs`: the game; it only starts without a main menu.

The terrain, its textures and the plants were generated from scratch for
OxideEngine: CC0.

Run it with hot-restart, outside the editor: `oxide-dev run .`
