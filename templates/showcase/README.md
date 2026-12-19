# {{title}}

Made from the **Showcase** template of OxideEngine: levels that show what the
renderer and the water do.

- `Content/levels/patina.scn.ron` (the start level): global illumination with
  **Patina**. A Cornell box, a corridor lit only by bounce light, an emissive
  panel, coloured cubes whose colour bleeds around them, a glossy floor and a
  chrome sphere for reflections. Three panes of glass and a lava sphere (fractal
  noise, `materials/lava.oxmat`) are there for Visualize > Optimization > Shader
  Complexity: the panes add up where they overlap, the lava is the most
  expensive material of the level.
- `Content/levels/facet.scn.ron`: virtual geometry with **Facet**. A field of
  boulders and cliffs, all copies of one model of 330,000 triangles
  (`Content/models/rock.glb`, with Virtual Geometry on in its Import
  Settings): more than 20 million triangles in all.
- `Content/levels/ocean.scn.ron`: the **Surface** water. An open sea with
  wind waves and swell, a beach and a headland that break the waves into
  foam, a **Calm Bay** zone that brings the waves down to a fifth inside it,
  and a boat that floats on its own `Buoyancy` and rocks with the waves.
  During Play the arrow keys steer it (`src/boat.rs`); at speed its bow
  throws spray. Fly under the surface to see the water from inside. The
  shallows show the caustics of the waves. With Patina on (the Render Settings entity, Global Illumination ›
  Mode: Patina), off screen the water reflects what Patina's rays hit: its
  distance fields, or its hardware ray tracing on Ultra where the GPU has it.
- `Content/levels/river.scn.ron`: **Surface** and **Flow** together. A river
  runs down a channel into a **Flow Domain**, where the water is simulated:
  it comes in through the domain's upstream edge, joined to the river (Edges
  › Back: Surface), piles up behind a weir, spills over it in a fast sheet
  (white water and mist at its foot), goes round a boulder and leaves at the
  **Flow Drain**. The domain is
  baked (`Content/water/flow_domain.oxflow`) and set to Baked + local, so
  near the camera it still reacts. Open Window > Water to see what each
  body and domain costs, to simulate, bake and switch between Baked, Baked +
  local and Live.

Open a level from the Content Browser and look at it with the viewport's
Visualize menu (Patina Overview, Facet Clusters, Shader Complexity, …). During Play the camera
flies: hold the right mouse button to look, WASD to move, E and Q to go up and
down, Shift to go fast (`src/fly_camera.rs`).

Run it with hot-restart, outside the editor:

```powershell
oxide-dev run .
```
