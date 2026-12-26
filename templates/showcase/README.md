# {{title}}

Made from the **Showcase** template of OxideEngine: levels that show what the
renderer, the water and the weather do.

- [`Content/levels/patina.scn.ron`](Content/levels/patina.scn.ron) (the start level): global illumination with
  **Patina**. A Cornell box, a corridor lit only by bounce light, an emissive
  panel, coloured cubes whose colour bleeds around them, a glossy floor and a
  chrome sphere for reflections. Three panes of glass and a lava sphere (fractal
  noise, [`materials/lava.oxmat`](Content/materials/lava.oxmat)) are there for Visualize > Optimization > Shader
  Complexity: the panes add up where they overlap, the lava is the most
  expensive material of the level.
- [`Content/levels/facet.scn.ron`](Content/levels/facet.scn.ron): virtual geometry with **Facet**. A field of
  boulders and cliffs, all copies of one model of 330,000 triangles
  ([`Content/models/rock.glb`](Content/models/rock.glb), with Virtual Geometry on in its Import
  Settings): more than 20 million triangles in all.
- [`Content/levels/ocean.scn.ron`](Content/levels/ocean.scn.ron): the **Surface** water. An open sea with
  wind waves and swell, a beach and a headland that break the waves into
  foam, a **Calm Bay** zone that brings the waves down to a fifth inside it,
  and a boat that floats on its own `Buoyancy` and rocks with the waves.
  During Play the arrow keys steer it ([`src/boat.rs`](src/boat.rs)); at speed its bow
  throws spray. Fly under the surface to see the water from inside. The
  shallows show the caustics of the waves. With Patina on (the Render Settings entity, Global Illumination ›
  Mode: Patina), off screen the water reflects what Patina's rays hit: its
  distance fields, or its hardware ray tracing on Ultra where the GPU has it.
- [`Content/levels/river.scn.ron`](Content/levels/river.scn.ron): **Surface** and **Flow** together. A river
  runs down a channel into a **Flow Domain**, where the water is simulated:
  it comes in through the domain's upstream edge, joined to the river (Edges
  › Back: Surface), piles up behind a weir, spills over it in a fast sheet
  (white water and mist at its foot), goes round a boulder and leaves at the
  **Flow Drain**. The domain is
  baked ([`Content/water/flow_domain.oxflow`](Content/water/flow_domain.oxflow)) and set to Baked + local, so
  near the camera it still reacts. Open Window > Water to see what each
  body and domain costs, to simulate, bake and switch between Baked, Baked +
  local and Live.
- [`Content/levels/weather.scn.ron`](Content/levels/weather.scn.ron): the **weather** on a courtyard. It starts
  in a light rain, and the day passes in half an hour. It does not rain under
  the porch nor in the house: go in and the rain is heard from inside. The
  cobblestones ([`materials/cobblestone.oxmat`](Content/materials/cobblestone.oxmat)) have Weather set to Custom and
  the Wet Surface node, so the water gathers in their joints first; the
  screen ([`materials/screen.oxmat`](Content/materials/screen.oxmat)) has Weather set to None and stays dry;
  the banners follow the wind. Straight ahead, 70 m away, is the **Storm**
  zone; to the right the **Snowfield** zone, already white. Fly into them:
  the sky, the rain, the sounds and the ground change with the weight of the
  zone. During Play the keys 1 to 0 change the weather of the level, and
  Backspace gives it back to the Sky ([`src/weather_keys.rs`](src/weather_keys.rs)).
- [`Content/levels/patrol.scn.ron`](Content/levels/patrol.scn.ron): a **component of the game with its own tools
  in the editor**. Two guards go round their stops during Play. Select one while
  you edit: a ghost stands at every stop, turned as the guard will be, and a
  handle on each drags it over the ground (with Shift, up and down), with undo.
  [`src/patrol.rs`](src/patrol.rs) is a commented example to copy for your own components.

Open a level from the Content Browser and look at it with the viewport's
Visualize menu (Patina Overview, Facet Clusters, Shader Complexity, …). During Play the camera
flies: hold the right mouse button to look, WASD to move, E and Q to go up and
down, Shift to go fast ([`src/fly_camera.rs`](src/fly_camera.rs)).

Run it with hot-restart, outside the editor:

```powershell
oxide-dev run .
```
