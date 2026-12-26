# Vertex painting

Paint colours on the vertices of the objects of a level, and let the materials read them: moss where the wall is wet, dirt at its foot, a tint that breaks a repetition. **Window › Vertex Paint** (Shift+3) opens the brush; it is the vertex paint of the usual Mesh Paint mode.

## The brush

- **Paint** and **Erase**: the left button paints the object under the mouse, all its meshes, until it is released. The object becomes the selected one. **Shift** swaps the two while it is held, `[` and `]` change the size, **Esc** puts the brush down.
- **Color**, **Erase Color**: linear, with alpha.
- **Channels** R, G, B, A: a channel that is off stays as it is. The alpha is off at first: many materials use it as opacity.
- **Size** (radius, metres of the world, whatever the scale of the object), **Strength**, **Falloff**. A strength of 0.5 goes half of the way to the colour in a tenth of a second, at any frame rate.
- **Back Faces**: also the surfaces that face away from the view. Off, a brush larger than a wall is thick does not reach its other side.

The circle of the brush lies on the surface, and the vertices inside it show as points: a brush paints vertices, so a model with few of them has nowhere to hold a small detail (the Cube of the Add menu has eight corners).

**View** shows the selected objects with their materials, their colours or one channel, black to white. **Selected Objects** says how many vertices each has and how many are painted, with **Fill** (the brush's colour, in the channels that are on), **Copy** and **Paste** (onto objects with the same model) and **Remove** (back to the colours of the model). Every stroke and action is one step of the undo. Closing the panel puts the brush down and gives the materials back.

Skinned meshes cannot be painted yet, nor can a mesh that is not in memory.

## Reading it in a material

- The **Vertex Color** node of the material graph (`docs/material-graph.md`).
- A material without a graph (`StandardMaterial`, a glTF's own) is multiplied by the colour, as in Bevy.

White, 1 in every channel, is what a mesh without colours has.

## Where the colours are

On the **object of the level**, not on its model: `VertexPaint` (`oxide_runtime::vertex_paint`), saved with the level or with the Actor the object belongs to. Other copies of the model are untouched. The component is on the object, or on the root of a placed model, and has one entry for each painted mesh, under the names of its nodes.

An entry is a table from a **place** to a colour, not a list by vertex number. A place is the position of the vertex on a grid of 2^-14 m, or on the grid of the model for Facet. So:

- the vertices split at a seam or at a hard edge have the same colour;
- importing the model again keeps the paint wherever a vertex is still where it was;
- **Facet** needs one table for all its levels of detail, because its simplified clusters use positions of the original.

The table is written in the level compressed, as text. A mesh filled with one colour is one number.

## How it is drawn

`oxide_render::vertex_paint`. `PaintedVertices`, on the entity with the mesh, holds the table.

- **Meshes of Bevy**: the entity gets its own copy of the mesh with the colours in it. The level saves the original.
- **Facet**: the tables of the painted instances go to the GPU as hash tables (`facet/paint.rs`), and the shader looks a vertex up by its place. An instance that is not painted pays one comparison. The mesh and its clusters are shared as before.

Limits: the light that Patina bounces off a Facet model does not see its paint (it uses the fallback mesh), and what is painted moves with the vertices, so a texture of masks is still the tool for detail finer than the mesh.

## Control API

`paint.state`, `paint.tool`, `paint.stroke`, `paint.fill`, `paint.copy`, `paint.clear` (`oxide editor help`):

```powershell
oxide editor paint.fill entity=4294966290 color=[0,0,0,1]
oxide editor paint.stroke entity=4294966290 points=[[2,0,1.5],[2,1,1.5]] radius=0.6 color=[1,0,0] strength=1
oxide editor paint.tool view=red
```

`entity` may be left out: the selection. A stroke is seen from every side: it paints what is inside the brush, whatever way it faces. In the game the same goes through `oxide.paint.*` (`oxide_protocol::paint`).

## Next (#130, phase 2)

Painting whole materials: layers chosen by name, blended by the painted channels with the height of their textures.
