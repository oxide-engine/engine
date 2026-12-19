# {{title}}

Made from the **Showcase** template of OxideEngine: two levels that show what
the renderer does.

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

Open a level from the Content Browser and look at it with the viewport's
Visualize menu (Patina Overview, Facet Clusters, Shader Complexity, …). During Play the camera
flies: hold the right mouse button to look, WASD to move, E and Q to go up and
down, Shift to go fast (`src/fly_camera.rs`).

Run it with hot-restart, outside the editor:

```powershell
oxide-dev run .
```
