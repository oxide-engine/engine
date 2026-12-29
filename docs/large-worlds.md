# Large World (Mosaic System)

A level of kilometres with a hundred thousand objects, or more, of which only what is around the player is in the game.
**Large World** is what the user sees; **Mosaic** is the name of the system in the code: a level cut in tiles.

It is meant for levels up to **8 × 8 km**: there the numbers of the game (`f32`, from the origin of the world) are precise
to half a millimetre, and no origin has to move. The first kind of game it serves is an open world for one player; the
same cells are what a multiplayer game sends to each of its players.

## The ideas

1. **A frame never waits for the world.** What is far away arrives in pieces, on a budget of milliseconds; what can wait
   is the simulation of somebody whose ground is not there yet.
2. **Collision comes first.** The ground is always there; the collisions of the models are read when the level opens.
3. **No rule is hidden.** An object is loaded because of where it stands, or because it holds something that belongs to
   the whole level. That another one names it changes nothing. *Why is it loaded?* always has an answer.
4. **One way to load, everywhere.** The editor, Play, the packaged game and a server use the same cells and the same code.
5. **What is written by hand and what the game reads are apart.** Files are cut so that people do not step on each other's
   toes; cells are cut so that the game reads little. One can be changed without the other.
6. **An object is the same object** whether it is loaded or not: in the files, in a save, on the network, in the editor.

## A level becomes a Large World

With the component `LargeWorld`, on the entity of the level's settings: *Level Settings › Large World*, or the *Large
World* panel (Window). A new level can start as one: *File › New Scene* has two that are empty, one of them a Large World,
and those of the templates (*Landscape Large World* is the valley of the Landscape template with seventeen villages in it).

| Field | Usual | |
|---|---|---|
| `loading_range` | 256 m | How far around a player, or a camera, the objects are loaded |
| `look_ahead` | 1.5 s | Who moves fast is also loaded for where it will be |
| `cell_size` | 64 m | The side of the smallest cells |
| `tile_size` | 256 m | The side of the squares the level is written in |

The map of the *Large World* panel shows the level from above: what is loaded, where the landscape ends (beyond that line
there is only the horizon, where nothing can be placed on the ground), the cameras with their name and what they see. It is
dragged and zoomed, and a click takes the camera there. The Player Starts are on it too, loaded or not (or the character of a
level that has none), if the button in the corner says so. The menu of the right button is about the place under the pointer:

| | |
|---|---|
| Teleport Here | The camera of the editor goes there |
| Play From Here | The players start there, and come back there, on the ground and turned as the camera is. The actor is that of the Player Start; the level is not changed |
| Add Here | Everything the *Add* menu has, on the ground there |
| Select Objects Here | What stands in the square under the pointer (the one with the white border), also when it is not loaded |
| Keep Loaded | What is around that place stays loaded wherever the camera goes: two places far apart can be worked on without going back and forth. Up to eight, until the level is closed. They are not in the level, and the game does not know of them |
| Copy Coordinates | `x, y, z`, with the height of the ground |

*On the ground* is on the landscape: trees and roofs do not count, and a player who starts in the middle of a house is in
the house.

Nothing else changes in how a level is made. Taking the component away brings the level back to one file.

## The files

```
levels/city.scn.ron                     what belongs to the whole level
levels/city.tiles/x0_y0.oxtile          what stands in the square from (0, 0) to (256, 256)
levels/city.tiles/x0_y-256.oxtile
```

A tile is the same RON of a level, with the same objects in it. An object keeps, for ever, the **number** it is written
with: random numbers of 53 bits, so two people who add an object each do not choose the same one. The objects of a file are
sorted by their number and every component is on lines of its own: two edits of two objects of the same tile **merge in git
without a conflict**. The children of an object are not written (each names its parent). What hangs from an object that
somebody else has deleted stays in the level, on its own, and the log names it.

An object is in the tile where it stands. What hangs from it goes with it: a hierarchy is never cut. In the file of the
level is what belongs to all of it:

- what has a component that is not of a place: the sky, the sun, the terrain, the render settings, a player, a player
  start, the music, the UI… (`mosaic::belongs_to_the_level`);
- an instance of an Actor that holds one of those;
- what has `AlwaysLoaded`;
- the hierarchy of each of them.

A tile that cannot be read stops the opening of the level: opened without some of its objects, it would be saved without
them.

### Who else writes them

A save writes the files whose text is another one than when they were read, or that are not on disk any more, and only
those: each is written whole beside the old one, and takes its place when all are there. So what others change on disk in
the meantime, with git or by hand, stays theirs:

| A tile changed | A save |
|---|---|
| here | writes it |
| on disk | leaves it as it is there |
| in both places | writes ours, and says so in the log |
| on disk, a new one | leaves it there |

Saved with another name the level is written whole, and what was in the folder with that name goes.

An object goes back to its file letter by letter until it says something else. Spaces, comments and how the lines are
broken do not count, so a file written by hand or by a script is not laid out again by who saves the level. Nor does what
depends on the machine: the shape of the window a camera is seen in, how many of its pixels are drawn.

The editor sees that files of the open level were changed by another program (a pull, a branch, a discarded change) and
brings the level to what is on disk. With changes that are not saved it keeps them: they are in some tiles, and the others
become those on disk, as a merge would do. Only of a level in one file one has to choose: a notice offers to open the other.

The tiles are companions of the level, not assets: in the Content Browser there is the level alone, and they are moved,
copied, renamed, thrown away, committed and packaged with it. The assets they name are assets the level uses.

## What the game knows without loading

When a level opens all its files are read as text, without making anything of what is in them: a hundred thousand objects
are 50 MB and take less than a second. From then on the game knows of each its number, name, parent, place, size, model,
Actor, folder and kinds of components (`oxide_mosaic::Index`), and holds its text. The text is what is loaded, where an
object goes back to when it leaves with changes that are not saved, and what a save compares.

`oxide_mosaic` does not depend on Bevy: the editor, the CLI, the import and the packages use it too.

## Cells

A cell is a square of 64 m, 128 m, 256 m…: an object goes in the smallest one that suits its size, so a crane is seen from
farther than a crate. What is loaded is worked out ten times a second from the **sources**:

- the cameras that draw to the window and the players, in the game;
- the editor camera, in the editor;
- any object with `StreamingSource { range }`: something the world must be there around.

A cell is wanted when it is within the range of a source, or of where the source will be in `look_ahead` seconds. It
leaves when it is a good deal farther than that, so that walking up and down a border loads nothing.

1. The text of the most urgent cells is read on other threads, up to `mosaic.readers` at a time.
2. In `PreUpdate`, for `mosaic.budget_ms` milliseconds or more, their objects are put in the world: the nearest cell
   first, a parent before what hangs from it. They are there for the whole frame, with their `GlobalTransform` in place.
   What an object costs the rest of the frame (its model, its collisions, the lights) is several times that, so it is the
   length of the frames that says how much more: up to 8 ms while they are close to what they are when almost nothing arrives
   (`mosaic::pace`).
3. Cells nobody is near any more are emptied in the same way.

The models of a level stay in memory while it is open, with their collisions: they are few, and come back all the time.

### Who has no ground yet

The collisions of the terrain are always there. For the rest nobody falls through what has not arrived:

- while the cell where a player stands is missing the physics waits (`PhysicsWaits`), as when a level opens. On a server,
  where the others go on playing, it is the character of that player who is held (`Held`);
- a body and a character without a player are held where the world around them is not all there, and go on when it is.

## The world from afar

Whatever stands in the level is drawn, loaded or not. Of an object that is not loaded the game knows the model and where it
is: the copies of each mesh in a square of half a kilometre are one entity with `FacetInstances`, a few bytes for each on
the graphics card, and virtual geometry draws them with as few triangles as are enough. When the objects of a cell are there
and drawn by themselves their copies are hidden, and they are back before the objects go away: nothing appears or
disappears at the end of what is loaded, and who flies faster than the world can arrive sees it all the same.

- It is for models with **virtual geometry**: one without it is seen only when it is loaded. The Large World panel says
  how many objects are drawn from afar.
- A click in the viewport on something that is not loaded selects it, and so loads it.
- The global light (Patina) is worked out around the camera, up to 200 m: what is farther has the light of the sky.
- `mosaic.far` turns it off, to see what is loaded.

## An object that is not loaded

It can be named: a reference to it is a real `Entity`, the same before and after it is loaded. While it is away the entity
has only `LevelObject` (its number) and `Away`.

- A script that asks for a component of it finds none, as of any other entity that does not have it.
- `ObjectId`, the name of an object in saves and on the network, comes from the level and the number.

In the **editor** every object is listed in the Outliner, dimmed when it is not loaded. Selecting it loads it, and it stays
while it is selected (of a selection all over the world, the objects of 64 cells do). Every command that names an object,
from the menu, the panels or the CLI, loads it first: nobody has to think about it. A command on thousands of objects in
every corner of the world loads them and nothing else, and they leave when it is over. What was changed and then left is
still changed: it goes in the next save, comes back as it was, and is undone like everything else.

When there is not enough memory for what is around the camera (`mosaic.max_objects`) the range shrinks, and the Large World
panel says so.

## Play In Editor

Play starts from the level as it is, saved or not. What is loaded at Stop and was not at Play goes away; what went away
comes back from its text; the rest is put back by the snapshot, as in every level. What is there while playing is of the
match: *Save* offers to stop first.

With several players the other games get a copy of the level that says only what is not as on disk: the text of the files
with something changed since the last save, and the names of those that are gone. The rest they read from the project. The
same copy brings the level back when the game is compiled again.

## What the world remembers

What play did to an object is still so when it comes back: a door left open is open, a crate is where it was pushed. When a
cell goes away, what a save would write of its objects is kept (`save::LeftBehind`), and it is in every save, together with
what is loaded. So a save holds the places one has been to, and grows with them and not with the world. An object that was
pushed or that walked elsewhere is in the cell where it is now; one that was destroyed does not come back, nor does a
piece of an Actor.

- In a save the objects of a Large World are called by their number, whatever `Saveable` says: not everybody is there to
  say that a name is taken.
- What was made during play and hangs from an object of the level, a lamp put on a wall, an arrow in a door, stays in the
  world when that object goes away, and hangs from it again when it is back; also when the world is saved and opened again
  in the meantime (`save::HangsFrom`).

What a game does not save (`SavePolicy`) is not remembered here either: it is as the level says. A game without saves
remembers nothing.

## Where one can walk

The navigation is made of squares too (`docs/gameplay-framework.md`). What stands still in the level is told to it when the
level opens, from its text: nothing has to be loaded. Around who walks the ground is known step by step, as much as fits in
`NavMeshSettings::memory_mb`; of the rest it is known how the squares join. A way across the world goes through what is not
loaded, and is made precise as one gets there. A character without a player stands still where the world is not loaded, and
one that has just arrived waits for the ground under it before it says that it cannot go somewhere.

## Several players

Every machine loads what is near who plays there. The server has what is near anybody, and talks to each of the others only
of what they have (`mosaic::online`):

- a client says which cells arrived and which went away. It is told of their objects for as long as it has them;
- an object that comes near a client from a cell that it does not have is its guest: the server says so, and the client
  loads that one alone. When it goes away the server says that too;
- what is made during play is told to who is near it; the characters of the players, and what is always loaded, to
  everybody.

What a machine receives does not grow with the world, nor with how many play far from it. Who has gone far finds things as
they are when they come back: of a match nothing is remembered on the clients, the server says it again.

Limits:

- a component that names an object that the client does not have names there an entity that is empty;
- an object of the level that the match moved, in a part of the world that a client has not loaded, is seen from afar where
  the level has it until the client gets near.

## A packaged game

The tiles do not go in the package. In their place each Large World is one file (`levels/city.oxworld`,
`oxide_mosaic::ready`): a table with what is known of its objects, read when the level opens, and their text in pieces of
one cell, compressed one by one, which the game reads when somebody comes near. Pieces that are near in the world are near in
the file. The file stays in the project's cache, and the next package makes again only the pieces whose objects changed: one
object that moves costs one piece.

The world from afar is made from the table, so the horizon is there without reading any object. The distance fields of the
models, which the global light needs, are made with the package too (`docs/patina.md`): who plays for the first time does not
wait for them.

## Measures

`tools/large_world/make_world.py` makes the levels: a city with its streets, lamps, trees and cars, suburbs around it, then
houses and woods up to the borders of a terrain of 8 × 8 km. `tools/large_world/measure.py` flies over them. Ryzen 9 5950X,
64 GB, GeForce RTX 4080, 2560 × 1440 without vsync, quality High, `development` profile, 29 December 2026.

| Objects | In one file | In tiles |
|---|---|---|
| 10,007 | 4.9 MB | 125 files, 4.9 MB |
| 100,007 | 49 MB | 808 files, 49 MB |

### In the editor

| | 10,000, one file | 10,000, tiles | 100,000, one file | 100,000, tiles |
|---|---|---|---|---|
| Ready, from the start of the editor | 2.4 s | 1.9 s | 18 s | **2.9 s** |
| A save, after moving an object | 0.25 s | 0.05 s | 2.2 s | **0.11 s** |
| … writes | the level, 5.7 MB | a tile, 536 kB | the level, 57 MB | **a tile, 526 kB** |
| Play begins after | 0.6 s | 0.06 s | 5.7 s | **0.07 s** |
| … with a frame of | 226 ms | 84 ms | 2.2 s | **141 ms** |
| Stop, with a frame of | 589 ms | 223 ms | 13 s | **250 ms** |
| Memory of the game | 5.0 GB | 4.9 GB | 9.2 GB | **5.2 GB** |

- With the 100,000 in tiles, while the camera flies over the city at 50 m/s half of the frames take 10 ms, 99 % less than 22
  and the longest is of 27. At 200 m/s one frame out of 1,200 is over 50.
- All of them selected (Ctrl+A), whatever is not loaded included, a frame takes 16 ms.
- The Outliner reads the loaded objects again as they come and go: 13 ms for 5,400 of them.
- The 100,000 in one file become a Large World in 3 seconds, and the first save writes the 808 tiles in 2.3. What is far
  then leaves little by little, in less than a minute: for the first 8 seconds the picture is slow, after that it is at 30
  frames per second or more.

### Flying over it

The game alone, 45 m above the ground, the camera towards the horizon. Milliseconds for each frame:

| Level | Speed | Entities | Mean | Half are under | 95 % | 99 % | The longest |
|---|---|---|---|---|---|---|---|
| 10,000, one file, the engine before Large Worlds | 50 m/s | 74,083 | 27.9 | 27.3 | 32.5 | 41.2 | 49 |
| 10,000, one file | 50 m/s | 74,122 | 8.7 | 8.4 | 11.5 | 13.6 | 19 |
| 10,000, tiles | 50 m/s | 45,870 | 7.3 | 7.0 | 9.8 | 11.5 | 20 |
| 100,000, one file | 50 m/s | 616,012 | 40.3 | 33.1 | 83.1 | 124 | 213 |
| **100,000, tiles** | 50 m/s | 157,752 | **9.0** | 8.4 | 12.7 | 19.6 | 23 |
| **100,000, tiles**, across the world | 200 m/s | 172,146 | **8.6** | 7.4 | 17.4 | 27.3 | 40 |
| **100,000, tiles**, a jump of 3.8 km every 4 s | 50 m/s | 149,172 | **8.5** | 7.3 | 15.9 | 28.1 | 67 |

The engine before Large Worlds does not finish the flight over the 100,000: after 9 seconds it stops answering, and it was
closed 45 seconds later.

Over the 100,000 in tiles 15,600 meshes of virtual geometry are drawn one by one, and the rest from afar. The process takes
5.1 GB, one of which for the terrain. The graphics card takes 1.8 GB: 550 MB for the global light (`docs/patina.md`), 500 for
textures and targets, 344 for virtual geometry, 70 for the shadows.

### The rest

- **Far from the origin.** The same city 60 km from it: the picture is the same and so are the frames (7.1 ms against 7.2).
  A character walks at 5.00 m/s, 4.81 to 5.20 from one moment to another (4.85 to 5.20 near the origin), and its height is
  right within 15 mm.
- **Several players.** Two of them 8.1 km apart in the same match: the server sends 2.0 to 3.7 kB/s to the other machine,
  which sends 0.6 to 0.9; it tells it of seven objects; nobody falls.
- **The package** of the 100,000 is of 64 MB (the level alone is 49 of text) and is made in 5 seconds when the models are
  imported already. After an object has moved, 5,462 of its 5,463 cells are those of the time before, and it takes 3. The
  packaged game shows the city, up to the horizon, 3 seconds after its start.
- **Where one can walk**: `docs/gameplay-framework.md`.

## Console variables

| Name | Usual | |
|---|---|---|
| `mosaic.budget_ms` | 1.5 | Milliseconds of each frame for what arrives and leaves, at least: more, as long as the frames stay short |
| `mosaic.max_objects` | 60000 | Loaded objects beyond which the range shrinks |
| `mosaic.editor_range` | 0 | How far the editor loads around its camera (0: as the game) |
| `mosaic.readers` | 8 | Cells read at the same time |
| `mosaic.far` | true | Draws what is not loaded |

## From the command line

```
oxide editor world.state cells=true     how many objects are loaded, around what, and every cell
oxide editor world.why name="House 12"  why an object is loaded, or is not
oxide editor world.load entities=[…]    loads objects
oxide editor world.go x=1200 y=-300     takes the camera there
oxide editor world.map show=camera      the map of the panel: the camera in the middle (or show=whole), zoom=2
oxide editor world.keep x=1200 y=-300   keeps loaded what is around there (on=false lets it go)
oxide editor world.select x=1200 y=-300 selects what stands in that square
oxide editor world.ground x=1200 y=-300 that point on the landscape
oxide editor play.start at=[1200,-300]  plays from there
oxide editor world.set on=true          makes the open level a Large World
```
