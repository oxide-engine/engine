# Game UI

The `crates/oxide_ui` crate draws the interfaces of games: menus, HUD, settings, health bars above enemies. Interfaces are **Content files** (`.oxui`), not code: you edit them with the editor's UI Editor and the game reloads them on the fly.

`oxide_runtime` adds it by itself with the `ui` feature, on by default (it requires `gameplay`). You reach it as `oxide_runtime::ui`:

```rust
use oxide_runtime::ui::prelude::*;

// A HUD and a menu from the Content.
commands.spawn_hud("ui/hud.oxui");
commands.open_screen("ui/screens/main_menu.oxui");
```

A screen opened like this is over every one already open.

## The choice: bevy_ui and bevy_ui_widgets

We evaluated the possible routes with Bevy 0.20 (December 2026):

| candidate | status | pros | cons |
|---|---|---|---|
| `bevy_ui` + `bevy_ui_widgets` (Bevy 0.20) | part of Bevy | flex and grid layout (taffy), text with parley, picking, focus, unstyled widgets: button, checkbox, slider, scroll area, scrollbar, tabs, text field, lists, menus, popover, dialog | "headless" widgets: we provide the style and the rest |
| `bevy_feathers` (Bevy 0.20) | part of Bevy, experimental | widgets already styled | built for tools (editor), fixed theme, `bsn!` scenes still unstable |
| `bevy_egui` | external crate | immediate, many widgets | immediate mode: no layout files, programmer-style look, input separate from the game's |
| `bevy_lunex`, `sickle_ui`, `bevy_cobweb_ui` | external crates | sickle and cobweb have layout files | stuck on old Bevy versions or with APIs that change on every release |

**Choice: `bevy_ui` + `bevy_ui_widgets`.**

- They belong to Bevy: the version follows the engine (`=0.20.1`), no separate dependency to update.
- The `bevy_ui` layout is CSS (flexbox and grid): the `.oxui` format describes it almost one to one.
- The "headless" widgets give the right behavior (slider dragging, click, mouse-wheel scroll, editable text with IME and clipboard) and leave the style to us, which comes from themes.
- `bevy_ui` draws in the same pass as the game, over the 3D scene, and is already multithreaded (layout, text, extraction).

`oxide_ui` adds what Bevy lacks: documents and themes from files, data bindings, actions, navigation with input actions, stacked screens, localization, scaling by resolution, UI in the world, preview for the editor.

## The files

| extension | what | where usually |
|---|---|---|
| `.oxui` | a document: widget tree, styles, bindings, actions | `Content/ui/...` |
| `.oxtheme` | a theme: colors, fonts, sizes, style classes | `Content/ui/theme.oxtheme` |
| `.oxloc` | the strings of one language | `Content/ui/locale/<language>.oxloc` |
| `.ttf`, `.otf` | fonts | `Content/ui/fonts/` |

They are RON. The import copies them as they are; when they change, the editor reimports them and the game reloads them (hot reload). The model is in `oxide_protocol::ui`, without Bevy: both the game and the editor use it.

Oxide embeds in the executable the default theme, the Roboto fonts (OFL license), the English and Italian strings and the standard screens. They apply when the Content has no file with the same path: a game launched without a project still works, and a Content file takes the place of the embedded copy. A game embeds its own with `app.embed_ui_file("ui/hud.oxui", include_str!("../Content/ui/hud.oxui"))`.

### `.oxui` document

```ron
(
    theme: "ui/theme.oxtheme",          // optional: without it, the default theme
    styles: { "big": (font_size: 40) }, // document classes
    on_open: [RefreshSaves],            // actions when the screen opens
    on_back: [Resume],                  // actions of the back key (Esc, B)
    root: (
        id: "pause",
        class: ["screen", "dim"],
        children: [(
            class: ["card"],
            children: [
                (kind: Text(text: "@pause.title"), class: ["title"]),
                (id: "resume", kind: Button(text: "@pause.resume"), on_click: [Resume], focus: true),
                (kind: Slider(min: 0, max: 1, step: 0.05), bind: [(path: "GameSettings.audio.music", write: true)]),
            ],
        )],
    ),
)
```

A widget has:

- `id`: a name to find it (game code, `oxide.ui.click`, editor);
- `kind`: the type with its parameters (table below);
- `class`: style classes, in order; the type's class (`button`, `slider`...) applies before all of them;
- `style`: inline style, wins over the classes;
- `bind`: data bindings;
- `on_click`, `on_change`: actions;
- `focus`: takes the focus when the screen opens;
- `children`.

Texts that start with `@` are keys of the string tables (`"@menu.play"`); `@@` is a literal `@`.

### Widgets

| type | parameters | value |
|---|---|---|
| `Panel` | — (flex or grid from the style) | — |
| `Text` | `text` | the text |
| `Image` | `image` (Content), `slice: [left, right, top, bottom]` for the 9-slice | image path |
| `Button` | `text` (may be empty: then the children count) | — |
| `Toggle` | `text` | `bool` |
| `Slider` | `min`, `max`, `step` (0: continuous) | number |
| `ProgressBar` | `min`, `max` | number |
| `TextField` | `placeholder`, `max_length` | text |
| `List` | `source` (list in the data: the first child is the repeated template), `scroll` | — |
| `Dropdown` | `options: [(value, text)]` or `source: "@languages" \| "@resolutions" \| "@quality" \| <path of a list>` | `value` of the option |
| `Tabs` | `tabs` (labels; the children are the pages) | tab index |
| `Window` | `title`, `closable` (the X closes the screen), `draggable` | — |
| `KeyBinding` | `action`, `slot` | — (click: waits for the new key) |

The import converts the PNG and JPEG images of the Content to KTX2: `oxide_ui` loads the imported version by itself.

### Styles and themes

A style has optional fields; missing ones come from the previous classes.

- **Layout**: `display` (`Flex`, `Grid`, `None`), `direction`, `wrap`, `justify`, `align`, `align_self`, `gap`, `width`/`height` (also `min_`/`max_`), `padding`, `margin`, `border`, `position` (`Relative`, `Absolute`), `left`/`right`/`top`/`bottom`, `grow`, `shrink`, `basis`, `overflow` (`Visible`, `Clip`, `Scroll`, `ScrollX`), `z`.
- **Grid**: `columns`/`rows` (`"1fr 2fr 120px auto"`, `"repeat(3, 1fr)"`), `column`/`row` (`"2"`, `"span 2"`, `"1 / 3"`).
- **Look**: `background`, `border_color`, `radius` (1 or 4 values), `outline` and `outline_width`, `color` (text and image tint), `font` (theme name or file), `font_size`, `text_align`, `accent` (fill of sliders and bars, toggle check mark), `track` (track).
- **States**: `hover`, `pressed`, `focus`, `disabled`, `checked` are styles that layer on top of each other in this order.

Sizes are text as in CSS: `"12px"` (or `"12"`), `"50%"`, `"10vw"`, `"10vh"`, `"auto"`, `"$m"` (theme size). `padding`, `margin`, `border` and `gap` accept several values (`"8px 16px"`). Colors: `"#rgb"`, `"#rrggbb"`, `"#rrggbbaa"`, `"rgba(255, 200, 0, 0.5)"`, `"transparent"` or a theme name.

An `.oxtheme` theme:

```ron
(
    colors: { "accent": "#ffd84d", "panel": "#0d0f16d9" },
    fonts: { "default": "ui/fonts/Roboto-Regular.ttf", "bold": "ui/fonts/Roboto-Bold.ttf" },
    sizes: { "m": 12, "radius": 6 },
    styles: {
        "button": (padding: "10px 18px", radius: "$radius", background: "surface", hover: (background: "surface_hover")),
        "title": (color: "accent", font: "bold", font_size: 44),
    },
)
```

The document's theme layers on top of the default one (`crates/oxide_ui/builtin/ui/theme.oxtheme`): you only need to redefine what changes. The internal parts of widgets have their own classes (`dropdown_popup`, `dropdown_option`, `tab`, `tab_bar`, `window_title`, `window_close`, `window_body`, `toggle_box`, `toggle_mark`, `slider_track`, `slider_thumb`).

### Bindings

```ron
bind: [
    (path: "GameSettings.audio.music", write: true),                    // value, both ways
    (to: Text, path: "MatchState.score", format: "@hud.score"),          // "Score {}"
    (to: Text, path: "Score.collected", format: "Monete {} / {Score.total}"),
    (to: Visible, path: "MatchState.result", equals: "Won"),
    (to: Enabled, path: "MatchState.state", equals: "MainMenu", not: true),
    (to: Max, path: "self:Health.max"),
]
```

- **Paths.** `Type.field` is a resource (short or full name of the type); `self:Type.field` is a component of the UI root's entity or of the first ancestor that has it; `player:Type.field` is a component of who plays at this machine or of the character they move (`player:PlayerState.lives_left`, `player:Health.current`): with several players everybody sees their own, also when the window is divided (the root has a `UiPlayer`); `#Name:Type.field` is a component of the entity with that `Name`; `item.field` is the element of a list. Fields follow Bevy's reflection paths (`.0`, `[2]`). The type must be registered (`register_type`) with `#[reflect(Resource)]` or `#[reflect(Component)]`.
- **Targets** (`to`): `Value` (default), `Text`, `Visible`, `Enabled`, `Max`, `Image`, `Background`, `Color`, `Left` (where the widget is across its parent, 0 to 1: a mark on a bar). Several `Visible` (or `Enabled`) bindings on the same widget apply together.
- **Values.** Numbers, `bool`, `String`, enums without data (by variant name), `Option` of these, lists (the length). Writing converts to the field's type: a dropdown writes `"Ultra"` into a `Quality` enum.
- **Text.** `format` has `{}` (the value), `{:.1}` (decimals), `{:date}` (Unix seconds as a UTC date), `{:time}` (seconds as `m:ss`), `{Other.path}`; it can be an `@key`.
- **Cost.** It rereads only if the component changed (Bevy's change tick); texts with other paths are reread every frame.

### Actions

| action | effect |
|---|---|
| `StartMatch`, `Pause`, `Resume`, `TogglePause`, `ToMenu` | `GameFlow` messages of the gameplay framework |
| `Save(slot)`, `Load(slot)`, `SaveNew`, `Delete(slot)`, `RefreshSaves` | saves (`SaveRequest`) |
| `Open(document)`, `Close` | stacked screens |
| `Set(path, value)`, `Toggle(path)` | writes to the data |
| `Rebind(action, slot)`, `ResetBindings`, `Tap(action)` | input: remapping, default bindings, simulated action |
| `SetLanguage(language)`, `SaveSettings` | settings |
| `Event(name)` | `UiEvent` for the game code (message and observer) |
| `Quit` | `AppExit` |

In parameters, `{item.field}` is the field of the list element.

```rust
app.add_observer(|event: On<UiEvent>, mut shop: ResMut<Shop>| {
    if event.name == "buy" { shop.buy(&event.id); }
});
```

## Screens and focus

- `UiRoot` is a data component: a document in the scene, with `layer` (draw order) and `visible`. It is saved in scenes; the editor adds it with Add > UI Root.
- A root with `UiScreen` is a screen: it receives the focus and the back key. `Open` opens another one on top and hides the one below; `Close` goes back and gives the focus back.
- The active screen is the visible, uncovered one with activatable widgets and the highest layer.
- The node tree is a separate entity (`UiTree`) that is rebuilt from scratch when the document, the theme or the length of a generated list changes; the focus returns to the widget with the same address. Other changes (values, texts, states) touch only the components involved.

## Keyboard and gamepad

Navigation uses the input actions of the gameplay framework, in the `ui` context (priority 30, remappable like the others):

| action | default |
|---|---|
| `ui_navigate` | arrows, d-pad, left stick (with repeat) |
| `ui_confirm` | Enter, Space, A |
| `ui_back` | Esc, B |
| `ui_next_tab` / `ui_prev_tab` | PageDown / PageUp, RB / LB |

- The context is on only when a screen is open and when the user is not typing in a field or remapping a key. With the high priority, Enter and Esc do not also reach the game.
- Up and down move the focus to the nearest widget in that direction; right and left change the value of sliders and dropdowns, otherwise they move the focus.
- The focus belongs to `oxide_ui` (`UiFocus`), not to Bevy's `InputFocus`, so the `bevy_ui_widgets` widgets do not react twice. `InputFocus` is used only while typing.
- The focus ring is visible after keyboard or gamepad input; a mouse click hides it.

- A root with `UiMouseOnly` never takes the keys: its buttons are for the mouse, and Space and the arrows stay with the game (the controls of a [Camera Tour](camera-rail.md)).

## Scale, resolution, DPI

`UiScaling` (resource): documents are written for 1920 × 1080 and the UI follows the window (`Fit`: the smaller of the two ratios), regardless of DPI. Other modes: `MatchHeight`, `MatchWidth`, `None` (logical pixels, DPI only). The player multiplies it with `GameSettings.video.ui_scale`.

## UI in the world

`UiWorldAnchor` on the same entity as `UiRoot` puts the UI above a point in the world (the position of the entity or of the first ancestor with `GlobalTransform`, plus `offset`): health bars, names, prompts. The UI follows the point on screen (only `UiTransform`, without redoing the layout), disappears behind the camera or beyond `max_distance` and shrinks with distance. The `self:` bindings read the enemy's components.

```rust
commands.entity(enemy).with_child((UiRoot::new("ui/health_bar.oxui").with_layer(layers::WORLD), UiWorldAnchor::default()));
```

## Localization

- One table per language: `ui/locale/en.oxloc`, `ui/locale/it.oxloc` (`language`, `name`, `strings`). All the ones in the folder are loaded (`UiConfig::locale_dir`).
- The language is `GameSettings.language`; changing it updates all texts immediately.
- A missing key is looked up in English, then its last readable part is shown (`action.quick_save` → `Quick save`).
- The game's tables take precedence over the embedded ones, key by key: you only write your own keys and the standard ones you want to change.

### String table editor

Opening an `.oxloc` opens the table of the whole folder: one row per key, one column per language (the fallback language, `en`, first). Opening another language of the same folder leads to the same document.

- **Cells**: one click to type, Enter or a click outside to confirm, Esc to cancel, Tab and Shift+Tab to move to the next cell. Oxide's standard text (menus, settings) shows in gray-blue until you change it; the arrow that appears on the cell removes the project's translation. The pencil and the trash can on the key rename it or remove it from all languages.
- **Missing**: the keys that are used but not written and the untranslated texts, with what the game would show in their place (the fallback language or the key).
- **Unused**: the project keys that nobody uses; "Remove Unused" removes them all at once. Oxide's standard keys do not count.
- **References**: the panel on the right lists where the selected key is used: UI documents, levels, Tarsia scripts, animations, effects, and the game's Rust code (`src`). A click opens the asset, or the code file in VS Code at the right line. A key built by code (`format!("@action.{name}")`) makes all the keys that start like that count as used.
- **Rename**: on save, the files that use it change too; the ones open with unsaved changes are skipped, with a warning.
- **Translators**: "Export…" writes a UTF-8 CSV (`key,en (English),it (Italiano)`) that Excel opens with the right accents; "Import…" reads it back, even when saved by Excel with a semicolon. Imported translations still need to be saved.
- Undo, redo, save and revert to file work as in the other documents; saving writes only the changed languages and keeps the comments at the top of the files.

Control API (`strings.*`): `state` and `view` (filter, search, selection), `set`, `add_key`, `rename`, `remove` (also `unused: true`), `add_language`, `references`, `export`, `import`, `undo`, `redo`, `save`, `revert`; `strings.list` lists the open tables. The path is that of any `.oxloc` in the folder.

## Player settings

`GameSettings` (`Reflect` resource): language, video (resolution, full screen, vsync, quality, UI scale) and audio (volumes from 0 to 1 for Master, Music, SFX, Voice, UI).

- It is saved in `%LOCALAPPDATA%\<title>\settings.ron` with the `SaveSettings` action, in the IO pool; it is read back at startup.
- `oxide_ui` applies language, window and scale. Inside the editor the window is the viewport: resolution and full screen are left alone.
- **Alt+Enter** switches `video.fullscreen` in a game started on its own, and saves it.
- BRP: `oxide.ui.settings` gives them all; with `{ "set": { "video": { "quality": "Low" } }, "save": true }` it changes what `set` names. From the command line: `oxide game settings video.quality=Low save=true`.
- Volumes go to the mixer buses (`AudioMixer::user_volumes`): they are multiplied by the bus's project volume, which stays in the `.oxmixer`.
- Quality goes to Patina (`RenderSettings.global_illumination.quality` and `Patina` components), except in the editor outside Play, where the scene's value applies.
- The gameplay framework saves the key bindings (`input.ron`).

## Standard screens

Embedded in Oxide and copied into the Content by the Third Person template:

| document | content |
|---|---|
| `ui/screens/main_menu.oxui` | Play, Continue (saves), Settings, Quit |
| `ui/screens/pause.oxui` | Resume, Save/Load, Settings, Main menu |
| `ui/screens/settings.oxui` | Video, Audio, Controls (remapping), Language tabs |
| `ui/screens/save_load.oxui` | slots with load, overwrite, delete, new |
| `ui/screens/match_over.oxui` | victory/defeat, score, time, play again |
| `ui/screens/hud.oxui` | score, lives, time |

With the `StandardScreens` resource they open by themselves: main menu in `GameState::MainMenu`, pause in `Paused`, match end in `MatchOver`, HUD for the whole match. Each field can be changed or removed (`None`).

## Performance

- The style is reapplied only to widgets whose state changes (hover, focus...).
- Bindings skip the read if the data has not changed.
- Tree construction is rare (opening, hot reload, lists that change length).
- UI in the world moves only `UiTransform`: no layout per frame.
- Layout, text and drawing are those of `bevy_ui`, already parallel.

## UI Editor

Double-click a `.oxui` in the Content Browser: a document opens (tab at the top, like the other asset editors) with three panels.

- **Hierarchy**: the widget tree (icon, `id`, type, text). *+ Add* adds a widget of the chosen type inside the selected one if it is a container (`Panel`, `List`, `Tabs`, `Window`), otherwise right after it; *Remove*, *↑*/*↓* reorder it among its siblings; *Undo*/*Redo* belong to the document.
- **UI Preview**: the live game, with the document previewed on top of everything (the other UI roots are hidden). Preview language (the game's or one of the tables), simulated resolution (1280×720 … 3840×2160, 21:9, 16:10, portrait: the UI is laid out as at that resolution, in a frame with the right proportions), *Pick*: a click on the game selects the widget under the cursor. The selected widget has a light-blue frame.
- **Widget**: the properties of the selected widget: `id`, type (menu), type parameters, classes, `focus`, bindings and actions (in RON, as in the file), all the inline style fields and the state styles; at the bottom, those of the document (`theme`, `on_open`, `on_back`, `styles`).

Every change goes straight to the game preview and becomes the document's draft, as in the other asset editors: ● in the tab, *Save* and *Revert* in the Hierarchy, confirmation on close with unsaved changes. On save, the project watcher reimports the file and the game also reloads the other roots that use that document (for example the HUD in a match). The file is rewritten in sorted RON: the file's comments do not survive. A file with syntax errors opens read-only with the error in view; style errors (missing sizes, colors, classes) are reported by the game in the log.

In the scene: *Add > UI Root* creates an entity with `UiRoot` (the document is chosen in Details); dragging a `.oxui` from the Content Browser into the viewport creates the root already set to the document. In the editor, outside Play, you only see the roots placed in the scene and the preview: menus and HUDs opened by the game code appear in Play.

### Control API

| method | parameters |
|---|---|
| `ui.open` | `{"path"}`: opens the UI Editor; replies with the tree |
| `ui.new` | `{"path"}`: creates a minimal document in the Content |
| `ui.tree` | `{"path"}`: widgets (address, depth, id, type, classes), selection, errors, preview options |
| `ui.select` | `{"path", "widget": "0/1" \| "id"}` |
| `ui.add` | `{"path", "kind", "parent"?, "index"?, "id"?}` |
| `ui.remove` | `{"path", "widget" \| "id"}` |
| `ui.move` | `{"path", "widget", "delta"}` or `{"path", "widget", "parent", "index"}` |
| `ui.set` / `ui.get` | `{"path", "widget"?, "field", "value"?}`: fields `id`, `kind`, `kind.<parameter>`, `class`, `focus`, `style.<field>`, `bind`, `on_click`, `on_change`; without `widget`, those of the document |
| `ui.undo` / `ui.redo` | `{"path"}` |
| `ui.save` / `ui.revert` | `{"path"}`: writes the draft to the Content / discards it |
| `ui.preview` | `{"path", "language"?, "resolution"?: [w, h] \| null, "select_mode"?}` |

```powershell
oxide editor ui.open '{"path": "ui/hud.oxui"}' --port 17832
oxide editor ui.set '{"path": "ui/hud.oxui", "id": "coins", "field": "style.font_size", "value": 34}' --port 17832
```

## BRP

Constants in `oxide_protocol::ui::methods`.

| method | parameters | response |
|---|---|---|
| `oxide.ui.roots` | — | roots (document, layer, screen, covered, active, errors), language, scale, focus |
| `oxide.ui.tree` | `{"root"?: bit, "path"?: document}` | widgets with address, id, type, rectangle, value, focus |
| `oxide.ui.preview` | `{"path", "document"?, "language"?, "resolution"?: [w, h], "selected"?, "solo"?, "select_mode"?}` | UI Editor preview; `{"path": null}` removes it |
| `oxide.ui.pick` | `{"x", "y"}` (physical pixels) | the preview widget under the point |
| `oxide.ui.poll` | — | active preview, clicked widget, error |
| `oxide.ui.language` | `{"language"?}` | current and available languages |
| `oxide.ui.open` / `oxide.ui.close` | `{"path"}` / — | opens/closes screens |
| `oxide.ui.click` | `{"id"}` or `{"root", "widget"}` | activates a widget |
| `oxide.ui.navigate` | `{"input": "up" \| "down" \| "left" \| "right" \| "confirm" \| "back" \| "next_tab" \| "previous_tab"}` | focus |
| `oxide.ui.settings` | — | `GameSettings` |

## Tests

`cargo test -p oxide_ui` includes a real Bevy app without a system window (`tests/ui_app.rs`): document construction, bindings both ways, generated lists, dropdowns on enums, stacked screens and back, navigation, language change, hot reload and syntax errors.
