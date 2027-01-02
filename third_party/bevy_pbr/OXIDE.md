# bevy_pbr, with up to ten cascades for a sun

`bevy_pbr` 0.20.1 as published on crates.io (MIT or Apache-2.0, by the
[Bevy](https://bevy.org) contributors). The engine and the project templates put it in the
place of the published one with `[patch.crates-io]`; opening a project in the editor adds the
line where it is missing.

Every change is marked `Oxide:`. There are three.

## The cascades of a directional light

`src/render/light.rs`, `MAX_CASCADES_PER_LIGHT`: 10 in the place of 4.

Bevy splits the shadows of a directional light in at most four cascades, and the number is a
constant: it is the length of an array in the data of the lights, and the number of layers
each light takes in the shadow texture. Four cascades over the three kilometres of a landscape
are each five to eight times as deep as the one before, with texels as many times larger: in
the Landscape template the last one began at 380 m with texels of 3.7 m, and held no shadow of
a tree (issue #184). With the cascades the engine gives a sun (`oxide_render/src/sun_shadows.rs`,
`r.shadows.sun_cascades`: none more than three times as deep as the one before) the same valley
takes six, for about 0.4 ms of GPU more a frame; a level of eight kilometres takes eight. Ten
leaves some room.

Nothing else changes: a light with four cascades or fewer is drawn as before. The data of the
lights is 5 kB larger.

## The light of the surface under a decal

`ViewSurfaceLight` (`src/render/mesh_view_bindings.rs` and `.wesl`, group 1 binding 8, on the
views with an environment map) and `on_surface` (`src/light_probe/environment_map.wesl`).

Bevy lights a translucent material with the environment map of the view, the whole of it wherever
it is. On a view with Patina the opaque surfaces have the light that gets to them, and a stain on
the wall of a porch, lit as if it were in the open, was a light patch on it (issue #178). Patina
leaves the light of each surface in a texture, and a material that lies on that surface takes it.
A view without the texture gets a black one, which changes nothing.

## The map of the sky, by name

`AtmosphereEnvironmentMap` (`src/atmosphere/mod.rs`) is public.

It is what Bevy puts on a camera lit by the sky of the atmosphere: the map the sky is drawn in.
To draw it, the map takes the tables of the first camera that has them, once. When that camera
stops drawing, `oxide_render/src/settings.rs` has the others choose again. Putting the whole
light back does it too, and starts from a new, black map: a flash in every reflection (issue
#236). With the component alone the map stays as it is.

## The pictures of the spot lights, without the clustered decals

`src/decal/clustered.rs` and `.wesl`, `spot_light_picture` in `src/render/pbr_lighting.wesl`, and
`CLUSTERED_DECALS_IN_MATERIALS` where the materials and the deferred lighting choose their
definitions.

Bevy draws the picture of a light (`SpotLightTexture`, feature `pbr_light_textures`) with the
bindings of its clustered decals, and turning it on puts the search for decals in every material
drawn forward too. Here the feature stands alone: the bindings and the picture, and no decals in
the materials unless `pbr_clustered_decals` is on. The array holds 64 textures in place of 1024
(8 where the device wants it full), each view has its bind group with what the scene uses, and a
picture too many leaves its light plain, where Bevy would bind more than the layout has. So does
an image that is not a flat picture (`is_flat_picture`): Bevy binds a cubemap too, and the device
refuses the bind group of every view.

The picture of a spot light is a function of its own, so that the fog can ask for it. It follows
the axes of the engine (the local +X of a light is its left), reads the mip that fits a pixel,
where Bevy reads the first, and does not take a texel from the opposite side.

## When it goes

When Bevy lets the number be chosen, or when the shadows of the sun are a pass of ours (virtual
shadow maps, issue #184) and the cascades are only what is left for cards that cannot run it.
