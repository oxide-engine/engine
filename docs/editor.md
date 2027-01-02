# The editor

How the OxideEngine editor is laid out and how you work in it.

## Starting it

```powershell
.\target\debug\oxide_editor.exe
```

The editor opens on the **Project Browser** (recent projects, Open Project, New Project). After you pick a project a splash shows the progress (compiling the game, importing assets, starting), then the editor opens with the level in the viewport. To skip the browser:

```powershell
.\target\debug\oxide_editor.exe --project C:\OxideProjects\MyGame
```

With `--game <exe>` (or the executable as the first argument) the editor starts that game without compiling; together with `--project` it uses that executable for the project. While a project opens, the splash shows its name in bold over the loading status (`editor.screenshot window=splash` captures it). The splash is turned off in **Edit › Editor Preferences › Startup** or, for one start, with `--nosplash` (also `oxide editor launch --nosplash`).

### What's new and the changelog

The first time a released editor opens after an update, it shows a window with what the new version brings, and under it every version before. It opens once per release, when the project is on screen (or over the Project Browser), and the project's README waits for it to close; a new installation does not show it. **Help › Changelog** and the button in **About** open it at any time. From the control API: `changelog`, `changelog.open`, `editor.screenshot window=changelog`.

The content is not the GitLab release notes, which are technical: it is written by hand for who uses the editor, in `crates/oxide_editor/assets/changelog/changelog.toml`, and ships inside the executable with its pictures and clips. To tell something new:

1. The first `[[release]]` is the one being prepared. If its version is already out, add a new one above it: a date, a title, a summary of one line.
2. A `[[release.highlight]]` is a title, one or two sentences, a picture or clip, and the page of the docs. Everything else is a line of `also` or `fixed`.
3. Media go in the same folder, 16:9 (1280x720): `.webp`, `.png`, `.jpg`, `.gif`, or a silent `.mp4` (H.264, `yuv420p`, a few seconds, sides that divide by 16) with a `.webp` of its first frame under the same name. Windows decodes the clip; where it cannot, the `.webp` stays. A clip plays only while it is in view, and not at all if animations are turned off in Windows.
4. On the day of the release, set the date of the first entry: the release stops if it is not the day of the build.

The test `the_changelog_is_complete` checks the order of the dates, the length of the texts, the shape of the clips, and that no file is missing, left over or too heavy. The code is `crates/oxide_editor/src/changelog.rs`.

### The project's README

A project whose `README.md` is worth reading first says so in its project file, `[project] show_readme_on_open = true`: when it opens, the editor shows the file in a window, drawn from its Markdown (headings, lists, tables, code, images, links). Projects made from a template start this way. **Don't show this again** takes the line away, for everyone who works on the project; the same setting is in the [Project Settings](#project-settings), and **Help › Project README** opens the window at any time. A project without the line, or without the file, shows nothing.

Paths of links and images are relative to the project, as on GitHub: an asset opens in its editor, a folder of `Content` in the Content Browser, a text or a picture in the program Windows has for it, the web in the browser. Nothing outside the project folder opens, and a program is only shown in Explorer. A link to a heading (`#the-heading`) scrolls to it. The README stays a normal file: **Edit** opens it in your text editor, and the window shows the changes when you come back to it. From the control API: `project.readme`, `project.readme.open`, `project.set key=project.show_readme_on_open value=false`. The code is `crates/oxide_editor/src/readme.rs`.

### Project Settings

**Edit › Project Settings…** changes what the project file (`.oxideprj`) says, for everyone who works on the project; the Editor Preferences are each person's own. A change is saved at once, an empty text or the arrow puts the default back.

| Page | Settings |
|---|---|
| Game | Icon, name, version, publisher, description, copyright: what a player sees in Explorer, on the taskbar and in the properties of the `.exe` |
| Project | Start level, README on open, build configuration |
| Quality | The console variables of the project, at every quality level and at each ([console-variables.md](console-variables.md#the-values-of-a-project)) |
| Packaging | Output folder, name of the `.exe` |
| Import | Texture quality, max texture size, point light budget |

The icon is a square PNG (or an ICO, or a JPEG); a picture from outside the project is copied next to the project file. The packager makes an `.ico` with every size from it (`oxide_build::package::icon`), and the game gives its window the icon of its own executable (`oxide_runtime`, `window_icon.rs`). Without a choice a game has the white Oxide mark, so nobody takes it for the editor: `docs/brand/gen_game_icon.py` makes it.

The name shown by the game (window, taskbar, main menu) is this one: a packaged game reads it from its executable, a game being made from the project file. The `title` in the code only names the folder of the saved games, and is shown when there is no project.

The settings are a table, `crates/oxide_editor/src/project_settings/catalog.rs`: a new one is a line there, with the key it has in the file, and the window and the control API have it. From outside: `project.settings`, `project.set key=package.version value=1.0.0`, `project.settings.open section=game`.

## Layout

The layout is made of dockable tabs:

- drag a tab to reorder it, to move it to another group or to an edge (a new split);
- dragged out of the window it becomes a floating window; dragged over another editor window it docks again (in the centre as a tab, on the edges as a split);
- the layout of all windows is saved in `%APPDATA%\OxideEngine\editor_layout.json` (or in the folder of `OXIDE_EDITOR_CONFIG_DIR`, useful for test editors) and restored at start; **Window › Reset Layout** goes back to the default one, and the Window menu reopens closed panels;
- **Window › Fullscreen** (F11) makes the active editor window fill the whole screen, without the Windows frame and taskbar, and gives it back its size with a second press. It works during Play too (the key is the editor's, not the game's). From outside: `oxide editor window.fullscreen [on=true|false]`.

## Panels

- **Viewport**: Play-In-Editor, gizmo modes, snapping, view modes, statistics, restart of the game (with a project, it recompiles).
- **Large World** (Window › Large World, and the button in Level Settings): for a level of kilometres, of which only what is around the player and the camera is loaded ([large-worlds.md](large-worlds.md)). The map shows the level from above: the squares with something in them, brighter where there are more objects, in blue those that are loaded, in orange those on their way, and around what the level is loaded. A drag moves it, the wheel zooms, a click takes the camera there. Below there are the settings of the level (how far it is loaded, the size of the squares). In a level like the others the panel has the button that makes it a Large World. In the **Outliner** every object is listed, dimmed when it is not loaded: a click selects it and loads it, and **Why Is It Loaded?** in its menu says why it is there, or is not.
- **Outliner**: the `ChildOf` hierarchy, search, drag to change parent, rename. It follows the selection: when you select something in the viewport (or anywhere else), its parents and folders open and the list scrolls to it, without taking the focus or bringing the Outliner to the front.
- **Details**: an inspector generated from the reflection schema, Add and Remove Component. A yellow **Reset to Default** arrow appears at the end of every row whose value differs from the component's default (`Default` through reflection; for a Tarsia script setting, the script's value); a click puts it back with undo (`entity.reset_field` in the control API). Next to **Scale** a lock (`details.scale_lock`, remembered in the preferences) makes one axis scale the other two in proportion. A color row opens the color picker with a click on its swatch or a double click on its name. A row that holds an asset (mesh, material, material slot, texture, script, sound…) opens the list of assets with a click; a **double click** opens the asset in its editor, like the Content Browser, and so does the **Open** button next to it (the arrow out of a box), with **Show in Content Browser** beside it. **Edit › Edit Asset** (Ctrl+E) opens the editor of the first asset the selection uses, as Ctrl+B finds it in the Content Browser. From the command line: `details.open_asset` lists the assets Details shows for the selected entity and opens one (`{ "path": … }` or `{ "index": n }`).
- **Output Log**.
- **Content Browser**: the folders of `Content`, a grid with thumbnails, search and a filter by type. A glTF dragged into the viewport enters the scene, with undo. With a text or a type filter the view shows the results of all subfolders, with a bar "Filtering: … · N of M · Clear". A single click selects (a sound plays as a preview), a double click opens the asset in a **document** (a sound opens in the waveform editor, see [audio.md](audio.md)); a scene (`.scn.ron` in Content) opens in the level on double click, with a confirmation if there are unsaved changes. Folders are the folders on disk (empty ones too, also when made in Explorer): New Folder, Rename (F2), Delete and moving by drag (assets and folders onto a tile, the ".." tile or a tree row) work in the grid and in the tree; a move keeps GUIDs and settings (`AssetRegistry::rename_many`) and rewrites the paths in the text assets (`content_ops.rs`). Ctrl+click and Shift+click select several items (`ProjectState::picked`, valid while it holds the primary item), Ctrl+A all of the folder, Delete sends the selection to the Recycle Bin after one question.
- **Procedural graphs** (`.oxproc`, New › Procedural Graph in the Content Browser, a double click opens them in a document): nodes that say where models go, so a wood, an orchard or the lamps along a road are placed by rules ([procedural.md](procedural.md)). A drag into the viewport, or Add › Environment › Procedural Content, puts one in the level: a box as large as the area it fills, or a spline. What is on the canvas is seen in the level while it changes; under each node there is how many points come out of it, and what is wrong is written in red on the node. The canvas is that of the Materia Editor: the same keys and gestures.
- **Vertex Paint** (Shift+3): a brush for the vertex colors of the objects of the level, which the materials read. See [vertex-paint.md](vertex-paint.md).
- **Import Settings**: texture compression, options of a model (pivot, scale, axes, normals, collision…), clustering of glTF lights, Reimport.

A change in `Content/` reimports on its own and the game reloads the changed assets (hot reload), reported in the Output Log. Details are in [asset-pipeline.md](asset-pipeline.md).

## The color picker

The same picker everywhere a color is edited (Details, materials and instances, effects, landscape): a hue ring with the saturation/value square inside, opacity, the previous color (a click restores it) next to the new one, RGB 0–255, hex and Intensity (above 1 a color is a light). The **eyedropper** (or I) takes the color of any point of the screen with the next click, the level in the viewport included; the click does not reach what is under it, and Escape or a right click cancels. The row of **recent colors** is shared by all pickers and kept in the editor preferences (`color.recent`; `color.sample` reads a pixel of the screen as the eyedropper does).

## The viewport

- Click to select; Ctrl+click adds or removes. The selection happens when the button goes up without the mouse having moved, so a drag never changes it.
- **Selection outline**: the selected meshes have an outline of constant width in pixels, orange by default, brighter for the main selection (the one with the gizmo) and a dimmer shade for the others. Where a selected mesh is hidden behind other geometry the outline goes on, fainter, so you see where it is. With **Editor Preferences › Viewport › Hover highlight** on (off by default: it casts a ray at every mouse move, which costs on heavy levels), the mesh a click would select, under the cursor, gets a thin light outline and a faint glow. A selected glTF model is outlined whole, skinned meshes follow their animation and Facet meshes are outlined too (a Facet mesh hidden behind another Facet mesh has no hidden outline). Show › **Selection Outline** turns it off; Game View and Play never show it. **Editor Preferences › Viewport** chooses its colour (six swatches), width (1 to 5 pixels) and the hover highlight; from the command line `viewport.selection_style` (`{ "color": "#ff8f1f", "width": 3, "hover": true }`) and `viewport.show outline=false`. It is drawn by the game (`crates/oxide_render/src/outline/`): the outlined meshes are drawn again into a small mask after the opaque pass (Facet instances are read from its visibility buffer), then a pass after tonemapping and antialiasing draws the line with a soft one-pixel edge, under the transform gizmo, only in the rectangle of the picture the outlined meshes cover (the whole picture for skinned and Facet meshes, whose boxes are not known there). On the Showcase template, RTX 4080, about 0.03 ms for the mask and 0.03 ms for the line at width 2 (`selection_outline_mask` and `selection_outline` in `profiler.snapshot`).
- The view starts from the camera of the level, when the level arrives; if you have already moved, it stays where you are.
- The mouse moves the camera (`crates/oxide_remote/src/editor/camera.rs`):

  | Mouse | Camera |
  |---|---|
  | Right button + move | Look around; with it WASD to fly, Q/E down and up, the wheel changes the speed, Shift runs |
  | Left button + move | Up and down move forward and back on the ground (the height stays), left and right turn |
  | Middle button + move | Pan: the camera goes with the mouse (not inverted) |
  | Wheel | Forward and back, by a step that grows with the camera speed |
  | Alt + left button | Orbit around the pivot |
  | Alt + right button | Dolly towards the pivot (right or up) or away from it |
  | Alt + middle button | Pan, as with the middle button |
  | F (keyboard) | Frame the selection |

  The **pivot** of orbit and dolly is the selection (the middle of the selected actors) when it is in the picture; otherwise the surface in the middle of the view, otherwise a point ten metres ahead. A pan moves what is under the cursor as much as the mouse moves. With the real mouse the cursor hides during a drag and comes back where it was.
- **Alt + drag a gizmo handle** duplicates the selection and drags the copies, the originals stay where they are (any mode: move, rotate, scale). The copies become the selection; the whole thing is one undo step, Escape during the drag removes the copies.
- **Shift while moving** with the gizmo: the camera follows the dragged actor, keeping its place relative to it.
- W, E and R move, rotate and scale with the gizmo, which acts on all selected entities. They also work with the focus on the Outliner or Details, but not while you type in a field. The gizmo is drawn over the geometry, at the same size on screen at any distance: X red, Y green, Z blue, the handle under the cursor in yellow, the others faded while you drag.
  - **Move**: arrows with solid cones for one axis; the small squares between two axes move along both (the blue one on the ground, X and Y); the circle at the centre moves freely in the plane of the view.
  - **Rotate**: one ring per axis, the half behind the centre fainter. While you drag, the swept angle is shaded on the ring and written in degrees (with the rotation snap, in its steps).
  - **Scale**: solid cubes for one axis, the squares between two axes scale both together, the cube at the centre all three (drag right or up to grow, left or down to shrink).
  - An axis that points straight at the camera fades out, and so does a square seen edge-on: neither can be grabbed then.
- **World or local axes**: the globe in the viewport bar (or **X**) turns the arrows and the rings to the axes of the selected object, and back to those of the world. Scale is always along the axes of the object. From the command line: `gizmo.set_space` (`world`, `local`).
- **Snapping**: each of the grid (move), rotation and scale snaps has an icon that turns it on or off and, next to it, its step (`0.1 m ▾`, `15° ▾`, `0.25 ▾`), which opens the menu with the snap's on/off entry and every step; picking a step turns the snap on. A snap turned off keeps its step for the next time, and the snaps with their steps are saved in the editor preferences (`snap`, `snap_steps` in `editor_settings.json`), so they are the same after a restart. With the grid snap the dragged actor lands on the world grid along the axes it moves on (an actor off the grid snaps onto it), the rest of the selection moves by the same amount; the rotation snap turns in steps of the angle, the scale snap rounds the scale to its steps. Holding **V** while moving snaps to the vertex under the cursor instead. From the command line: `viewport.snap` (`{ "translate": 0.5, "rotate": 15, "scale": null }`, `null` turns a snap off).
- The viewport bar also switches between Lit, Unlit and Wireframe; on the right it shows FPS, frame time and entity count.
- The grid is drawn by the game, only in the editor.
- The **Show** menu lists, each with its icon and a tooltip: Grid, Transform Gizmo, Actor Icons, Selection Outline, Sound Attenuation (the radii of every sound, see [audio.md](audio.md)), Colliders, Navmesh, Skeletons, Motion Paths (of the characters with [motion matching](motion-matching.md)), Volumes and Game View. From the command line: `viewport.show` with the same keys (`grid`, `gizmos`, `icons`, `outline`, `audio_radii`, `colliders`, `navmesh`, `skeletons`, `motion_paths`, `volumes`, `game_view`).
- **Volumes** (on by default): triggers, sensors, fog volumes and reflection probes have no picture of their own, so their outline is drawn in the colour of their icon, brighter when selected. Not while you play the game nor in Game View; they are there in Simulate and after Eject. A game shows its own through `oxide_runtime::editor_tools::Volumes`.
- **Ghosts**: with a Moving Platform selected, a see-through copy of it stands where it will arrive, turned as it will be, and a handle there drags the arrival point over the ground (with Shift, up and down). A component of a game can do the same (`oxide_runtime::editor_tools::Ghosts`, `Handles`): `src/patrol.rs` of the Showcase template is a commented example.
- **Radius handles**: the attenuation spheres of a selected sound can be dragged by their outline; the change is one undo step and Details follows (see [audio.md](audio.md)).
- **Look Through** (Ctrl+Shift+P, or the button that appears in the bar with a camera selected): the viewport shows what that camera of the level sees, with its field of view; again to go back, or move the view to stay there. From the command line: `viewport.look_through`. Used with the preview of a [Camera Rail](camera-rail.md).
- **Curves**: a field of type `EaseCurve` shows its curve and opens the curve editor ([curves.md](curves.md)).
- **Actor icons**: lights, cameras, Cameraman rigs, Player Starts, sounds, particle effects, splats, decals, reflection probes, fog volumes, the sky, Render and Level Settings and the stage devices show an icon where they are, the same size at any distance (an actor with a mesh shows its mesh instead, except lights). A click on an icon selects the actor, the selected ones have a yellow ring, lights take the colour of their light. **Icon colours** go by family, the same in the Add menu, the Outliner and the viewport (`oxide_protocol::icon_colors`): shapes and meshes clay orange, lights warm yellow, cameras white, sky, fog, probes and Render Settings blue, sound, particles and splats violet, the game UI cyan, the Live stage devices coral, the terrain green, an empty actor grey. The Add menu and the Outliner show each shape with its own icon (cube, sphere, plane, cylinder, capsule; in the Add menu the physics shapes with the lines of their fall), drawn in `docs/brand/icons/icons-shapes.ps1`: the Outliner reads the value of the entity's `Shape`, so a cube changed into a sphere in Details changes icon too. Show › **Actor Icons** turns them off; **Game View** (G, or the gamepad button in the bar) hides icons and grid to see the level as the game shows it. During Play they are never shown. The icons are the editor's SVGs: `crates/oxide_remote/build.rs` turns them into masks at build time and the game embeds them, so nothing is read from disk at run time and nothing travels from the editor. To give a new actor type an icon: its SVG in `crates/oxide_editor/assets/icons`, a line in `build.rs` and one in `ActorIcon` (`crates/oxide_remote/src/editor/icons.rs`).
- **Light controls**: with one point, spot or directional light selected, a small bar next to it in the viewport has its intensity (lumens, or lux for a directional light: drag right or left, it doubles every 60 pixels, Shift for small steps) and its colour (a click opens the color picker). Each change is one undo step. From the command line: `viewport.light` (reads them, `intensity` changes it).
- A **right click** on an object, without moving the mouse, selects it (or keeps the selection it is part of) and opens its menu: Change Mesh, Duplicate, Copy, Paste, Delete. **Add** is there too, also with a right click on nothing: what is chosen appears where the click was. The entries of every Add menu can also be dragged into the viewport. From the command line: `viewport.menu` opens it, `entity.create` with `viewport: [x, y]` adds where a click would. Moving the mouse with the right button down, the wheel or the flight keys make it a flight instead, and no menu opens.
- A click in the viewport gives it the keyboard focus.

The editor's menus open over the game, which stays visible around them. The game is hidden completely only by the command palette or while you drag a panel.

## The level is always there

The game lives in a process of its own, but you do not need to know: if it closes because of an error it restarts on its own with the scene as it was (unsaved changes, selection and undo included). While the code compiles you keep working, and a compile error leaves the previous level in place. After three errors in ninety seconds the editor stops retrying and shows the reason. A copy of the scene is kept in `.oxide/recovery/`: if the editor itself closes badly, it offers that copy when you reopen the project.

Reopening a project shows the level you had open last, at once: the executable of the last build starts while the current code compiles. The editor remembers both for this machine only, in `.oxide/state.toml` (`last_level`, `last_game_build`). Paths inside the project are relative to it, with `/`, so a project folder that was moved or renamed opens the same way; deleting the file just forgets them.

## Play-In-Editor

Play saves the scene in memory and starts the simulation; the viewport gets a green border and the PLAYING badge. Pause stops and resumes, Stop puts the scene back as it was before Play. During Play you see the game from its own cameras, without gizmos or selection in the viewport.

**Play with several players** (the button with the people, beside Play): 1 to 8. The viewport shows the first one, who hosts the match; every other player is a game in a window of its own, in the level as it is in the editor, unsaved changes included. Stop closes them all. The same menu makes the network between them slow (another country, another continent, a bad one), also while playing. The choice stays with the project on this computer. **Window › Players** has the same choices and, during Play, who plays: the delay of each, what their game sends and receives, and how often their character had to be put right; a click selects it. From the command line: `play.players players=3 network=far`, `play.start players=3`, `net.status`, and `player=2` on `play.key`, `play.mouse`, `game.brp` and `net.status` to speak with the game of another player. See `docs/multiplayer.md`.

**Simulate** (Alt+S, beside Play) starts the level without its player: physics, scripts and characters run, while you keep the camera of the editor, the selection and the gizmo. **Possess** (F8) enters the game from there. From the command line: `play.simulate`.

## Editing

Everything can be undone:

- **Add** (the menu at the top, and right click in the Outliner): empty entity, cube, sphere, plane, cylinder, capsule, directional, point and spot light, camera, and the Actors: the ones of the engine (**Character**, **Third Person Player**, **First Person Player**, **Door**, **Moving Platform**…) and the ones of the project, by category. The two players bring a camera when the level has none that follows the player. They appear in front of the editor camera.
- **Create Actor…** (right click on the selection) makes a reusable object of it, a `.oxactor` file: see [actors.md](actors.md). An instance is one row of the Outliner, blue; the tree of its objects is at the top of Details. **Edit**, **Create Variant**, **Create Actor from This…**, **Reset All Changes** and **Unpack Actor** are in its menu.
- **Duplicate** (Ctrl+D), **Delete** (Del), **Copy/Paste** (Ctrl+C/V), with the whole hierarchy.
- In the Outliner, Ctrl+click and Shift+click select several entities, F2 or double click renames, dragging an entity onto another changes its parent (onto the empty space, it goes back to the root).
- **Change Mesh** (right click on an object, in the viewport or in the Outliner) gives another mesh to all the selected objects that have one, a shape or a model: a cube, sphere, plane, cylinder or capsule, the model selected in the Content Browser, or the mesh of another selected object (Ctrl+click both, then right click the one to change). They stay the same objects, in one undo step: place, name, parent, children and the other components do not change.
  - A shape takes the size of the one before (the box around it); in the place of a model it has the size of the Add menu.
  - The collider made for a shape follows it, one of another size stays. A model brings the collision of its import settings, so the collider of the shape goes away.
  - From shape to shape the colour and the material stay. A model comes with its own materials; back to a shape, the first material chosen for its slots is kept.
  - From the command line: `oxide editor entity.change_mesh to=sphere`, `to=props/chair.glb` or `to=<entity id>`, on the selection or on `entities=[…]`. The code is `crates/oxide_runtime/src/change_mesh.rs`.
- **+ Add Component** in Details searches the types of the schema that have a default value; the ✕ on a component removes it.
- Numeric fields in Details are dragged: click, hold and move right or left (Shift for a fine step, Ctrl for a coarse one), with a single undo entry per drag. A click without dragging opens text editing.
- A typed value is kept with **Enter**, **Tab** (which opens the next field; Shift+Tab the previous one), a **click outside** the field (the viewport included) or the **arrow keys**, which move it one step up or down (a degree for angles, a tenth for positions and scales, a hundredth of the range for bounded values; Ctrl ten times larger) and keep it. **Escape** drops what was typed. After that, and after a drag, the keyboard is of the panel again: Ctrl+Z undoes the change.
- A numeric field accepts **math** (`crates/oxide_editor/src/number_expr.rs`): `+ - * / % ^`, parentheses, a decimal point or comma (`2*3+1`, `(1,5+2)/2`); an optional `=` in front (`=1.5*2`); a change relative to the current value with `+=`, `-=`, `*=`, `/=` (`+=0.5` moves by half a metre); the other components of the same vector by name, `x`, `y`, `z` (`w`; `r g b a` for a script colour), with the values shown in the panel (`x*2` in the Y of a location; degrees for rotations), which is the start of spreadsheet-like references; the constants `pi`, `tau`, `e` and the functions `sqrt`, `abs`, `round`, `floor`, `ceil`, `sin`, `cos`, `tan` (degrees), `min(a, b)`, `max(a, b)`. Text that is not valid leaves the value as it was. The same holds for the number fields of the material, effect, landscape and other editors, without the names of the other components. With the scale lock on, a typed scale scales the other axes in proportion too.

Scenes are `.scn.ron` files (a Bevy `DynamicWorld`). Only the module `oxide_runtime::scene` knows the format.

## Documents

The row under the menus has a tab for the scene (the level editor) and one for each open document. An asset editor (double click in the Content Browser) has its own dock, Preview and Details, with the layout remembered per asset type. A tool (Output Log, Content Browser, Audio Mixer…) becomes a document when you drag its tab onto the bar or choose "Open as Document" from the tab's menu; when closed it goes back to the scene's dock. Tabs are reordered by dragging, ⧉ detaches one into its own window (which has "Attach to Editor" to dock it again) and ✕ closes it. The game stays in the scene's document: switching to another document hides it.

From the command line: `document.list`, `document.open`, `document.close`, `document.focus`, `document.detach`, `document.attach`, `document.move`.

## Output Log

The **Output Log** button at the end of the status bar opens the log as a drawer that slides up from the bottom. It closes with another click, with Esc or by clicking outside, in the viewport too, and its height changes by dragging its top edge. A double click detaches the log into a window. If the Output Log is already in the layout, the button brings it to the front; "Dock in Layout" puts it back under the viewport. A dot marks warnings or errors not seen yet.

At the top left you choose the log to look at, **Editor** or **Package**: the second has all the output of File › Package Project, with a clear line at the beginning and one at the end. When a project opens, the editor log writes a separator line with its name.

Every session is also a file, `.oxide/logs/Editor-<date>_<time>.log` in the project: the lines of the editor, of the game and of the packaging, each with its time, level and source (`[Editor]`, `[Game]`, `[Package]`), written one by one as they arrive. After a crash the file is complete up to the last line; a panic of the editor is written there with its backtrace, and a session that ended well finishes with "Editor closed". A file stops at 100 MB, with a line that says so: a message written at every frame does not fill the disk. The **Timestamps** button of the Output Log shows or hides the time of each line in the panel (also in Editor Preferences › Appearance); the file always has it. Clear empties the panel, not the file. When a project opens, the logs of the last three sessions are kept beside the new one and the older ones are deleted; **Editor Preferences › Startup › Logs to keep** goes up to ten. **Help › Open Logs Folder**, or the folder button of the Output Log, shows them in Explorer.

From the command line: `log.files` answers with the folder, the file of this session and those kept, the most recent first; `command.run command=help.open_logs_folder` opens the folder. The code is in `crates/oxide_editor/src/log_files.rs`. The folder is not a cache: whatever clears `.oxide/` must leave it alone.

## Notifications

Outcomes you would not see elsewhere (a failed save, build or import, packaging) appear at the bottom right, also over the game. They close with the ✕ and stay in the **bell** next to Output Log, where you also find an activity still in progress.

From code: `Toast::error(title).text(…).show_log().show(cx)` (`crates/oxide_editor/src/toasts.rs`). From the command line: `toast.list`, `toast.show`, `toast.dismiss` and `toast.action`.

## Git

The button with the branch in the status bar says what is not committed and commits it; the Content Browser marks new and changed assets. See [git.md](git.md).

## Shortcuts and commands

**Ctrl+P** opens the command palette. Shortcuts are changed in **Edit › Editor Preferences… › Keyboard Shortcuts** and saved in the settings. The defaults:

| Shortcut | Action |
|---|---|
| Ctrl+Z, Ctrl+Y | Undo, redo |
| Ctrl+S, Ctrl+O, Ctrl+N | Save, open, new scene (*New Scene*: an empty one, an empty Large World, or the level of a template, which comes into the project with all it uses) |
| F | Frame the selection |
| X | Gizmo along the axes of the world or of the object |
| Shift+3 | Vertex Paint |
| G | Game View: hide actor icons, grid, selection outline and radii |
| Ctrl+Shift+P | Look Through the selected camera, again to go back |
| Alt+P, Shift+Esc | Start Play, stop it |
| Alt+S | Simulate: Play without the player |
| Alt+4, Alt+3, Alt+2 | Lit, Unlit, Wireframe |
| Alt+8 | Shader Complexity (Visualize › Optimization, see [shader-complexity.md](shader-complexity.md)) |
| Ctrl+Space | Open the Output Log |
| F1 | Keyboard Shortcuts |
| F11 | Fullscreen: the editor window fills the screen, again to go back |

The **Help** menu has "Keyboard Shortcuts" (all the shortcuts in force, by area, read from the same table you customize in the preferences), "Check for Updates" and "About OxideEngine" (brand, version, updates, the versions of Bevy and GPUI, credits).

Every action is also available from `oxide editor`; `oxide editor command.list` lists them.

## Preferences and language

The interface is in English, with support for other languages (`crates/oxide_materia/src/i18n.rs`: the English text is the key, a language is a JSON table of translations). There are no translations yet. The font is Roboto 3 (SIL OFL 1.1, in `crates/oxide_editor/assets/fonts`), embedded in the executable.

**Edit › Editor Preferences…** is a window of its own: the sections on the left (Appearance, Viewport, Build, Startup, Region & Language, Keyboard Shortcuts) under a search over every setting, the settings of the chosen section on the right, each with its title, description and control. A setting changed from its default has a yellow dot and a Reset to Default arrow; the footer resets the section or everything. Saved in `%APPDATA%\OxideEngine\editor_settings.json`.

Every preference is data in `crates/oxide_editor/src/preferences/catalog.rs` (key `<section>.<name>`, section, title, description, kind); the window draws from it and the control API reads and writes the same keys, also from the Project Browser: `preferences.list` (with values, defaults, options), `preferences.get`, `preferences.set` (`null` = default), `preferences.reset`, and `preferences.open` with `key` to open the window on one setting, scrolled to and highlighted (`editor.screenshot window=preferences` captures it). Keyboard shortcuts are `keyboard.<command id>`. A new preference is a field in `Settings`, an entry in `SETTINGS` and a line in `value_in` and `set`.

## For contributors: drawing over the viewport

The game window is a native window of another process, and GPUI on Windows cannot draw over a native window. So the game window is clipped (`SetWindowRgn`) wherever the editor draws something over the viewport: menus, submenus, notifications, the Output Log drawer. The game keeps its size and is only cut out.

Nothing has to declare this by hand: at every paint the editor looks at where the viewport is not on top. It is enough for the element to call `occlude()` (`workspace/overlays.rs`).

The Outliner has tree guide lines and an icon per entity type. The editor's icons are in `crates/oxide_editor/assets/icons` (registry in `src/icons.rs`) and are regenerated from `docs/brand/icons/build.ps1`.
