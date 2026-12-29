# Editor walkthrough as a user

Last walkthrough: 3 December 2026, debug build of the editor, RTX 4080, Vulkan.

Projects tried:

- **Tour Game**: a new project created from the Project Browser with the Third Person template.
- **Gameplay Demo**: `games/gameplay_demo`.
- **Sponza**: the New Sponza content with the game in `games/sponza`.

How it was tried:

- **click**: clicks and keys sent to the editor window, then a screenshot.
- **API**: the editor control commands, the same ones the menus use, checking the effect on the scene.
- **test**: an automated test in the repository.

Outcome: ✅ works, 🔧 was broken and is fixed, ⚠️ works with a limit, ➖ not tried.

## Projects and startup

| Item | Outcome | How |
|---|---|---|
| Create a project from the Project Browser and open it | ✅ | click |
| Open a folder that is not a project | 🔧 the message now says it is not an Oxide project | click, new text not reviewed on screen |
| "Remove from list" | ✅ | click |
| Editor restart: last scene, documents and layout | 🔧 it used to reopen the start scene | API and screenshot |
| Switching project with unsaved changes (Save, Don't Save, Cancel) | 🔧 | click |
| Exit with a modified scene and document together | 🔧 | click |

## Menus

| Item | Outcome | How |
|---|---|---|
| File, Edit, Add, Window, Build, Help: items, icons, shortcuts, disabled items | ✅ | click |
| Esc closes the open menu | 🔧 | click |
| The menu covers the level only where it is | 🔧 opening it darkened the viewport for an instant | click |
| Menus and submenus above the game, with no black regions: File, Add, Window, Visualize, Show, Stats, right-click in the Outliner, the tab list | 🔧 the game was clipped to an estimated size | click |
| Command Palette with a menu open | 🔧 the menu stayed open | click |
| Editor Preferences, Keyboard Shortcuts, About | ✅ | click |
| Preferences: "Reset to Defaults" keeps recent projects and layout | 🔧 | click |

## Level

| Item | Outcome | How |
|---|---|---|
| Every Add item: create, undo, redo, undo | ✅ on the three projects | API |
| Duplicate, copy, paste, rename, edit a field with undo and redo | ✅ on the three projects | API |
| View mode and all the Visualize items | ✅ | API |
| Show menu (colliders, navmesh, grid, gizmo) | ✅ | API |
| File > New Scene: a window with the empty scenes and those of the templates; sky, sun and camera as in the Blank template, with the save prompt if needed | 🔧 it was missing | click |
| Frame Selected (F): from the viewport and from the Outliner; not while typing in a field, not during Play | 🔧 it was missing | click |
| Save the scene, modify it, reload it, compare it | 🔧 glTFs created by the game code (Sponza) came back invisible | API, screenshot, test |
| Play and Stop five times, the scene returns as it was | ✅ on the three projects | API |
| Eject and Possess, border and label saying what is being controlled | ✅ | API and screenshot |
| A panel above the viewport during Play | 🔧 the viewport turned all green or blue | screenshot |
| The game closes abruptly: the level restarts as it was | ✅ in 4 s, with a warning and the selection | process closed by PID |
| The editor closes abruptly: "Recover" on reopening | ✅ | process closed by PID |
| Sounds end at Stop and restart at Play | 🔧 | API, test |
| After Eject you still listen from the game camera | ✅ | API |

## Panels

| Item | Outcome | How |
|---|---|---|
| The 12 panels: show, detach, redock, close, reopen | ✅ | API |
| Output Log as a drawer and as a panel | ✅ | API |
| Output Log: Editor / Package selector, in the panel and in the drawer | ✅ new | click |
| Output Log: a line with the project name on every open | ✅ new | API and screenshot |
| Notifications at the bottom right, above the game and above the drawer; closing, bell, ongoing activity | ✅ new | click |
| Failed build notification | ✅ new | game with an error, API |
| Failed save and failed import notifications | ➖ written, fault not provoked | |
| Details: things to edit first, computed data in "Advanced" | 🔧 | screenshot |
| Numeric fields like another engine (`number_box.rs`), in Details, materials, effects, terrain: white bar with min and max, starting from zero if the range goes below and above; dial for angles; as wide as the number, vectors wrap if there is no room; readable names ("Overlap Proportion") | ✅ new (5 December) | screenshot and test |
| Numeric fields: drag along the bar (the mouse follows it), click to type | ⚠️ calculations covered by tests, not dragged by hand | test |
| Colors: large swatch on the left, R, G, B, A channels one per row | ✅ new | screenshot |
| Table-style properties (name column, lines between rows) in Details, materials, instances, effects, terrain, Import Settings; bold section titles | ✅ new | screenshot |
| Interface font: Lato (default) or Roboto, in Editor Preferences | ✅ new | screenshot |
| Details (also Lights and Render Settings): quick search on components and rows | ⚠️ filter covered by tests, box seen; not typed by hand | test and screenshot |
| Content Browser: several type filters together (Ctrl+click) | ⚠️ multiple filters tried via API, Ctrl+click not pressed by hand | API and screenshot |
| Landscape: with the mouse over the brush values the circle shows at the center of the viewport (or on the first terrain under the center) | ⚠️ game preview seen; hovering the mouse over the panel not tried by hand | screenshot |
| Name column equal in all rows, draggable from the divider, remembered in the preferences | ⚠️ alignment seen; dragging not tried by hand | screenshot |

## Assets

| Item | Outcome | How |
|---|---|---|
| Open and close an asset of every type present | ✅ on the three projects | API |
| Material: new, edit, save, assign to a mesh, undo, redo | ✅ | click and API |
| Create: search, name, folder, starting material | ✅ new | click |
| Create: level, material, instance, function, effect, state machine, interface, theme, texts; all of them open | ✅ new | API and screenshot |
| Right-click on an asset: Rename updates whoever uses it (the game code does not: a warning says so) | ✅ new | click |
| Right-click on an asset: Duplicate; Delete with the list of who uses it, to the Recycle Bin with the accompanying file | ✅ new | click |
| Right-click on an asset: Open, Show in Explorer, Create Material Instance | ➖ items seen, not pressed | screenshot |
| Reference Viewer: assets, level entities, code; columns with the direction, arrows, depth, Level/Code (7 December) | ✅ new | API and screenshot |
| Reference Viewer with the mouse: right-click on assets and entities, double click, dragging, wheel, Back/Forward | ⚠️ written, not tried by hand | |
| Outliner: an entity's Tarsia script next to its name; the right-click menu without the Add items, with Show References | ✅ new | API and screenshot |
| `.oxideprj` project file: opens from the file (`--project <file>`, the association's command line), the game finds the project; Windows resolves command and icon (`AssocQueryString`) | ✅ new | API and registry |
| Double click on an `.oxideprj` in Explorer; Editor Preferences → Project files (*Use This Editor*) | ⚠️ not tried by hand | |
| Outliner: folders (create, rename, nest, delete with the contents moving up), undo and redo, saved in the level, after the game restarts and Play/Stop (7 December) | ✅ new | API and screenshot |
| Outliner with the mouse: folder menu, dragging onto folders and into empty space, double click and F2 to rename | ⚠️ not tried by hand | |
| Details: Script Settings of an entity with a Tarsia script (bar from `@range`, unit, tooltip from the `///`, dot and reset on changed values); the change reaches the running script, undo and reset to the script's value (8 December) | ✅ new | API, Play and screenshot |
| Lens flare: glare and reflections toward the sun, they disappear if an object covers the sun; cloud shadows also in the height fog (8 December) | ✅ new | API and screenshot |
| While the game compiles: fixed notification (not closable) with the logo building itself in small blocks, in a serpentine from the bottom, and the percentage; it disappears on its own when compilation ends (8 December) | ✅ new | API and screenshot |
| Material instance | 🔧 with no material selected the button seemed to do nothing | click |
| Preview of a reopened instance | 🔧 it showed the previous asset | screenshot |
| Level particles in asset previews | 🔧 they no longer appear | screenshot |
| Game texts (`.oxloc`): edit, save, update in the game | 🔧 they used to be read-only | click |
| Animations: rename, save, undo | ✅ | click |

## Distribution

| Item | Outcome | How |
|---|---|---|
| Package Project (Shipping, zip) of a new project | ✅ 32 MB zip, about 18 minutes the first time | API |
| Package: notification with progress, then the outcome that stays until it is closed; separate log with start and end | ✅ new, also with a failed package | click and API |
| The distributed game starts on its own, with menu, character, materials and effects | ✅ | started from the package folder |

## Known limits

- **Not explained**: one time in three, with unsaved changes and the "Recover" warning in view, clicking another project in the Project Browser did not show the save prompt, and from there the browser window stopped responding. Tried again with the new version, with simulated clicks, eight times: it did not happen again, but the cause is unknown. From now on the prompt opens on the Project Browser and not on the editor behind it, there is only one at a time, and an error in opening it goes to the Output Log.
- An animated glTF created by the game code is saved as a reference to the file, and on loading it comes back whole. If something was attached to it (a sword to the hand) the pieces are saved, and then it comes back still.
- Two entities in the same spot flicker: it is not an editor defect.
