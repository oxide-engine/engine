# Add-ons

Status: built (issue #210). The first real add-on is [Text to Animation](text-to-animation.md)
(#204); the last section says where what it needs is found here. To write one, start from [Writing one](#writing-one).

An add-on is a **program of its own** that brings panels, commands and asset types into the editor. It describes them as
data; the editor draws them, in its own style, docked like its own panels.

A program apart and not a library, because Rust has no stable binary interface: a library would have to be rebuilt for
every build of the editor, and its crash would take the editor down. The editor and the game already live side by side
this way. It also means that an add-on can be written in any language and can have a licence of its own.

## In one page

```text
 editor ── starts it when needed, stdin/stdout, JSON Lines ──► add-on ──► its own backends, if any
   │                                                             │
   │ ◄── view of a panel, progress, results ─────────────────────┤
   │ ──► events (a click, a segment dragged), commands ─────────►│
   │ ◄── methods of the control API (content.import, …) ─────────┘
```

- One folder, one manifest: `TextToAnimation.oxideplugin`, TOML like the `.oxideprj` of a project. Installed for the user,
  never carried by a project.
- The same JSON-RPC 2.0 both ways, over the pipes of the process. No port is opened.
- What an add-on asks of the editor are the methods of the control API that exist already: no second way to do things.
- What an add-on offers is in `command.list`, in the palette and in `oxide editor …`, like the editor's own commands.
- The interface never waits for an add-on: one that hangs or crashes leaves a message in its panel, and nothing else.

## The package

```text
text-to-animation/
  TextToAnimation.oxideplugin
  bin/…              the program and its libraries
  icons/*.svg        one colour, drawn in the colour of the editor
  locales/it.json    { "English text": "translation" }, as in the editor
  licenses/*
```

```toml
id = "altercode.text_to_animation"   # publisher.name: never changes
name = "Text to Animation"
version = "1.0.0"
api = 1                              # the version of this protocol
publisher = "Altercode"
description = "Animation clips from a prompt, on your machine."
icon = "text-to-animation"           # icons/text-to-animation.svg, or an icon of the editor
license = "licenses/EULA.md"
website = "https://…"
update = "https://…/release.json"    # optional: where newer versions are announced, see "Newer versions"
program = "bin/text_to_animation.exe"

[[panel]]
id = "library"
title = "Text to Animation"
icon = "text-to-animation"
place = "right"                      # left, right, bottom, center: where it opens the first time

[[asset]]                            # a type of file in Content, see "Assets of an add-on"
id = "text2anim"
name = "Text to Animation"
color = "#c07be0"
icon = "text-to-animation"
new = true                           # the user can make one: Create in the Content Browser
panels = [                           # its window, like that of an .oxanim
  { id = "takes", title = "Takes", place = "left" },
  { id = "preview", title = "Preview", place = "center" },
  { id = "timeline", title = "Timeline", place = "bottom" },
]

[[command]]
id = "generate"
label = "Generate Animation"
icon = "generate"
tooltip = "Make a clip from a prompt"
menu = ["tools", "content:animation"]  # the Tools menu, and that of the .oxanim files
panel = "library"                    # opens when a person chooses it from a menu that gives no arguments
key = "ctrl-shift-g"
args = [
  { name = "prompt", type = "string", required = true },
  { name = "seconds", type = "number", default = 5, min = 1, max = 10 },
  { name = "loop", type = "bool", default = false },
  { name = "asset", type = "asset" },   # with a "content:" menu, the file it was chosen on
]

[[setting]]                          # in Edit > Add-ons
id = "memory"
label = "Memory"
type = "choice"
default = "balanced"
options = [{ id = "balanced", label = "Balanced" }, { id = "gpu", label = "All on the GPU" }]

[[download]]                         # see "Large downloads"
id = "models"
name = "Kimodo and text encoder"
```

Everything that can be known without starting the program is in the manifest: menus, icons, shortcuts, panels and
settings are there before the program runs, and cost nothing.

`api` is a plain number. As everywhere in the engine there is no compatibility with the past: an editor that speaks
another version says "made for another version of the editor" and does not start it.

### Where things are

| What | Where |
|---|---|
| Installed add-ons | `%LOCALAPPDATA%\OxideEngine\addons\<id>\<version>\` |
| Data of an add-on: models, caches | `%LOCALAPPDATA%\OxideEngine\addon-data\<id>\`, or a folder chosen by the user |
| Temporary files for a project | `<project>\.oxide\addons\<id>\` |
| On or off, settings, licences accepted | `addons.json`, with the installed ones; the editors that are open follow it |
| Its log | *Output Log* and the log file of the session, with its name in front |

With `OXIDE_EDITOR_CONFIG_DIR` set, the first two move into that folder: tests never touch the user's.

### Install, turn off, remove

From **Edit › Add-ons**, or from the CLI:

| | |
|---|---|
| `oxide addon install <file.zip \| address>` | a zip with the manifest at its top; an address gives a `release.json` with size and SHA-256, like the updates of the editor |
| `oxide addon list`, `enable`, `disable`, `remove` | |
| `oxide addon new <folder>` | a small add-on that works, to start from |
| `oxide addon build <folder>` | builds it with cargo and puts the program in the package |
| `oxide addon link <folder>` | uses a folder as it is, for who writes one: when its program is built again, the editor starts it again. It asks like an install, the first time for that folder |
| `oxide addon pack <folder>` | checks it and makes the `.zip` |

The files of a package are replaced or removed whole: while its program runs in some editor the add-on is turned off for a moment, and if the program
does not end nothing is touched. Removing stops its downloads too.

Turning one off stops its program and takes away panels, menus and commands at once, with no restart of the editor.
Removing asks what to do with the data, and says how much it is: models of 9 GB must not stay forgotten on a disk.

A saved layout may name a panel whose add-on is missing or off. Its place is kept, and the layout comes back as it was. One that is
off says so, with *Turn On*; for one that is not installed the panel says "This panel belongs to altercode.text_to_animation, which is
not installed", with *Add-ons…*, which opens the window.

### Newer versions

The address in `update` gives a `release.json`, the one that `oxide addon pack` prints:

```json
{ "id": "altercode.text_to_animation", "version": "1.1.0", "api": 1, "file": "text_to_animation-1.1.0.zip", "size": 54000000, "sha256": "…" }
```

The editor reads it when *Edit › Add-ons* opens and, if *Check for updates* is on in the preferences, together with its own check: when it starts,
then once a day (only an editor installed by the setup checks by itself). When the version there is newer and its `api` is the one of this
editor, the row of the add-on says "Version 1.1.0 is available", with *Update…*: it downloads the zip and asks as for an installation. Nothing
is installed by itself.

- Versions are compared number by number, `0.10.0` after `0.9.0`; `1.1.0-beta.2` comes before `1.1.0`.
- A server that does not answer shows nothing. A `release.json` with another `id` is refused, with a line in the Output Log.
- An add-on made for another `api` cannot be read, not even its address: it is installed again by hand, from its file or its address.
- A linked folder is never looked up: who works on it knows its version.
- `addon.list` has the newer version in `update`, or `null`.

### Trust

An add-on runs with the rights of the user, and nothing here is a cage: it can read files, use the network, start other
programs. So:

- The install says it in plain words, with publisher, version, licence and origin, and waits for the user. Neither an
  agent nor the CLI can accept in their place: from the CLI the question is asked in the terminal, with no `--yes`; from the control
  API (`addon.open`) the window opens on the question, and `editor.mouse` and `editor.key` do not reach it: they stop, also halfway, as soon as
  the window asks something.
- Using a folder (`oxide addon link`) turns on a program too, and asks the same with the folder in view, in the terminal or with *Edit › Add-ons › Install › Use a Folder,
  While Writing One…*. Only the folder that is already in use is linked again without a question.
- **A project never carries a program and never starts one.**
- An add-on starts only when it is needed: its panel is shown, one of its files is opened, one of its commands is run.

## The program

The editor starts it with its pipes, no console window, in a job object: it dies with the editor, and so does every
program it started. `stdin` and `stdout` carry the protocol, one JSON object per line, UTF-8; `stderr` goes to the log.

The editor opens with `hello`, and waits 20 s for the answer (any will do):

```json
{"jsonrpc":"2.0","id":1,"method":"hello","params":{"api":1,"build":"2026123114","language":"en",
 "project":{"name":"MyGame","root":"N:/…/MyGame","content":"N:/…/MyGame/Content","temp":"N:/…/MyGame/.oxide/addons/altercode.text_to_animation"},
 "package":"C:/…/addons/altercode.text_to_animation/1.0.0","data":"C:/…/addon-data/altercode.text_to_animation",
 "settings":{"memory":"balanced"},"downloads":[]}}
{"jsonrpc":"2.0","id":1,"result":{}}
```

| From the editor | |
|---|---|
| `command.run { command, args, task }` | a command, from a menu, a key, an agent |
| `panel.show`, `panel.hide { panel, document? }` | a panel is on screen, or no longer |
| `panel.event { panel, document?, element, event, … }` | the user did something, see below |
| `document.open`, `document.text`, `document.close` | a file of the add-on's type |
| `task.cancel { task }` | stop what is going on |
| `settings.changed`, `project.changed`, `selection.changed`, `downloads.changed` | news |
| `ping` | is it there? Any answer will do |
| `shutdown` | 3 s to end by itself, then it is closed |

| From the add-on | |
|---|---|
| `panel.set { panel, document?, view }` | what the panel shows now |
| `document.edit { document, data, label, gesture?, merge? }` | a change to its file |
| `task.update { task, stage, fraction?, left? }`, `task.done { task, result }`, `task.failed { task, error }` | work that takes time; the error `canceled` is for work that the user stopped, and is not shown as a failure |
| `downloads.need { id }` | asks for a download: the editor shows size and licences |
| `dialog.open { title, view, accept }` | a small window with the same elements as a panel; the answer is the values, or nothing if the user closed it |
| `log { level, text }` | |
| any method of the control API | `content.import`, `content.create_folder`, `animation.edit`, `entity.list`, `toast.show`… |

The methods of the control API go through the same function as those that come from the CLI: same names, same checks, same
errors. They run in the editor that started the add-on, so with two editors open there is no doubt about which one.
A task belongs to a command or is opened by the add-on. While its panel is out of sight, a task shows as a notice with progress
and *Cancel*, as the import does.

**When something goes wrong.** An add-on that ends by itself leaves in its panels "Text to Animation stopped", the last lines of
its log and *Restart*; it is not started again by itself. One that the user stopped says so, with *Start*, until something of it is asked for. One that does not answer for 10 s says "is not answering", with *Stop*;
long work is a task and is not subject to this. A view with a mistake is refused whole, with the element and
the reason, in the log and in the answer: the panel keeps the last good one.

## Panels

A panel is a tree of elements. The add-on owns the state and sends the whole view when it changes; the editor finds what is
different and redraws that. Every element that the user can touch has an `id`, which must stay the same from a view to the next.

```json
{"type":"column","children":[
  {"type":"notice","kind":"warning","text":"The take no longer matches the prompt.","action":{"id":"regenerate","label":"Generate Again"}},
  {"type":"text_input","id":"prompt","label":"Prompt","value":"a tired walk","lines":3,"placeholder":"What does the character do?"},
  {"type":"number","id":"seconds","label":"Duration","value":5,"min":1,"max":10,"step":0.1,"unit":"s","slider":true},
  {"type":"row","children":[
    {"type":"button","id":"generate","label":"Generate","icon":"generate","primary":true,"tooltip":"About 4 s on this machine"},
    {"type":"toggle","id":"loop","label":"Loop","value":true}]}]}
```

| Element | For |
|---|---|
| `column`, `row`, `section` (opens and closes), `split`, `spacer`, `separator` | order |
| `text` (title, normal, dim, code), `link`, `image`, `badge` | to read |
| `notice` (info, warning, error) with an action | what the user must know, and the button that solves it |
| `button`, `icon_button` (tooltip compulsory), `menu_button` | to do |
| `text_input`, `number` (field or slider), `toggle`, `choice`, `color`, `asset` (chosen from Content, by type), `save_as` (a folder of Content and a new name) | to set |
| `list` | rows with icon, title, second line, badges, buttons, menu; one or many chosen |
| `progress` | how far, the stage, how long is left, *Cancel* |
| `timeline` | below |
| `preview` | below |

There is no free drawing and no HTML in a panel: it is what keeps every add-on in the style of the editor, readable by an agent and
right on every screen. What is missing is added to this list, for everyone.

**Typing and dragging are the editor's.** While the user writes in a field or drags a handle, the editor shows
their value at once and does not let an older view overwrite it. The add-on gets `change` events with `done: false`,
at most 30 per second and only the latest, then one with `done: true`. So a slow add-on never makes the hand feel slow.

**A gesture always ends.** The last event with `done: true` comes also when it says nothing new, and after *Escape*, with the value of
before. All the events of a gesture have the same number, `gesture`, that no other has: it is how the editor knows what one Undo takes back.
What is being typed in a box ends before anything else that the user does in that window: a click on another segment never finds
words that still belong to the first. A dialog is a window of its own: the add-on hears its values only when it is accepted.

**The keys of a menu.** An entry of the menu of a `list` or of a `timeline` can have a `key`. It works on what is chosen while that list or timeline has
the focus. There *Delete*, *Duplicate*, *Copy* and the like never reach the objects of the level, not even without such an entry.

The texts of the add-on are its own: the editor looks them up in the `locales/` of the package, with the same rule as its own strings
(English is the key). Icons are the names of the package or those of the editor.

### The timeline

For segments one after another (a sequence of actions), or free on several tracks (events, sounds, cameras).

```json
{"type":"timeline","id":"segments","clock":"main","unit":"seconds","sequence":true,"add":true,"tracks":[{"id":"main","segments":[
  {"id":"s1","label":"walks forward","start":0,"length":5,"min":1,"max":10,"snap":0.1,"color":"#5b8def","badge":"3"},
  {"id":"s2","label":"stops and looks around","start":5,"length":3,"overlap":0.33,"state":"stale","tooltip":"The segment before it changed"},
  {"id":"s3","label":"sits down","start":8,"length":2,"state":"empty"}]}],
 "markers":[{"id":"step","at":1.2,"label":"footstep"}],
 "menu":[{"id":"duplicate","label":"Duplicate","key":"ctrl-d"},{"id":"delete","label":"Delete","key":"delete"}]}
```

- Ruler in seconds or frames, wheel to zoom, middle button to move, as in the timelines of the editor.
- Drag the edge of a segment for its length, the segment to move it (with `sequence`, to change its place in the order),
  the ruler to move the playhead. *Escape* during a drag puts it back, and the add-on is told.
- `overlap` is the part shared with the segment before, drawn as a fade. `state`: normal, `stale` (yellow edge), `empty` (dashed), `busy`.
- Events: `select`, `resize`, `move`, `add`, `open` (double click), `marker`, `menu`, `seek` (only without a `clock`).

### The preview

The animation studio of the editor, inside the panel of an add-on: the character that moves, orbit, zoom, play, loop, bones,
as for an `.oxanim`.

```json
{"type":"preview","id":"stage","clock":"main","character":"characters/mannequin/mannequin.oxanim",
 "clip":{"file":"C:/…/take_03/clip.glb","name":"take","retarget":true},
 "overlays":[
  {"type":"path","id":"walked","points":[[0,0,0],[0.4,0,0]],"color":"#5b8def","ticks":0.5},
  {"type":"path","id":"asked","points":[[0,0,0],[3,1,0]],"color":"#5b8def","dashed":true},
  {"type":"marker","id":"heading_s2","shape":"arrow","at":[3,1,0],"yaw":90,"drag":"turn","snap":15},
  {"type":"marker","id":"goal_s2","shape":"point","at":[4,3,0],"drag":"floor"}]}
```

- `character` is an `.oxanim` or a model of Content; without it, the skeleton of the clip is shown.
- `clip.file` may be **outside Content**, in the folders of the add-on: a take is seen on the character before it becomes
  an asset. The retarget is the engine's own, the one the game will use.
- `overlays` are lines and handles in the space of the character, metres, Z up, X forward ([axes.md](axes.md)). `drag` says how one moves: along the
  `floor`, or `turn` on itself. The editor draws them over the image with the camera of that very image, so they stay on the character while it moves.
- Events: `change` for a handle, `floor` for a double click on the ground (with the point), `select`.
- A timeline and a preview with the same `clock` go together: play, seek and loop are the editor's, with no message in between.

The studio is in the game, so the preview is there when the game is running in the editor, as for the other animation windows.

## Assets of an add-on

What the user makes with an add-on is often a document: the prompt, the takes, the settings. It is a file in Content like the others, with its
colour, icon, window, rename, duplicate, delete and references.

- The name ends with the type and `.oxdoc`: `tired_walk.text2anim.oxdoc`. One extension for all, so that Content knows the file also
  where the add-on is not installed or is off: there it opens as a plain file, its text to read and its details, and nothing touches it. If the add-on goes away
  while the document is open, its panels say so, with *Add-ons…*.
- The file is JSON: `{ "addon": "altercode.text_to_animation", "type": "text2anim", "data": { … } }`. Only `data` is the add-on's.
- Large files go beside it, in the folder `tired_walk.text2anim.oxdocdata/`, which moves, is copied and is deleted with the document
  (the *companions* that landscapes and music already have).
- Neither ends up in the packaged game: the game uses what the add-on made, such as a `.glb`.

**Draft, undo and save are the editor's.** The add-on gets the content with `document.open`, sends views for the panels of that window, and changes
the document with `document.edit`: the whole new `data` and a label ("Change Duration"). The editor keeps the history. Undo sends back the content of before with
`document.text`, and the add-on shows it. So every add-on has Ctrl+Z, the dot on the tab, Save, Revert and the question at closing with no code. A file changed on
disk by git or by another program arrives in the same way.

**One gesture is one step of Undo.** A `document.edit` made for an event carries its `gesture`: all that comes from the same one is a single step, the
last edit included, and two gestures are never one. With the crate `oxide_addon` it goes by itself for what is changed inside `Addon::event`; in another
language copy the number from the event. `merge` is for changes that come from no gesture, such as the results of a task: those in a row with the
same one are a single step. A Save closes the step too, so that Undo can come back to what was saved.

## Commands and agents

A command of an add-on is `<id of the add-on>.<id>`: in the palette, among the shortcuts, in the menus asked for by the manifest, in `command.list`
with its arguments, and in `command.run`:

```powershell
oxide editor command.run command=altercode.text_to_animation.generate prompt="a tired walk" loop=true wait=true
```

With `wait`, the answer comes at the end with the result (`{ "clip": "animations/tired_walk.glb" }`); without, the number of the task, for `task.list` and `task.cancel`.

**From a menu.** A person who chooses a command from *Tools*, the palette or with its key gives it no arguments. If it has some, and names a `panel`, that panel
opens instead, to say them there: also when none is `required`, because the add-on may need one of two. Without a `panel`, a command runs with its defaults, and
one with a required argument opens the first panel of the manifest. From the menu of a file it has the argument `asset`, and runs, unless a required one is missing.

The methods of the control API: `addon.list`, `addon.open`, `addon.enable`, `addon.restart`, `addon.stop`, `addon.log`, `addon.settings`, `addon.downloads`,
`task.list`, `task.wait`, `task.cancel`, and `addon.view` / `addon.event`, which read a panel as data and act on one of its elements. An agent, and our
tests, use a panel exactly as a hand does, without the mouse:

```powershell
oxide editor addon.view addon=sway panel=controls document=characters/walk.sway.oxdoc
oxide editor addon.event addon=sway panel=controls document=characters/walk.sway.oxdoc element=degrees event=change value=20
```

## Large downloads

Models and libraries that would make the package too big. The editor does them, because it does them well already for its updates
(in parts, from where it had stopped, with the checksum).

```toml
[[download]]
id = "models"
name = "Kimodo and text encoder"
licenses = [
  { name = "NVIDIA Open Model License", file = "licenses/nvidia.txt", url = "https://…" },
  { name = "Meta Llama 3 Community License", file = "licenses/llama3.txt", url = "https://…", notice = "Built with Meta Llama 3" },
]
files = [
  { url = "https://…/motion.gguf", path = "motion.gguf", size = 1080000000, sha256 = "…" },
  { url = "https://…/text-q8.gguf", path = "text-q8.gguf", size = 8100000000, sha256 = "…" },
]
```

- Nothing starts by itself. The dialog says what it is, how much it weighs, how much space is left, in which folder, and
  shows the licences. **Only the user accepts them**: an agent that asks for it opens the dialog, and is told so.
- The licences accepted are remembered with the text that was on the screen; a new text is asked again.
- Pause, cancel, resume after a restart of the editor; a file gets its name only once its checksum is right.
- The folder can be changed, also to one that already has the files: they are checked and used. In a folder chosen by the user a file with the same
  name and another content is never replaced: the download stops before it starts, and says which file it is.
- One editor at a time downloads a file; another one says so, and shows it when it is ready.
- Only `https`, also where a server sends elsewhere, and no file without its `sha256`. `http://127.0.0.1:<port>` is for trying.
- `notice` is always in view in the panels of the add-on, where a licence demands it.

## Writing one

```powershell
oxide addon new MyAddon
oxide addon build MyAddon
oxide addon link MyAddon          # asks you, the first time: an agent leaves this one to a person
```

Then *Window › Sway* in the editor. It is the sample of the repository, `samples/addon_sway`, with another name: a panel, a command, a document with Undo,
a timeline of segments, a preview with a handle, a dialog, a task with progress and a `.glb` in Content, in some 500 lines. Change `src/main.rs`, build again: the
editor starts it again by itself, and its panels and documents come back.

- The crate `oxide_addon` is the loop on the pipes (`Addon`, `run`), the calls to the editor (`Editor`), the work that takes time (`Task`), the views written short
  (`view`) and the clips as `.glb` (`clip`). It depends on neither Bevy nor GPUI.
- The types of the protocol are in `oxide_protocol::addon`; each element of the views has its events and their values in its comment (`addon/view.rs`).
- In another language it is enough to read and write lines of JSON. `stdout` belongs to the protocol: print to `stderr`, which goes in the Output Log.
- The functions of `Addon` are called one at a time: long work goes in a thread, with a clone of `Editor`.
- Ready to give away: `oxide addon pack MyAddon` checks it, makes the zip and prints the `release.json` to put next to it on a server. With its address in
  `update`, and for `oxide addon install <address>`.

## Inside the editor

| | |
|---|---|
| `oxide_addon_host` | without interface, used by the CLI too: what is installed (`store`), a program that runs with its pipes (`program`), the large files (`fetch`), a file from a server that breaks (`download`, also for the updates of the editor), one editor at a time (`lock`) |
| `oxide_editor::addons` | the hub: which run, what their panels show, their tasks; `panel`, `timeline`, `preview`, `document`, `window` |
| `PanelKind::Addon` | a panel of an add-on in the dock, next to those of the editor; one that is only in a saved layout too |
| `actions::all()` | the commands of the editor and of the add-ons, for palette, shortcuts, help and `command.list` |
| `AssetKind::AddonDocument` | `.oxdoc`, with its folder of data |
| `oxide_import::preview_clip` | a clip that is not in Content, turned into the axes of the engine in `.oxide/preview`, which the game reads as `.preview/…` |

## What there is not

- A shop or a list of add-ons in the editor: they are installed from a file or from an address.
- A project that says which add-ons it uses (`[addons] uses` in the `.oxideprj`), with a message to install them for who opens it without.
- The name of the add-on, with *Install…*, on an `.oxdoc` whose add-on is not there.
- A cage for add-ons that are not trusted, and signatures.
- Parts of an add-on that run **in the game**. A game takes Rust code as a crate, already today.
- Painting in the viewport of the level, and new kinds of nodes in the graphs.

## Against Text to Animation

What the plugin for another engine does today, and where it finds its place here.

| It needs | Here |
|---|---|
| The model in a process of its own, that dies with the editor: a failure on the card aborts the process | the backend is started by the add-on, in the same job object; if it dies, the add-on lives, says so and starts it again |
| Prompt, duration, seed, list of takes with the one in use | `text_input`, `number`, `list` with badges and menu |
| Up to 16 segments, with length, order, transitions, "to generate again" | `timeline` with `sequence`, `overlap` and `state` |
| Direction and arrival point of a segment, dragged in the view; path asked and path obtained | `preview` with `marker` (`turn`, `floor`) and `path` (`dashed`, `ticks`) |
| A take seen on the user's own character before it is saved | `clip.file` outside Content, with the retarget of the engine |
| Loops: the cycle found, how good its seam is, whole take or cycle only | computed by the add-on; `notice`, `toggle`, and the clip of the cycle as `clip.file` |
| Raw data of every take (about 0.3 MB for 5 s), to go on from it with the next segment | the companion folder of the document |
| Progress by steps, time left, cancel | `task.update` with `stage`, `fraction`, `left`; `task.cancel` |
| 9.2 GB of models with two licences, and "Built with Meta Llama 3" in view | `download` with `licenses` and `notice` |
| Which device computes what | a `setting`; Vulkan for every card |
| 8 GB of memory while the model is loaded | the program of the add-on is light and stays; its backend ends when nobody uses it |
| *Create Animation*: name, folder, character, with or without root motion | `dialog.open` with `save_as` and `toggle` |
| The clip in Content, at once in an `.oxanim`; the same file updated | write the `.glb`, `content.import`, `animation.edit` with `add_clip` |
| "A tired walk, looping", asked by an agent; many clips from a list | `command.run` with arguments and `wait` |
| Code that is not public | a repository of its own; from the engine it uses only `oxide_addon`, which is open |

What the engine itself learned for #204: the retarget of a skeleton that calls the thigh `Leg` and the calf `Shin` (`retarget::Humanoid`).
