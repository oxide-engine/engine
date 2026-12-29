# To do

Things decided or reported, not yet started.

## Rendering

- Facet does not draw transparent materials (graph materials and `StandardMaterial` `BLEND`): they stay normal meshes, by choice (reasons and a possible path in `docs/facet.md`, "Transparency"). Masked materials and those with World Position Offset always go through the hardware raster (there is no software raster for graphs); for the LOD of displaced clusters, the undisplaced mesh counts.

- Displacement with adaptive density, as virtual geometry Tessellation: today the mesh is subdivided once at import for Facet (Tessellation) and around the camera for normal meshes (Tessellation Edge, `r.displacement.max_distance`), on the processor and in the background. Next step: in Facet, split the visible clusters of a displaced material in a compute pass by their size on screen (a few pixels per edge) and raster the micro-triangles with the same `oxmat_wpo`, without baking anything, and take the shapes of the level through Facet too. Also a Pixel Depth Offset output on Material Output for Parallax Occlusion (frag depth in Bevy's passes; Facet's visibility buffer would need it in the raster).

- Volumetric clouds: ground shadows apply only to deferred cameras (forward meshes and the probe bake do not receive them); in Patina's GI they are an average, not a map. For forward meshes the way forward is Bevy's `DirectionalLightTexture` (a "cookie" on the sun, valid for all materials), but it requires the `pbr_light_textures` feature and clustered decals (recompiling Bevy for everyone, binding arrays on the GPU) and a scale on the sun's transform that needs testing with the shadow cascades: postponed to the next Bevy update.
- Tooltips over the viewport: they now cover the game (`ui::tooltip` with `occlude`, and the gpui-component buttons of the viewport bar have the tooltip on a container), but this is not tested with the mouse. The internal tooltips of other gpui-component components (outside that bar) stay underneath.

## Other

- Multiplayer (`docs/multiplayer.md`, #133): a player who hosts or a dedicated server (Windows and Linux), with one way to write the game. Built: hosting and joining, prediction, levels, actors and scripts, worlds that are saved with their players, Play with several players. Next: Steam (invites, relay), then worlds bigger than what everybody can be told of.

- Blender add-on (`docs/blender.md`), after Send to Oxide: send a whole Blender scene as a level (each object or linked instance an entity with its transform), then a live link that moves objects in the editor's viewport while they move in Blender.

- The game's Rust code recompiles and restarts, but it does not hot-update.
