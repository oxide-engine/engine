# {{title}}

Made from the **Blank** template of OxideEngine: an empty level with a camera,
a sun and the sky, and the smallest game code.

- [`Content/levels/main.scn.ron`](Content/levels/main.scn.ron): the level the game starts with
  (`[game] start_level` in the `.oxideprj` file). Open the project in the
  editor and build the world there.
- [`src/main.rs`](src/main.rs): the game. Add gameplay as Bevy components and systems; a
  component with `#[derive(Component, Reflect)]` and
  `#[reflect(Component, Default)]` shows up in the editor's Add Component
  menu and is saved in levels.

Run it with hot-restart, outside the editor:

```powershell
oxide-dev run .
```

`oxide new --template <id>` makes projects from the other templates
(`oxide templates` lists them).
