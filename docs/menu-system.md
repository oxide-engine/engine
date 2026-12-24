# Menu system: game UI kit, player settings, standard screens

Status: **design**, not implemented. Builds on the game UI in [ui.md](ui.md)
(`oxide_ui`) and on the console variables in [console-variables.md](console-variables.md)
(`oxide_cvar`).

## Goal

A packaged OxideEngine game starts with a complete front end that already looks like a
finished game: title screen, main menu, pause, settings (display, graphics, audio,
controls, language, accessibility), saves, credits, loading, confirmations. Every part
is a starting point that developers restyle, extend or replace, never something they
must write from zero:

- **Look.** The default theme and the widgets look like a shipped game, not like a debug
  panel: depth, motion, sound, clear focus for gamepad play.
- **Extend.** A setting declared in game code appears in the settings screen, is saved,
  is applied and can be driven from the console and the CLI, with no UI work.
- **Replace.** Every screen is a Content document copied by the templates; every widget
  part has a style class; the flow between screens is data.

We also need it ourselves: the templates and the demo games must be complete games.

## What exists today

`oxide_ui` already has documents (`.oxui`), themes (`.oxtheme`), string tables
(`.oxloc`), bindings, actions, stacked screens, keyboard and gamepad navigation, scaling,
UI in the world, the UI Editor and the standard screens (main menu, pause, settings,
saves, match over, HUD). Widgets: `Panel`, `Text`, `Image` (9-slice), `Button`, `Toggle`,
`Slider`, `ProgressBar`, `TextField`, `List`, `Dropdown`, `Tabs`, `Window`, `KeyBinding`.
Style states: `hover`, `pressed`, `focus`, `disabled`, `checked`.

`GameSettings` holds language, resolution, fullscreen, vsync, one quality level (Patina
only), UI scale and five bus volumes, saved in `%LOCALAPPDATA%\<title>\settings.ron`.

What is missing:

1. **Look and motion.** No shadows, gradients, opacity, transforms or transitions: every
   state change is an instant swap of colours. No UI sounds. Screens appear and vanish
   in one frame.
2. **Widgets.** No dialogs, tooltips, option selectors (`< High >`), radio groups,
   selectable grids, notifications, input prompts with button glyphs, spinners; no
   `selected` state distinct from `focus`.
3. **Layers.** Only `WORLD`, `HUD`, `SCREEN`, `PREVIEW`: nothing for modals, tooltips,
   notifications and loading, which must sit above screens and route input correctly.
4. **Settings are a closed struct.** A game cannot add FOV, sensitivity or difficulty
   without changing the engine. The graphics quality drives only Patina while the
   `sg.*` scalability groups of `oxide_cvar` sit unused by the menu. Every row of the
   settings screen is written by hand.
5. **Settings behaviour.** No apply/cancel, no "keep these display settings?"
   countdown, no restart notice, no reset to defaults, no first-run quality detection.

The work is in four parts: the look (1), the widget kit (2), player settings (3), the
menu flow (4). Parts 1–2 are the base for everything else and are useful for HUDs too.

## Part 1: look, motion, sound

### Style additions

New fields of a style (theme classes, document classes, inline), all usable in states:

| field | value | notes |
|---|---|---|
| `opacity` | 0–1 | multiplies the whole subtree (bevy_ui `UiOpacity`-style alpha on node, text, image) |
| `shadow` | `"0 4px 12px #0008"`, several comma-separated | bevy_ui `BoxShadow`; also inset glow |
| `background` | colour **or** gradient: `"linear(90deg, #1a1f2e, #0d0f16)"`, `"radial(...)"` | bevy_ui gradients |
| `border_color` | colour or gradient | |
| `scale`, `translate`, `rotate` | `1.05`, `"0 -2px"`, `"3deg"` | `UiTransform`: no relayout, cheap for hover and press |
| `backdrop` | `Dim(0.6)` / `Blur(radius)` | for modal and screen backgrounds; blur reuses the renderer's blur pass and falls back to dim |
| `cursor` | `Pointer`, `Default`, `Text` | |
| `transition` | `[(props: ["background", "scale"], duration: 120, easing: OutCubic, delay: 0)]` | see below |

### Transitions

When the resolved style of a widget changes (state, class, binding to `Background` or
`Color`), the listed properties tween from the old value to the new one instead of
snapping. Animatable: colours (in Oklab), `opacity`, `scale`, `translate`, `rotate`,
`radius`, `shadow`, `outline_width`, sizes in px or %. Layout properties animate through
relayout and are allowed but marked expensive in the UI Editor.

- Easing set: `Linear`, `In/Out/InOut` × `Quad`, `Cubic`, `Expo`, `Back`, `Elastic`, plus
  `Spring(stiffness, damping)`.
- Runs in `UiSystems::Sync` with unscaled time, so menus animate while the game is
  paused (`Time<Virtual>` paused).
- Accessibility: the `ui.reduce_motion` player setting shortens every duration to 0 and
  turns screen animations into fades.

### Enter and exit animations

Documents and widgets get `enter` and `exit`: a style the widget starts from (enter) or
goes to (exit), plus a transition and an optional `stagger` for children:

```ron
root: (
    class: ["screen"],
    enter: (from: (opacity: 0, translate: "0 24px"), transition: (duration: 220, easing: OutCubic), stagger: 40),
    exit: (to: (opacity: 0), transition: (duration: 120)),
    ...
)
```

`Close`, `Open` and the standard screen changes wait for the exit animation before the
tree is despawned; input is blocked on a screen while it is leaving. Theme presets
(`"fade"`, `"slide_up"`, `"pop"`) so a document can write `enter: "slide_up"`.

### States

Current order `hover → pressed → focus → disabled → checked` becomes:

`hover → focus → pressed → selected → checked → disabled`

- `selected`: the current item of a list, grid, radio group, option selector, the active
  tab. Distinct from `focus` (where the cursor is): a gamepad user can focus one save
  slot while another is selected.
- `focus` is shown only after keyboard or gamepad input (as today); `focus_visible` is
  the same rule made explicit so themes can style mouse focus differently if they want.
- `disabled` last so it wins over everything.

### UI sounds

Themes get a `sounds` table played on the `UI` mixer bus:

```ron
sounds: { "navigate": "ui/sounds/move.ogg", "confirm": "ui/sounds/confirm.ogg", "back": "ui/sounds/back.ogg",
          "error": "ui/sounds/error.ogg", "slider": "ui/sounds/tick.ogg", "open": "...", "close": "..." },
```

Widgets play them on focus change, activation, value step, back, screen open/close and on
a disabled click (`error`). A style can override per class (`sound_confirm: "..."`) or
silence (`sound_confirm: ""`). Oxide embeds a small default set (CC0, made for us).

### Input glyphs

The UI knows the last used device (keyboard/mouse, Xbox, PlayStation, generic pad). An
`InputPrompt` widget (part 2) and the `{action:ui_confirm}` placeholder in texts show the
current binding as an icon from an embedded glyph atlas, and swap when the device
changes. Prompts follow remapping.

### Default theme

The embedded `theme.oxtheme` is redesigned as the "Oxide" theme: dark translucent panels
with a soft shadow, one accent colour, clear typographic scale (display, title, body,
caption), focus ring with a short glow, hover with a small scale and a light background
lift, pressed with a quick scale down, transitions on every interactive class, enter
animations on screens. A second theme in the templates (light, or genre-flavoured) proves
that a theme alone restyles every screen.

A **gallery** document (`ui/gallery.oxui`, embedded) shows every widget in every state.
It is what we look at when changing the theme, and a test renders it at three
resolutions so changes to the look are reviewed with screenshots.

## Part 2: widget kit

Every new widget follows the existing rules: a `WidgetKind` in `oxide_protocol::ui`, a
class for the widget and one per internal part in the base theme, keyboard and gamepad
navigation, a value for bindings, actions, the UI Editor (+ Add, property panel, preview)
and the `ui.*` control API. They are base widgets, not documents, because they have
behaviour that a document cannot express.

| widget | what | value | parts (classes) |
|---|---|---|---|
| `Dialog` | modal window: title, body, buttons; opens on the `MODAL` layer, dims or blurs what is below, traps focus, back = the cancel button | index of the button pressed (also as `UiEvent`) | `dialog`, `dialog_title`, `dialog_body`, `dialog_buttons` |
| `Tooltip` | attached to any widget with `tooltip: "@key"` or `tooltip: (document: ...)`; after a delay on hover, immediately on gamepad focus when the theme says so; follows the anchor, flips at the screen edge | — | `tooltip` |
| `OptionSelector` | `< Value >` with left/right arrows, the console-style choice; options from a list or a source like `Dropdown` | option value | `selector_prev`, `selector_value`, `selector_next`, `selector_pips` |
| `RadioGroup` / `Segmented` | one choice among a few visible options | option value | `segment`, with `selected` |
| `Checkbox` | like `Toggle`, square box look | `bool` | `checkbox_box`, `checkbox_mark` |
| `Grid` | selectable items in rows and columns (inventory, save slots, level select), 2D navigation, generated from data like `List`, optional paging | selected index | items get `selected` |
| `ScrollView` | scrolling area with a visible, styleable scrollbar; follows the focus; right stick scrolls | — | `scrollbar`, `scrollbar_thumb` |
| `ProgressBar` (extended) | `fill: Horizontal \| Vertical \| Radial`, `segments: n`, `trail` (delayed damage bar), `animate` (value tweens) | number | `progress_fill`, `progress_trail` |
| `Spinner` | busy indicator for loading and saving | — | `spinner` |
| `Toast` | short notification on the `TOAST` layer, queued, auto-dismiss ("Game saved", "Controller disconnected") | — | `toast` |
| `InputPrompt` | glyph of an input action for the current device, with optional label | — | `prompt_glyph`, `prompt_label` |
| `Separator`, `Badge` | small visual helpers | — / text | |
| `SettingsList` | generated rows for a settings category (part 3) | — | `setting_row`, `setting_label`, `setting_control`, `setting_note` |

Changes to existing widgets:

- `Tabs`: icons per tab, `InputPrompt`s for LB/RB at the sides of the bar, `selected`
  state on the active header, page change with an enter animation.
- `List`: `selected` index as value, optional selection on focus, scrollbar through
  `ScrollView`.
- `Dropdown`: popup on the `POPUP` layer so it is never clipped by a scroll area.
- `Button`: optional `icon`, `hold: ms` for hold-to-confirm (with a fill), `prompt`
  showing the glyph of the action that also triggers it.

New actions: `Confirm(dialog_document_or_inline, on_yes, on_no)`, `Toast(text)`,
`ShowTooltip`/`HideTooltip` (for code), `SetSelected(id, index)`.

## Layers

`root::layers` becomes the full stack; input goes to the highest layer that wants it:

| layer | value | input |
|---|---|---|
| `WORLD` | -100 | none |
| `HUD` | 0 | none (except world prompts) |
| `SCREEN` | 100 | stacked screens, as today |
| `POPUP` | 200 | dropdown lists, context menus; closes on outside click |
| `MODAL` | 300 | dialogs; blocks everything below |
| `TOAST` | 400 | none |
| `TOOLTIP` | 500 | none |
| `LOADING` | 600 | blocks everything; covers the level while it loads |
| `PREVIEW` | 10000 | UI Editor |

Games can use any value in between for their own layers. `oxide.ui.roots` reports the
layer and who has input.

## Part 3: player settings

### One system: settings are console variables

A player setting is a console variable with the new `CvarFlags::PLAYER`. The cvar layer
already has typed values, ranges, enums, help, sources, restart and gameplay timing,
the console, `--set`, the control API and the editor panel; settings get all of it.

- New source `CvarSource::Player`, between `User` and `CommandLine`: the player's choices
  win over project and scalability, while `--set` on the command line still wins for
  testing.
- Stored in `%LOCALAPPDATA%\<title>\settings.toml` (same format as `Saved/cvars.toml`),
  only the values that differ from the default. Key bindings stay in `input.ron`.
- Inside the editor (Play) the Player source is kept in memory and in the project's
  `Saved/player-settings.toml`, so testing settings never writes into the user's
  packaged-game folder and never changes the scene.

Declaring a setting in a game:

```rust
#[derive(Resource, Reflect, Clone)]
#[reflect(Resource)]
pub struct ShooterSettings {
    #[reflect(@CvarFlags::PLAYER, @Setting::new("controls", "@settings.fov").range(60.0, 110.0).step(1.0))]
    pub fov: f32,
    #[reflect(@CvarFlags::PLAYER, @Setting::new("gameplay", "@settings.difficulty"))]
    pub difficulty: Difficulty, // enum → OptionSelector
}

app.register_cvars::<ShooterSettings>("game");
```

`@Setting` adds what a menu needs and a console does not: category, label key, optional
description key (shown as tooltip and in the footer), order, display (`Slider`,
`OptionSelector`, `Toggle`, `Dropdown`, `Percent`), step, `confirm` (needs the countdown),
`visible_if` / `enabled_if` (another setting's value, platform), and value labels for
enums (`@settings.difficulty.Hard`).

The engine's own settings move to cvars with the same mechanism; `GameSettings` stays as
the typed resource the engine reads, its fields registered as `video.*`, `audio.*`,
`ui.*`. Categories are registered too (`app.add_setting_category("gameplay",
"@settings.tab.gameplay", icon, order)`), so a game adds a tab without touching the
document.

### The settings screen is generated

`SettingsList(category: "video")` builds one row per `PLAYER` setting of the category,
in order: label, control chosen from the type and `@Setting`, current value, a note
(`Requires restart`, `Overridden by command line`). Rows bind to the draft (below), so
hot-reloading the document or adding a setting in code just rebuilds the list.

`ui/screens/settings.oxui` becomes tabs of `SettingsList`s plus the footer (description of
the focused setting, Apply, Defaults, Back prompts). A developer can:

- change only the theme: everything restyles;
- add settings in code: they appear;
- write a row by hand (custom control, preview image of the quality level) next to or
  instead of the generated ones, binding to `Settings.draft.<cvar name>`;
- replace the whole document.

### Draft, apply, revert

- Opening the screen copies the current values into a **draft**. Controls write the draft.
- Settings without `confirm` apply live while editing (volume, language, FOV: the player
  sees the effect) and are rolled back by Cancel.
- **Apply** writes the draft with the Player source and saves the file (IO pool).
- **Back** with changes asks "Apply changes?" (Apply / Discard / Cancel) through `Dialog`.
- **Defaults** resets the current category to project defaults, with a confirmation.
- Settings with `confirm` (resolution, window mode, monitor) apply on Apply and open
  "Keep these display settings? Reverting in 10 s": no answer reverts. This is the only
  safe way to try a mode the monitor cannot show.
- `RESTART` settings show the note and a "Restart now" button that relaunches the
  packaged game.

### The built-in set

| category | settings |
|---|---|
| Display | window mode (Windowed, Borderless, Fullscreen exclusive), monitor, resolution (list from the chosen monitor), refresh rate (exclusive only), vsync, frame rate limit (Off, 30, 60, 120, 144, custom; separate limit in menus and when unfocused), render scale / upscaler, brightness (with a calibration image), HDR when available |
| Graphics | overall quality (`sg.overall`: Low, Medium, High, Ultra, Custom) and each group (`sg.geometry`, `sg.shadows`, `sg.effects`, `sg.volumetrics`, `sg.gi`, `sg.water`, `sg.textures`, view distance, foliage), anti-aliasing, motion blur, film grain, depth of field; changing one group turns overall into Custom; a performance hint per level |
| Audio | master, music, effects, voice, UI volumes; output device; mute when unfocused; dynamic range (Full, Night) |
| Controls | remapping (existing `KeyBinding`), mouse sensitivity and per-axis invert, gamepad sensitivity, dead zones, vibration, aim assist hook for games, hold vs toggle for actions that declare it |
| Language | text language, voice language when the game has several, subtitles (on, size, background, speaker names) |
| Accessibility | UI scale, text size, reduce motion, colour-blind filter (renderer post-process, three types plus strength), camera shake, head bob, high-contrast focus |

Games add `gameplay` (difficulty, HUD options, camera) and anything else.

### First run

On the first start of a packaged game (no settings file) the engine picks the overall
quality from the GPU (vendor, VRAM, known tiers, a 2-second warm-up measurement of the
main menu scene) and the resolution from the monitor, applies them with the Player
source and writes the file. The project can turn detection off and fix the defaults.

### Project settings

The editor's Project Settings get a **Player Settings** page: default values of every
`PLAYER` setting for this game, which categories and settings the menu shows, languages
offered, whether first-run detection runs. Stored in the project file (`[player]`
section), passed to the packaged game.

### Control API, CLI, BRP

- Editor control API: `settings.list` (categories and settings with value, default,
  source, options), `settings.get`, `settings.set`, `settings.reset`, `settings.apply`,
  `settings.project_defaults` (read/write the project defaults).
- BRP: `oxide.settings.*` mirror of the same, so tests drive the running game.
- Packaged game command line: `--set name=value` already works; `--reset-settings` starts
  from defaults (support line for a broken resolution).

## Part 4: menu flow

`StandardScreens` grows into a small, data-driven flow of standard screens:

| screen | document | when |
|---|---|---|
| Splash | `ui/screens/splash.oxui` | logos (engine logo optional, game logos), skippable |
| Title | `ui/screens/title.oxui` | "Press any button": picks the active device |
| Main menu | `main_menu.oxui` | Continue (latest save), New game, Load, Settings, Credits, Quit |
| Pause | `pause.oxui` | Resume, Settings, Save/Load, Main menu (with confirmation) |
| Settings | `settings.oxui` | part 3 |
| Save / Load | `save_load.oxui` | `Grid` of slots with thumbnail, date, play time |
| Credits | `credits.oxui` | scrolling credits from a `credits.ron` data file |
| Loading | `loading.oxui` | `LOADING` layer during level loads: progress, tips, spinner |
| Match over | `match_over.oxui` | as today |
| Quit | dialog | "Quit to desktop?" |

- Each entry is optional and replaceable as today; the order (splash → title → main menu)
  is a list in the resource.
- Every screen ships with enter/exit animations, sounds and prompts.
- Controller disconnect during play pauses and shows a toast/dialog.
- Templates copy every screen, the theme, the sounds and the strings into the Content; a
  new project from any template is a complete game front end with no code.

## Phases

Each phase ends with tests, the UI Editor support, the control API and updated docs
([ui.md](ui.md), this file), and screenshots of the gallery.

1. **Look.** Style additions (opacity, shadow, gradients, transforms, backdrop), the
   transition engine, enter/exit animations, `selected` state, UI sounds, the new Oxide
   theme and the gallery document.
2. **Layers and overlays.** The layer stack with input routing, `Dialog`, `Tooltip`,
   `Toast`, dropdown popups on `POPUP`, `Confirm` action.
3. **Controls.** `OptionSelector`, `RadioGroup`/`Segmented`, `Checkbox`, `Grid`,
   `ScrollView`, extended `ProgressBar`, `Spinner`, `InputPrompt` with glyphs and device
   detection, `Tabs`/`List`/`Button` changes.
4. **Settings core.** `CvarFlags::PLAYER`, `CvarSource::Player`, `@Setting`, categories,
   the settings file, `GameSettings` on cvars, graphics quality on `sg.*`.
5. **Settings screen.** `SettingsList`, draft/apply/revert, display confirmation
   countdown, restart, defaults, the new `settings.oxui`, control API and BRP.
6. **Built-in set.** The missing Display, Graphics, Controls, Language and Accessibility
   settings (window mode, monitor, frame limit, render scale, brightness, colour-blind
   filter, subtitles...), first-run detection.
7. **Flow.** Splash, title, credits, loading, quit dialog, controller disconnect, Project
   Settings page, templates updated and checked with a packaged build.

Phases 1–3 can run in parallel with 4; 5 needs 2–4.

## Open questions

- Blur behind modals: cost on low settings, and whether to fall back to dim below
  `sg.effects` Medium.
- Exclusive fullscreen on Windows with wgpu/DX12/Vulkan: verify it is real exclusive mode
  and the alt-tab behaviour, or offer Borderless only.
- Voice language: only meaningful once audio assets can be localized.
- Default sound set and glyph atlas: make our own (CC0) or license; the site and the
  engine must not show third-party brands (controller glyphs are generic shapes, not
  console logos).
