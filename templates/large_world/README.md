# {{title}}

Made from the **Large World Sample** template of OxideEngine: the mountain valley
of the Landscape template, four kilometres wide, with people living in it.
Seventeen villages and their farms, roads with fences and lamps, cabins in the
woods, camps, ruins and watchtowers: five thousand objects placed one by one.
The boulders and the fallen trees of the woods, the orchards and the avenues are
placed by rules instead. The player starts on the street of Alderbrook, the
largest village.

| Input | Action |
|---|---|
| W A S D | walk |
| Shift | run |
| Space | jump |
| Mouse | look around |
| C | fly over the valley: Space pauses, C comes back to the player |
| Shift+F1 (editor), Esc (game) | free the mouse; click to capture it again |

## A large world

The level is not loaded whole. Around every player and every camera there is
the world as it was made, with its collisions; farther away its houses and its
rocks are in view, drawn as they are, but nothing of them runs. Walk to a
village and it is there before you.

- **Large World**, an object of the level, says how far the world is loaded
  (`loading_range`, 256 m) and how large the squares are.
- The **Large World** panel (Window menu) shows the map: what is loaded, what
  is arriving and around what. A click on it takes the camera there.
- The Outliner lists everything, dimmed when it is not loaded. Select an object to
  load it, and press F to go to it; **Why Is It Loaded?** in its menu says why it is
  there, or is not.
- An object with the component `AlwaysLoaded` is there however far everybody is.
- What changes is saved where it is: [`Content/levels/main.tiles/`](Content/levels/) has a file
  for each square of 256 m, and only the squares that changed are written.

## Woods, orchards and avenues from rules

Nobody placed the boulders. A graph says where they go: at random, but not on the
paths, nor where it is flat and open, nor near the houses, and each in a group
with smaller stones around it. Open [`Content/nature/woods.oxproc`](Content/nature/woods.oxproc) with a double click
and change a number: the valley changes while you look at it.

- **Woods**, one object of the level as large as the valley, uses that graph.
- Each **Orchard** uses [`Content/nature/orchard.oxproc`](Content/nature/orchard.oxproc): trees in rows. Move the object
  and the orchard goes with it; the points of its spline are its corners, and the distance
  between the rows is in Details.
- Each **Avenue** has a spline along the road, and [`Content/nature/avenue.oxproc`](Content/nature/avenue.oxproc)
  plants a row of trees on each side of it. Move a point of the spline and the trees follow.
- To make your own: **New › Procedural Graph** in the Content Browser, then drag it in the level.

## What is in it

- [`Content/levels/main.scn.ron`](Content/levels/main.scn.ron): what belongs to the whole level: sky, sun, terrain,
  player, camera, the flyover, and the settings of the large world.
- [`Content/village/`](Content/village/): the houses, the barns, the chapel, the ruins and
  everything around them, with virtual geometry: every plank, shingle and stone is there.
- [`Content/terrains/valley.oxterrain`](Content/terrains/valley.oxterrain): the terrain, level under the houses and
  trodden around them. Its ground layers are in [`Content/ground/`](Content/ground/), its plants and
  rocks in [`Content/foliage/`](Content/foliage/).
- [`Content/nature/`](Content/nature/): the graphs that place the boulders, the fallen trees, the
  orchards and the avenues.
- [`src/main.rs`](src/main.rs): the game entry point.

See [`Content/CREDITS.md`](Content/CREDITS.md) for asset licenses and attribution.

Run it with hot-restart, outside the editor: `oxide-dev run .`
