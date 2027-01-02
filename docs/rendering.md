# Rendering: settings, effects, sky, time of day, fog, decals, probes, materials

The rest of Oxide's renderer beyond Facet (geometry) and Patina (global illumination): post-processing, sky, fog. Everything goes through data components saved in the scene and editable from the editor; the code is in `crates/oxide_render/src/settings.rs`.

## Rendering settings (`RenderSettings`)

A component with all the settings of a view:
- **on a camera** it applies to that camera;
- **on an entity without a camera** (usually "Render Settings") it applies to all 3D cameras that do not have their own;
- with neither, the cameras stay as the game created them.

The editor camera follows the settings of the game camera (or the global ones): the viewport shows what the game will show.

**Resolved settings.** What applies to a camera is worked out once per frame, in one place (`crates/oxide_render/src/resolved.rs`): its own settings or the global ones, then the level's sky on top. The result is the `ResolvedRenderSettings` component on the camera, computed and never saved; the Bevy components, height fog, clouds, film grain and lens flare all read it. What is not seen from one camera (the lights Patina gathers, probe captures) reads the `LevelRenderSettings` resource: the global settings with the sky. Zones ([zones.md](zones.md)) add their overrides at this point.

When the resolved settings of a camera change only in their numbers (an intensity, a colour, a distance), the effects stay on the camera and take the new values; they are taken off and put back only when a switch, a choice or a count changes. So a value can fade on every frame, from the weather or a zone, at no cost and without resetting the antialiasing history.

| Group | Fields | Becomes in Bevy |
|---|---|---|
| `tonemapping` | `AcesFitted` (default: filmic, with a toe that lets shadows go dark and more contrast than the scene around middle grey), `TonyMcMapface` (neutral, keeps hues, less contrast than the scene), `AgX`, `BlenderFilmic`, … | `Tonemapping` |
| `exposure` | `mode` `Manual`/`Auto`, `ev100`, range, strength (1 = every picture equally bright, 0.5 = a wood stays darker than a meadow) and speed of the automatic one; with a Sky the automatic exposure starts from the light of the day. At full strength the average of a picture ends at `settings::exposure_key`: 0.26 in the linear values of the scene under `AcesFitted`, which that curve shows as middle grey (measured on the Landscape template at full strength: the median of four views ends at code 97 to 108 of 255); under the other curves the 1.0 of Bevy's meter, which their levels were tuned with | `Exposure`, `AutoExposure` |
| `bloom` | `enabled`, `intensity`, `low_frequency_boost`, `threshold`, `threshold_softness`, `mode` | `Bloom` |
| `ambient_occlusion` | `enabled` (on by default), `quality`, `radius`, `thickness` | On a camera with Patina its short-range occlusion (`patina::ShortRangeOcclusion`, see [patina.md](patina.md)); on the others `ScreenSpaceAmbientOcclusion` |
| `anti_aliasing` | `None`, `Fxaa`, `Smaa` (default), `Taa`, `Tsr` (temporal super resolution: fewer pixels, and the frames before fill in the rest), `Fsr` (the same with [AMD FSR 3.1](#fsr-31)) | `Fxaa`, `Smaa`, `TemporalAntiAliasing`; `Tsr` and `Fsr` add `view_resolution::SuperResolution` |
| `color_grading` | exposure, temperature, tint, hue, saturation; saturation, contrast, gamma, gain and lift for shadows, midtones and highlights | `ColorGrading` |
| `sky` | `mode` `None`/`Atmosphere`, ground color, sun disk, ambient light from the sky | `Atmosphere`, `AtmosphereSettings`, `AtmosphereEnvironmentMapLight`, `SunDisk` |
| `fog` | `enabled`, color, color toward the sun, `falloff` `Linear`/`Exponential`/`ExponentialSquared`/`Atmospheric`, `start`, `end`, `density`, `visibility` | `DistanceFog` |
| `volumetric_fog` | `enabled`, ambient light, steps, jitter | `VolumetricFog` on the camera, `VolumetricLight` on the sun |
| `clouds` | `enabled`, `coverage`, `density`, `bottom_altitude`, `thickness`, color, `sun_intensity`, `multiple_scattering`, `shadow_strength`, `ambient_color`, `ambient_intensity`, wind, `shape_size`, `detail_size`, `detail_strength`, `distance`, `steps` | Oxide pass (`clouds.rs`); `VolumetricFog` on the camera for depth |
| `height_fog` | `enabled`, `density`, `base_height`, `falloff`, `max_growth` (how many times denser it may get below the base height; 1 = even, a mist that fills a valley), color, sky light (color and lux), `sun_intensity`, `local_lights_intensity`, `anisotropy`, `steps` | Oxide pass (`height_fog.rs`); `VolumetricFog` on the camera for depth |
| `depth_of_field` | `enabled`, `style` `Gaussian`/`Bokeh`, `focal_distance` (m), `aperture_f_stops`, `sensor_height_mm`, `max_blur` (px), `max_depth` (m) | `DepthOfField` |
| `motion_blur` | `enabled`, `shutter_angle` (0.5 = 180°), `samples` per side | `MotionBlur` (adds the motion vector prepass) |
| `chromatic_aberration` | `enabled`, `intensity` (fraction of the screen), `max_samples` | `ChromaticAberration` |
| `vignette` | `enabled`, `intensity`, `radius`, `smoothness`, `roundness`, `center`, `edge_compensation`, `color` | `Vignette` |
| `lens_distortion` | `enabled`, `intensity` (+ barrel, − pincushion), `scale`, `multiplier`, `center`, `edge_curvature` | `LensDistortion` |
| `sharpening` | `enabled`, `strength` (0–1): gives back the fine detail that antialiasing softens, TAA above all | `ContrastAdaptiveSharpening`, before the film grain; corrected so that a pixel alone never goes black (`axes::PATCHES`) |
| `film_grain` | `enabled`, `intensity`, `size` (px), `highlights` (how much grain stays in the highlights) | Oxide pass (`film_grain.rs`), after tonemapping and antialiasing |
| `lens_flare` | `enabled`, `intensity`, `glare` and `glare_size` (ray glare around the sun), `ghosts` and `ghost_count` (lens reflections, up to 8), `halo`, `threshold`, `tint` | Oxide pass (`lens_flare.rs`), in HDR after bloom: whatever is brighter than `threshold` after exposure (lamps, emissive surfaces, the sun, glints) is shrunk to an eighth of the screen, blurred, and sampled again through the screen centre as round ghosts and on a ring as the halo. The sun also gets a ray glare whose strength is the brightness of the scene around it, so a sun covered by a wall or by clouds has none; off in the Unlit and Wireframe views |
| `screen_space_reflections` | `enabled`, `thickness`, `steps`, `refine_steps`, `max_roughness` (full reflection below), `fade_roughness` (none beyond) | `ScreenSpaceReflections`, only on deferred cameras |
| `contact_shadows` | `enabled`, `length`, `thickness`, `steps` | `ContactShadows`, for lights with `contact_shadows_enabled` |

Notes:
- Bloom, automatic exposure and physical sky turn on the camera's HDR; SSAO and TAA turn off MSAA (deferred cameras already are).
- Ambient occlusion is on by default. With Patina it dims only Patina's light, and only at the scale the final gather cannot see (never farther than the 16 pixels between its probes, and never farther than `radius`): `thickness` is not used there. Bevy's SSAO, which a camera without Patina gets, reaches as far as `radius` says and takes about a tenth of the ambient light off open flat surfaces too.
- TAA uses the motion vectors, including those written by Facet.
- Bevy's `ColorGrading` cannot be saved (it contains a `Range`): `color_grading` is a copy of it with the same fields. Temperature is very sensitive: ±0.1 is already an obvious shift.
- Everything works with the deferred path, Facet and Patina.
- The default tone curve is the one a camera gets from a Sky alone, without Render Settings. A level that wants the hues of saturated lights kept as they are, or a night to stay readable (a stage, neon, a camp by a fire), chooses `TonyMcMapface`: the Live levels and the camp of the Co-op template do. With `tonemapping: None` the color grading does not act either.
- Under the default curve a place that the sun does not reach is darker than it was: a level with rooms wants the automatic exposure (`exposure.mode: Auto`), as the global illumination level of the Showcase has it. Measured on Sponza in a level without Render Settings: the median of three views goes from code 39–47 to 13–20 with the sky's fixed exposure, and to 66–70 with the automatic one at strength 0.7.
- A level that chooses another curve keeps its picture: neither the meter nor the light of the day change for it. A level with automatic exposure that moves to `AcesFitted` gets darker by `auto_strength` × 1.94 stops, because the meter no longer aims two stops and a half above a grey card: raise the strength (the Landscape went from 0.45 to 0.7) or add exposure in the grading.
- Lens and screen effects (`settings/post.rs`) are off by default and scenes saved before them load with them off. Screen-space reflections need the G-buffer: they do not turn on for forward cameras (adding them would move the camera to the deferred prepass), nor for a camera that draws with Patina, whoever gave it (the level or `global_illumination.mode`): what its surfaces mirror already comes from Patina, and the two would add up. Contact shadows apply only to lights that ask for them (`contact_shadows_enabled`, in the Lights panel).
- The editor view in Unlit and Wireframe turns off fogs and lens effects; with lower effects quality it reduces the steps of height fog, SSR and motion blur, and in Low it turns off SSR and contact shadows.
- **Game scalability** (console variables `r.*`, `crates/oxide_render/src/scalability.rs`): limits that apply to all cameras and never change the look chosen in the scene, only the cost ceiling. By default they remove nothing. With the editor view's limits, the lowest always applies. List and usage in [console-variables.md](console-variables.md).
  - Resolution: `r.screen_percentage` (100 = that of the window, 0 = what the antialiasing wants: 67 with TSR and FSR), see temporal upscaling below.
  - Clouds: `r.clouds.max_steps` (steps), `r.clouds.shadows` (0 = no ground shadows, the pass does not run).
  - Height fog: `r.height_fog.max_steps`.
  - Screen-space reflections: `r.ssr.enabled`.
  - Contact shadows: `r.contact_shadows.enabled`.
  - Motion blur: `r.motion_blur.max_samples` (0 turns it off).
  - SSAO: `r.ssao.max_quality` (`Low`, `Medium`, `High`, `Ultra`).
  - Shadows: `r.shadows.soft_sun` (0 = narrow edges), `r.shadows.directional_map_size`, `r.shadows.point_map_size` (powers of two; they are also the base of the Medium and Low levels of the editor view).
  - GI: `r.patina.*`.

### Physical sky

With `sky.mode = Atmosphere`:
- the renderer creates an internal "Atmosphere" entity (the planet, center at −6360 km on Z, ground at z = 0), hidden from the editor and not saved;
- the sun is the most intense `DirectionalLight` in the scene: it receives the disk (`SunDisk`) and, with volumetric fog, the `VolumetricLight`; if the light changes, the disk moves to the new one;
- `environment_lighting` generates ambient light and reflections from the atmosphere. On a camera with Patina that light is Patina's: Bevy's lighting adds no environment map to the opaque surfaces, and the rays of the gather bring the sky back where nothing is in their way (see [patina.md](patina.md), "The light of the sky"). Translucent materials and cameras without Patina are lit by the map as it is. The filtered maps of the sky (and of the reflection probes) are done again every four frames, one map at a time, and at once when they are new (`environment_pace.rs`): Bevy alone does all of them at every frame. The map of the sky belongs to the camera as long as the light is on: a change of its strength, or of any other setting, keeps it. Putting the component on the camera again would start from a black one, a flash in every reflection. The same goes for the antialiasing and its history: `apply` in `settings.rs` gives an effect new values or takes it off, never off and on again.

The sky is physical: with the sun in realistic lux (100,000 lux) it needs an outdoor exposure (`ev100` ≈ 14–15) or the automatic one. A `Sky` with `auto_exposure` gives it by the height of the sun (`sky::daylight_ev100`): 13.6 with the sun high, 10.5 on the horizon, 5 at night, one stop more open under full clouds, for a neutral tone curve. `AcesFitted` shows the middle grey of the scene half a stop darker, and under it the exposure is a third of a stop more open (`settings::daylight_opening`). The numbers were measured on the calibration scene of the study of 2026-12-29 (a slab of albedo 0.18 with a wall, a cube and spheres, sun at 40°, clear sky) and on the start level of a first-person demo: ground of middle grey in the sun stays where a neutral curve shows it (code 135 of 255 against 133) and the shaded front of a crate keeps 0.049 of the display's luminance (0.036 without the opening, 0.088 under the neutral curve), while the full half stop takes the red channel of a saturated red sphere in the sun to 255 on 12.5 % of a close-up (6.7 % at a third of a stop; a path tracer has 15.6 % on the same view). For now only Earth's atmosphere: Bevy's Martian one needs a dust phase texture.

### Volumetric fog

Volumetric fog lives inside entities with `FogVolume` (a Bevy component, saved in the scene): the box is the entity's `Transform` (scale = size). `volumetric_fog.enabled` turns it on for the camera and gives the `VolumetricLight` to the sun; a `VolumetricLight` set by the game stays the game's.

### Height fog

![Backlit height fog on FacetTest: the shadows of the foliage on the cliffs and of the plants turn into rays](rendering/nebbia-altezza.png)

`height_fog` is a fog everywhere, dense low and ever thinner going up, lit by the sun with its shadows. Between trees or columns the sun draws light rays. No boxes are needed.

- **Shape**: the density at height z is `density · exp(−falloff · (z − base_height))`. Below `base_height` it grows, by at most 8 times. With `falloff` 0.2 the density halves every 3.5 m; with 0.02 every 35 m.
- **Light**: the sun (the first `DirectionalLight`) with the cascades of its shadows, the Henyey-Greenstein phase (`anisotropy`: 0 uniform, toward 1 a halo around the sun) and the attenuation of the fog between the point and the sun. Point and spot lights enter too, with their shadows and the same phase: they are read from Bevy's clusters, so every point sees only the nearby lights. A spot light with a pattern lights the fog with its picture. `local_lights_intensity` multiplies them (0 removes them from the fog). The sky is a uniform light of `ambient_intensity` lux, of color `ambient_color`. `color` is how much the fog scatters.
- **How it is drawn**: a full-screen pass after the lighting and before post-processing (`crates/oxide_render/src/height_fog.rs`). Each pixel follows its ray to the surface, or on the sky until it leaves the fog (beyond the height at which the density is below e⁻¹⁶ of the base one; a horizontal or downward ray never leaves it, and at the horizon the fog covers everything). There is no distance beyond which the fog ends: distant terrain and the horizon fade without an edge, even seen from above. The ray has two parts:
  - the march, `steps` segments up to where the sun's shadow cascades end (`maximum_distance` of the `CascadeShadowConfig`, between 128 m and 2 km; 256 m without a sun with shadows): three quarters in the first 64 m, denser near the camera, the rest to the end. Here live the spot cones, the rays between the shadows and the point lights. The starting point has per-pixel noise that changes every frame: with TAA it disappears, with SMAA a fine grain remains;
  - the tail, six segments growing in geometric progression from there to the end of the ray, without point and spot lights.

  The optical thickness of each segment is the exact integral of the density, in closed form (also below the base, where growth is limited), so even segments kilometers long are right. The light of a segment is taken at the height where the density equals its mean, that is where the segment's fog sits: looking down from above, the layer on the ground gets the sunlight that arrives there.
- **Other**: designed for the deferred path, Facet and Patina, with or without MSAA (tried live with Facet, deferred and Patina on FacetTest and PatinaTest; with MSAA not yet). The camera gets Bevy's `VolumetricFog`, which makes depth readable; the `FogVolume` boxes show only with `volumetric_fog.enabled`. Settings are resolved per camera once per frame (below).
- **Cost**: about 0.3 ms with 32 segments in a 1330×610 viewport (RTX 4080, FacetTest: 147 → 142 FPS). The tail to the surface costs no more: in `terrain_demo --bench` with the fog on (2000×1125, 32 segments, RTX 4080, three runs per version) the pass is worth 1.6–1.8 ms with the old fog that ended at 800 m and 1.3–2.0 ms with the new one, within the noise of GPU frequencies; the frame stays between 11.6 and 13.9 ms in both cases. The profiler's `height_fog` span measures the pass.
- **Limits**: only the first sun; the light of point and spot lights does not attenuate in the fog between the light and the point (fine as long as the fog is light around the light); sky light does not account for occlusion.

### Volumetric clouds

`clouds` are volumetric clouds (`crates/oxide_render/src/clouds.rs`, `clouds.wesl`, noise in `clouds_noise.rs`): a layer between `bottom_altitude` and `bottom_altitude + thickness`, on spheres concentric to the atmosphere's Earth, so at the horizon it drops like the real sky.
- **Shape**: a tiling 128³ 3D texture, generated on the CPU in a thread the first time a scene turns clouds on (under a second); until it exists they are not drawn. The shape channel (Perlin-Worley eroded by Worley) is equalized, so `coverage` really is the fraction of cloudy sky (0.35 = scattered cumulus). A wide slice of the same noise acts as a weather map: where it is cloudier the cumulus rises to the top of the layer, elsewhere it stays low and flat, and the base changes height from cloud to cloud. `shape_size`, `detail_size`, `detail_strength` (details show only in the nearer half of `distance`); the wind (`wind_direction`, `wind_speed`) moves them.
- **Light**: the first sun, passed through the transmittance of Bevy's atmosphere (clouds warm up at sunset and go out below the horizon), with the shadow of the clouds themselves (six samples toward the sun). Single scattering with the two-lobe phase (the halo around the sun and the golden edges against the sun), multiple scattering as a nearly uniform light that penetrates deeper (`multiple_scattering`: 0 makes them dark inside). The sky is a light of color `ambient_color` times `ambient_intensity` as a fraction of the sun, brighter at the top. Far away (`distance`) they fade into the sky.
- **How it is drawn**: a full-screen pass after the lighting and before height fog, in its own texture, above the sky and the geometry farther than the clouds. In empty space the ray takes double steps and looks only at the shape; when it enters a cloud it steps back one step and goes on densely with the details. At most `steps` samples, with a different starting point every frame.
- **Temporal accumulation**: the new frame is blended with the history (90%) reprojected by direction (clouds are kilometers away: what matters is where the camera looked, not where it stood), clamped between the minimum and maximum of the neighbors in the new frame so that no trails remain. Edges are smooth even with SMAA or without antialiasing (`cloud_resolve.wesl`). The sky is compared only with the sky (the march writes the coverage of what stands in front of it as `-1 - c`): with the leaves among its neighbours, where there is no cloud, the sky at the edge of a tree kept none and every crown had a halo under a dark cloud.
- **Ground shadows**: every frame a 512² shadow map, 20 km on a side, around the camera, seen from the sun with the same density as the clouds (`clouds.wesl::shadow_map`). After the deferred light (and Patina's GI) a pass recomputes from the G-buffer the light of the first sun, with its shadows, as Bevy does, and removes the part the clouds block (`cloud_shadows.wesl`). `shadow_strength` controls it (0 = no shadows). Height fog also reads the same map: the sun that lights it drops under the clouds, and between one cloud and another the rays show. Only on deferred cameras; forward meshes do not get them (see the roadmap). Patina's GI does not read the map: the sun that lights the cards drops by the average covered part (`CloudsSettings::average_sun_transmittance`).
- **Probes**: the reflection probe bake sees the physical sky, the height fog and the clouds of the global settings (`SceneCapture` cameras), without post-processing and without cloud shadows (the bake is forward).
- **Status**: tried on FacetTest with the physical sky, by day and at sunset, toward the sun and with the back to it, with shadows on an 8 km plane and the camera turning (no trails), and with a probe bake (`docs/rendering/nuvole-giorno-tramonto.jpg`, `docs/rendering/nuvole-ombre-a-terra.jpg`). Cost: within the measurement noise in a 1390×615 viewport (RTX 4080, 7.0–7.3 ms per frame with and without clouds and shadows).

![Smooth clouds with accumulation and their shadows on the terrain](rendering/nuvole-ombre-a-terra.jpg)

![Clouds by day and at sunset toward the sun](rendering/nuvole-giorno-tramonto.jpg)

## Level sky (`Sky`)

The **Sky** entity (menu *Add → Sky*, `entity.create kind=sky`) holds the sky of the level: time of day and weather in one place (`crates/oxide_render/src/sky.rs`). One per level; if there are more, the first applies. If the scene has no `DirectionalLight`, *Add → Sky* also creates the "Sun".

- **Sun**: from the time (`time_of_day`, 0–24), the day of the year (`day_of_year`) and the latitude (`latitude`, the Canary Islands by default) the position of the sun is computed, with declination and hour angle. The most intense `DirectionalLight` turns there: `sun_illuminance` lux by day, fading to zero below the horizon. `north` rotates the sun's path around the level (0 = north toward +X, the sun rises at +Y).
- **Time passing**: with `day_length_minutes` > 0 the time advances with game time (a whole day in that many real minutes). Outside Play the game is paused and the time stays still.
- **Weather**: `weather` picks a preset (Clear, Partly Cloudy, Cloudy, Overcast, Foggy) that decides the cloud coverage and the extra height fog. When the preset changes, it moves from one to the other in `weather_transition` seconds (immediately if the game is paused).
- **Layer above the Render Settings**: the sky does not write into the scene's `RenderSettings`. It computes a layer (`SkyLayer`) that is applied to the resolved settings of each camera, of the probes and of Patina: physical sky on, clouds on with the weather's coverage, height fog density increased. Shape and colors of the clouds, exposure and post-processing stay those of the Render Settings. Removing the Sky returns the scene to how it was.

## Decals (`Decal`)

A component on a dedicated entity (`crates/oxide_render/src/decals.rs`):
- `kind`:
  - `Forward` (default): a quad in the entity's XY plane (1×1 m, scaled by the `Transform`) that projects along local −Z; the top of the picture is local +X, its right +Y. It is drawn after the lighting over the scene depth, so it applies also to Facet pixels and with Patina. `depth_fade` is the distance from the plane beyond which the surface no longer takes it; the default is 0.5 m, against Bevy's 8, which leaves the quad visible even in empty space.
  - `Clustered`: a 1×1×1 cube that projects along −Z, applied in the material of Bevy's meshes (forward and deferred). **It does not reach Facet pixels**, which writes the G-buffer itself.
- `image`: path of a Content texture (`decals/crepa.png` loads `decals/crepa.ktx2`, the imported one); empty = color only. The texture must be imported, so used by a material or not skipped by the import.
- `color` multiplies the image; alpha controls the opacity.

## Reflection probes (`ReflectionProbe`)

A volume (1×1×1 cube scaled by the `Transform`): the surfaces inside take reflections and ambient light from its cubemap, filtered on the GPU by Bevy (`GeneratedEnvironmentMapLight`). Not the opaque surfaces of a camera with Patina, whose ambient light and reflections are Patina's: there a probe lights only what Bevy draws by itself (translucent materials). Fields: `cubemap` (`.ktx2` path in Content), `intensity` (cd/m²), `bake_resolution`.

**Bake** (`oxide.render.bake_probe {entity}`):
1. Six 90° HDR cameras at the probe's position, without tonemapping or rendering settings, render the scene for 30 frames, the time for Facet to load pages and for Patina to update the light.
2. The images are read back from the GPU and reprojected into an RGBA16F cubemap. Each texel takes the direction from the face table and brings it into the world as the engine samples it (`axes::cube_direction`, then the probe's rotation).
3. The cubemap is saved as uncompressed KTX2 in `Content/probes/<name>.ktx2` and the probe uses it immediately from memory.
4. After the import (the Content `.ktx2` files are copied as they are) the probe loads it from the file.

`oxide.render.state` reports the last bake (finished, error).

The editor's gizmos and grid live on render layer 31 (`oxide_remote::editor::EDITOR_RENDER_LAYER`), seen only by the editor camera: the bake (and the game cameras) do not see them. Limits: no parallax and no blending between probes beyond what Bevy does.

## Custom materials (`ShaderMaterial`)

For materials drawn as a node graph (`.oxmat`, with parameters, instances and preview in the editor) see [material-graph.md](material-graph.md). `ShaderMaterial` remains for those who want to write the shader by hand.

A WESL or WGSL shader from Content that extends `StandardMaterial` (`crates/oxide_render/src/materials.rs`).

- The `ShaderMaterial` component goes on an entity with `Mesh3d`. It contains:
  - `shader`: path in Content, for example `shaders/pulse.wesl`;
  - the base material parameters: color, texture, metallic, roughness, emissive;
  - four free `Vec4` (`params0..3`) and a `texture` for the shader.
- It becomes an `ExtendedMaterial<StandardMaterial, OxideShader>` in place of the `MeshMaterial3d<StandardMaterial>`. When the component is removed, the mesh goes back to a `StandardMaterial` with the same base parameters.
- The shader replaces the `StandardMaterial` fragment in the forward pass and in the deferred G-buffer. The depth-only, normal and shadow prepasses stay the base ones. It must be written like Bevy's `pbr.wesl`:
  1. `pbr_input_from_standard_material`;
  2. the changes;
  3. `deferred_output` in the `@if(PREPASS_PIPELINE)` branch, otherwise `apply_pbr_lighting` and `main_pass_post_lighting_processing`.
- The data comes from the `oxide_render::shaders::material` library: `oxide_material.params0..3`, `oxide_texture`, `oxide_sampler` and `time()`. `time()` is needed because in the prepass `mesh_view_bindings::globals` does not exist: there `globals` sits in another binding.
- The shader is chosen at runtime: the pipeline key carries an index into a shader registry, because Bevy wants a `Copy` key. Until the file is loaded the base material shows. If it does not load, does not compile or imports a module that does not exist (Bevy then retries forever without errors and the mesh disappears), the mesh gets a magenta error material and the error goes to the Output Log; saving the shader again retries.
- **Hot reload**: the Content `.wesl` and `.wgsl` files are `Shader` assets, copied at import ("Shaders" filter in the Content Browser). When the file is saved with the editor open, the watcher reimports, the game reloads the asset and Bevy recompiles the pipelines.
- Facet uses only `StandardMaterial`: on a Facet mesh the component leaves the base material (warning in the log).

The Third Person template (`oxide new --template third_person`) has the example `Content/shaders/pulse.wesl` (glowing stripes going up), used by the Cube of its level.

## Texture streaming

The textures of the models load with their small mips alone (up to 128 texels), so a level opens without waiting for the
large ones. From then on the engine (`oxide_render::texture_streaming`) keeps on the GPU only the mips that are seen, and
reads the others from the project's files, or from the `.oxpak`, when something gets near. A mip that is not there yet is
seen as blur for a few frames, never as a hole.

**What streams.** The textures in files of their own that a glTF or an FBX uses, if they are larger than 128 texels and
their sides are multiples of four. Everything else is loaded whole: the images inside a `.glb`, the layers of a terrain,
decals, the UI, material graphs, cubemaps, whatever a script loads by its name. In a processed glTF the name of a texture
that streams ends in `.stream.ktx2`; the asset behind it is the usual `.ktx2`.

**Which mip.** For the meshes Facet draws the GPU measures it, on a pixel out of 64 of what is really in view: hidden
surfaces ask for nothing. For the others the CPU works it out from the distance of the mesh and from how much of the
texture there is in a metre of it. The mip a texture needs is brought at once; one it no longer needs goes away only
when the pool is full, after a second and a half without being seen. A texture of a material nobody measures (custom
shaders, graphs) keeps all its mips.

**Filtering.** A texture without a sampler of its own, and every texture of a model, is sampled with trilinear filtering and 8× anisotropy (`oxide_runtime::texture_filtering`), as Facet, the material graphs and the terrain layers already were: a floor seen at a grazing angle keeps its detail. A glTF texture whose sampler asks for nearest filtering (pixel art) keeps it, without anisotropy.

**The pool** (`r.streaming.pool_mib`, from the quality `sg.textures`: 512 MiB at Low, 2 GiB at High, where a game starts, 3 GiB at Ultra) is the most those
textures may take together. When what is seen does not fit, the largest textures give up a mip first, so a small card
gets a softer picture instead of running out of memory.

**No hitches.** Reading and decompressing happen on two threads; the frame only copies up to `r.streaming.upload_mib`,
then exchanges the texture when it is whole.

`r.streaming.list` in the console says how much memory the textures take, how much they would take whole, and which are
the largest: `oxide editor game.brp method=oxide.command.run params='{"line": "r.streaming.list"}'`, or the same line in
the console. `r.streaming.enabled 0` loads everything, for comparison.

A texture larger than **Virtual Texture Size** in the Project Settings is not kept in whole mips but in tiles, of which
only the ones that are seen are on the GPU: [virtual textures](virtual-textures.md).

## How a camera shows the scene (`ViewStyle`)

`oxide_render::view_style::ViewStyle` is a camera component: `Lit`, `Unlit`, `Wireframe`. It applies only to that camera. The
viewport buttons set it on the editor camera; another view (for example the material preview) has its own:

```rust
commands.entity(preview_camera).insert(ViewStyle::Unlit);
```

- Unlit shows base color plus emission, read from the G-buffer: transparent materials stay lit.
- Wireframe shows the triangles of everything, Facet included.
- The visualizers (`ActiveVisualization`) skip cameras with `RenderInternal`, so the previews.
- **Shader Complexity** (Visualize › Optimization, Alt+8) colours every pixel by the estimated cost of its shaders, with
  translucent layers added up: see [shader-complexity.md](shader-complexity.md).

`view_resolution::ViewResolution(0.5)` draws the camera in fewer pixels and enlarges the image; picking and gizmos do not change.
In the game `r.screen_percentage` puts it on the cameras that draw in a window (67: two thirds of the pixels per side). At 0,
the default, the antialiasing decides: two thirds with `Tsr` and `Fsr`, every pixel with the others.

**Temporal antialiasing and upscaling** (`temporal_upscale.rs`), what the menus call TAA and TSR. The frames that were drawn
before smooth the edges of this one and, when the camera draws fewer pixels than the window has (`Tsr`, or `Taa` with a lower
`r.screen_percentage`), fill in the rest. What comes after (bloom, tone mapping, sharpening, grain, the interface of the game)
works on a picture as large as the window:

- every frame samples the scene in another place of the pixel, with a sequence of Halton that is longer the fewer the pixels
  drawn; the textures are read as sharp as the window wants them (`MipBias` + log2 of the scale);
- `temporal_upscale` takes the place of Bevy's `taa`, at full resolution too, where Bevy's lets woods in the wind flicker: each pixel of the window takes the samples around it by how near they
  fall, and adds them to its history, followed along the motion vectors and kept within the colours that are around it now.
  Where the picture stands still the history holds as many samples as it can, and more only make it better. Where it moves,
  the history is moved along with it, and a pixel of it that falls among four comes out as a little of each: every frame
  blurs it along the way it goes. So there it holds nine frames, whatever a frame weighs (with thirty-five, a walk left the
  leaves of a wood a fifth of their fine contrast), and what the move took is put back in the picture that is shown, never
  in the history: the difference between the history read with a sharp filter and with a smooth one, kept within the
  samples of this frame so no edge gets a halo. Where the picture runs (more than six pixels in a frame) the history holds
  fewer frames still: over a wood, at speed, the near leaves pass in front of the far ones, and left a trail;
- Bevy makes the picture of a camera as large as the camera. `prepare_output` has it make a second one, as large as the
  window, and the pass puts it in the place of the first halfway through the frame: no pass before or after it knows;
- the effects that follow and read the depth pixel by pixel (depth of field, motion blur) get it in the size of the picture
  too, from a small pass (`temporal_upscale_depth`) that runs only for them, after TSR and after FSR: for each pixel the depth of the sample nearest to it. With Bokeh so does
  the second picture the depth of field draws in. The effects are those of Bevy, unchanged, and the circle of confusion is
  measured in pixels of the picture that is blurred. A pass of yours after the upscaling finds in `ViewDepthStencilTexture`
  a depth as large as what was drawn, or as the picture with one of those effects: read it by UV;
- the camera must fill the window and be the only one that draws the world in it. The 2D cameras of a higher order (an
  interface, a menu with a camera of its own) do not count: they draw over the picture when it is large already, in all the
  pixels of the window. With another 3D camera, or a viewport, Bevy's `taa` does its work (the log says so once); then, and
  with the other kinds of antialiasing, a picture drawn in fewer pixels stays small to the end and is enlarged with a
  bicubic filter, whatever draws in the window with it.

The viewport of the editor takes the same path, while one edits and in Play: one camera draws in it at a time. In Play those
are the cameras of the game that the game itself keeps on: one it has turned off (`Camera::is_active`) stays off.
While simulating, or detached from the game, it is the camera of the editor that draws: it has the `RenderSettings` of the
level, and nothing of what the code of the game puts on its own camera (an effect, another antialiasing). Possess the player
to see those. `settings::ViewAntiAliasing` gives the viewport an antialiasing of its own, and `ViewResolution` its pixels: the
quality menu of the viewport (`viewport.quality`) uses them. With the resolution on Automatic (0) it is drawn as the game is.

**When the camera is cut**, the history is of another place and is dropped, with TSR and with FSR. A cut of the view of the game
([camera-rail.md](camera-rail.md)) and the middle of a fade to black say so. Any other jump is found where the picture is drawn:
more than 5 metres from one frame to the next, and more than eight times what the camera did in the frames before, so what flies
fast is not taken for one. Code that moves a camera less than that, to a place where everything seen is different, sets
`TemporalAntiAliasing.reset` on it in the same frame; Bevy turns it off again.

### FSR 3.1

`AntiAliasing::Fsr`, "FSR 3.1" in the menus (`fsr/`), is AMD's temporal upscaling as another choice beside TSR: on every graphics
card, with compute shaders of ours and no library of AMD's. Without the generation of frames. The notice of AMD and of the port
it comes from is in `crates/oxide_render/src/fsr/NOTICE.txt`, with what changed, and goes in the licenses file of every packaged
game: a crate names every such file in its manifest, `[package.metadata.oxide] notices`, and one that is missing stops the
packaging.

It stands where TSR does, for the same cameras. The pixels drawn, the picture as large as the window with its depth, the sharper
textures and the rest of the frame are those above; `r.screen_percentage` sets the quality mode (67 is AMD's Quality, 59
Balanced, 50 Performance, 33 Ultra Performance, 100 native antialiasing). The jitter is as long as AMD wants it, 8 frames times
the square of the ratio.

Six programs, one after the other (`fsr` in the Profiler, then `fsr_show`, which puts the picture where the frame looks for it):

1. `prepare_inputs`: the motion and the depth of what is nearest around each pixel drawn, and the depth carried to where it was
   in the frame before;
2. `pyramids`, 3. `shading_change`: where the light changed for a reason that is not the motion;
4. `prepare_reactivity`: how much the history of each pixel can be believed, and the locks of what is thin;
5. `luma_instability`: where the light goes up and down with the jitter;
6. `accumulate`: the picture of the window.

What it takes from the frame:

- **depth** reversed and without an end, as the engine has it, and **motion vectors** without jitter, turned around: FSR wants
  them from now to before;
- **exposure**: the picture is multiplied by the tone mapping only later, by what the automatic exposure finds. FSR gets the one
  of the frame before (`fsr_exposure`, one number), and the change of the exposure of the camera. AMD's own automatic
  exposure, which looks for it in a pyramid of the whole picture, is left out;
- **see-through things** have neither depth nor motion. The picture is copied before they are drawn, and where they changed it
  the history counts less: AMD's own way to make the reactive mask, without its threshold, which would flicker. Water is among
  them. `r.fsr.reactive_mask` says how much (1: as much as the picture changed; above it the trail behind glass that moves is
  fainter still, and water holds fewer frames; 0 skips the copy and the pass). The fogs come after and do not count;
- **sharpening**: `sharpening` of the settings is the same algorithm as FSR's own (RCAS), so that one is left out.

Measured in a wood at 2560 × 1440 and 67% (RTX 4080): 0.50 ms with FSR, 0.19 ms with TSR, in a frame of 12.4 ms. FSR is
sharper on grass and leaves, and about a tenth darker there, where bright and dark are mixed: it averages the frames after a
tone curve, which makes flicker less and bright points weaker. On even surfaces the two are as bright.

TSR takes its place, with a line in the log, for a camera without perspective, a picture drawn in fewer than 32 pixels a side and
a graphics card that cannot write one-channel textures from a compute shader; and for the first moments, while the programs are
compiled ([shader-preparation.md](shader-preparation.md): from the second start on they are ready before the level is seen).

The memory is 17 bytes for each pixel of the window (TSR has 18) and 51 more for each pixel drawn: 147 MB at 2560 by 1440 and
67 %, against 66.

## In the editor

**Render Settings panel** (tab next to Details):
- at the top you choose where: *Scene* (the "Render Settings" entity without a camera, for all cameras) or a game camera (● = has its own settings);
- *+ Create Scene Settings* / *+ Override on This Camera* create the component;
- the body is the `RenderSettings` component inspector: the same field editor as Details, with undo, saved with the scene. The groups (Bloom, Height Fog, Depth Of Field…) are categories that open and close: in components with at least six groups they start closed, and a blue dot next to the name says the group is on (`enabled`). With a search the categories open on their own (`docs/rendering/editor-categorie.png`);
- at the bottom: *+ Fog Volume*, *+ Reflection Probe*, *+ Decal*, and the list of probes with *Bake*.

**Lights panel**: all the lights (type, intensity in lux or lumen, color, shadows, which one is the sky's sun); clicking a light selects it and below it you edit its `DirectionalLight`/`PointLight`/`SpotLight`, the cascades and the pattern of a spot. *+ Directional*, *+ Point*, *+ Spot* add them.

**Lights cast shadows by default**: a directional, point or spot light made in the editor (Add menu, the Lights panel, `entity.create`, Add Component) has `shadow_maps_enabled` on, and Reset to Default goes back to on (`oxide_runtime::editing::{point_light, spot_light, directional_light}`). Bevy's own default is off, so lights spawned from game code keep it off unless they ask for it, and level files keep the value they were saved with. Cost: a point light's shadow is a cube map, six shadow passes of `r.shadows.point_map_size` per light; a spot light is one pass, the sun is its cascades at every frame. Turn shadows off on small fill lights in a scene with many of them.

### Patterns in spot lights

A spot light can have a picture in front of its lamp: the shape of a headlight on the road, a window, a gobo, leaves. It is the `LightPattern` component (`crates/oxide_render/src/light_patterns.rs`), with one field:

- `image`: a texture of the Content (`lights/road.png` loads `lights/road.ktx2`, the imported one). White lets the light through, black stops it; only the red channel is read, so the picture is in black and white and the colour is the light's. Empty = the whole cone. It must be a flat picture: with the cubemap of a reflection probe, or a texture the graphics card does not filter, the light is a plain one and the log says so.

The picture fills the cone exactly: its sides touch the circle of `outer_angle`, whatever the angle, and its corners are never seen. It is seen as from the lamp, with the local +Y of the light at the top (a light that looks forward has it up). `inner_angle` and `outer_angle` still fade the edge: for a picture with edges of its own (a window) bring `inner_angle` close to `outer_angle`. To dim the light without changing its shape there is `intensity`.

| | |
|---|---|
| Details, Lights panel | a spot light made in the editor has the component with no picture; on another one, Add Component → Light Pattern. The field chooses among the textures of the project |
| Level file | `"oxide_render::light_patterns::LightPattern": (image: "lights/road.png")` |
| Control API | `component.add` with `component: "oxide_render::light_patterns::LightPattern"` where the light does not have it, then `entity.set_field` with the same `component`, `path: ".image"` and `value: "lights/road.png"` |
| Rust | `LightPattern { image: "lights/road.png".into() }` next to the `SpotLight`; or Bevy's `SpotLightTexture` with any image, also one the game draws (a video, a camera) |
| Tarsia | in a `spawn`, like the fields of any component of Rust: `LightPattern.image: "lights/road.png"` ([tarsia.md](tarsia.md)); a script does not change it afterwards, nor those of the others |

**Who sees it.** Every surface lit by Bevy's lighting, which is all of them: ordinary meshes and materials, Facet (it writes the G-buffer and the deferred lighting does the rest), terrain, foliage, water. The shadow of the light multiplies it. A picture with mips (an imported texture has them) is read at the one that fits the pixel, so it does not glitter from far away. Height fog too: the beam has the shape of the picture. And Patina: the light of the surface cache is multiplied by a copy of 64×64 texels of the picture, so what bounces off the road is the light that gets there. A picture imported again and a video change the copy too: a picture that changes after a while of standing still starts the average of the bounced light again, the frames of a video go into it.

**Who does not.** Lit particles and Bevy's fog volumes take the whole cone, as if there were no picture. So does the whole scene, Patina included, where the graphics card or the system has no arrays of textures: in a browser, and on the old cards where reflection probes are one at a time. There a light with a pattern is a plain spot light, brighter than the picture would make it.

**Cost.** Without a picture in the scene, one comparison for each spot light that reaches a pixel, and three bindings more in each view (a buffer, a small array of textures, a sampler); no shader variants. With one, a texture read for each light with a picture. The fog takes the code only while a light has a picture. At most 64 different pictures at a time (8 where the device cannot leave an array half empty); the lights beyond stay plain, with a warning in the log.

Bevy's `PointLightTexture` and `DirectionalLightTexture` work too from Rust, on surfaces only: the fog and Patina do not see them, and neither has a field in the editor.

### The lamps at rest

A point or spot light draws its shadow map again only when what it holds may change (`oxide_render::light_shadows`): when something that casts shadows moves, appears, goes away or changes mesh, material or layers within the reach of the light, or when the light itself does. Skinned meshes, morph targets, foliage in the wind and materials that move their outline with the time keep the lights around them awake. After a change the map is drawn for 30 frames more, for what arrives late (pipelines, streamed clusters), and once every 64 frames anyway. What is drawn goes through a schedule with only the passes that a shadow needs. The Profiler shows how many maps were drawn of how many (*Lamp shadow maps redrawn*), and `r.shadows.still_lights 0` draws them all at every frame.

### The shadows of the sun

A directional light has the size of its `SunDisk` (`angular_size`; without one, the 0.53° of the sun seen from the Earth), and its shadows are as soft as that makes them: sharp where a foot touches the ground, about 9 cm wide under a branch 10 m up, wider under a crown at 25 m. `shaders/sun_shadow.wesl`, put into Bevy's `shadows.wesl` (`axes.rs`):

- **Search**: 16 taps of the shadow map around the point tell how far above it is what hides the sun. A tap counts only when it really stands before the disc of the sun, or a surface that leans would hide itself. The taps are at the same places for every pixel: with places of its own, one pixel found the leaf above it and the next one did not, and the shade under a crown was full of dots that no filter took away.
- **Filter**: 32 comparisons on a disc as wide as the penumbra at that height, in metres: the same width in every cascade, so where one ends is not seen. Between 2 and 16 texels; a narrower one goes to Bevy's even filter, which has no grain. So does a point where the search finds nothing: what hides the sun from a few centimetres away is seen only by the tap in the middle, and an answer of "in the light" cut the shadow of a leaf on the next one along the texels of the map, in blotches.
- The pattern turns from frame to frame only with a temporal anti-aliasing (TAA or the upscaling below 100%), which puts the frames together; otherwise it stays still.
- The cascades reach 60 m further towards the sun than what is in view (`sun_shadows.rs`): what stands higher keeps its height in the map, and with it the width of its shadow.

`r.shadows.soft_sun 0` (Low quality) goes back to one narrow edge everywhere. A bigger `angular_size` gives the light of a hazy day.

### The cascades of the sun

A level says how far the shadows of its sun reach and where the first cascade ends (the `CascadeShadowConfig` of the light: its first and last bound). How many cascades lie between the two is the engine's choice (`sun_shadows.rs`, `split`): as many as it takes for no cascade to be more than three times as deep as the one before, never fewer than the level lists, at most `r.shadows.sun_cascades` (6; 10 at Ultra, 3 at Low). The texels of a cascade are as many times larger as it is deeper: the Landscape template listed four cascades over three kilometres, the last one began at 380 m with texels of 3.7 m, and from there on no tree had a shadow. With six (14, 41, 120, 351, 1026, 3000 m) the wood keeps its shadows to a kilometre, for about 0.4 ms of GPU. `r.shadows.sun_distance` shortens or lengthens the reach of every sun (0.5 at Low).

Bevy allows four cascades; `third_party/bevy_pbr` raises the limit to ten. The component of the level keeps what the level asked for, for the Details panel and for a save: the engine's bounds are in it only while Bevy builds the cascades (`PostUpdate`) and while it copies the lights for the renderer. Cascades that start beyond 40 m are not drawn at every frame where there is vegetation (`facet/far_shadows.rs`).

A plant of the terrain casts a shadow up to a distance that goes with its height, `r.shadows.plant_reach` times (150; `wanted` in
`cull.wesl`): there the shadow is some seven pixels tall in a window 1080 high. So the grass of a meadow casts for some tens of metres, in
the cascades that have texels for it, and a wood as far as it is seen. In the meadow of the Landscape template the grass casts at the price
its shadows had without it: the far shadows of shrubs and saplings, that nobody saw, cost as much.

All of this is for a sun that keeps its cascades: with `r.shadows.virtual` off (at the Low level of the shadows it is), on a card that does not run Facet, for a camera with MSAA or without a depth prepass, and for a second sun. Otherwise the brightest sun has a virtual shadow map in their place: a shadow texel of about a pixel at any distance, drawn only where the screen looks and kept until something changes ([virtual-shadow-maps.md](virtual-shadow-maps.md)).

Both read `oxide.render.state` at intervals. The "pinned" inspector is the `DetailsPanel` in `pinned` mode: one entity and a component filter, read by itself via BRP.

**Add** menu and `entity.create`: also `sky`, `render_settings`, `fog_volume`, `reflection_probe`, `decal`.

**Control API** (version 5):

| Method | Parameters | Response |
|---|---|---|
| `render.state` | — | cameras, global settings, lights, probes, decals, fog volumes, last bake |
| `render.ensure_settings` | `{ "camera"?: id }` | `{ "entity" }`: creates the scene entity or the component on the camera if missing |
| `render.bake_probe` | `{ "entity": id }` | `{ "cubemap", "file" }` |
| `lights.list` | — | the lights |
| `panel.show` | `"render_settings"`, `"lights"` | |

Values are changed with `entity.set_field` (e.g. `component=oxide_render::settings::RenderSettings path=.bloom.enabled value=true`).

## When the rendering fails

A shader that reads outside its memory or never ends, an unstable card or a driver that is updated: the game loses the
card and cannot draw any more. Then:

- **The log** (`game.log`) says which pass ended last and which had begun and not ended, and at which address the card
  failed, as far as the driver knows (`third_party/wgpu-hal/OXIDE.md`). With Vulkan; the passes only on NVIDIA.
- **The player** reads that the graphics card stopped responding (or has no memory left) and that the game has to close,
  with the path of a report `crash-<date>.txt`, which ends with the last lines of the log. In the editor and on a server
  there is the report and no message.
- **The game closes**, also when a system is still waiting for the card: five seconds after the message, it is ended.

**An error that is not the card's** (something wgpu does not accept, or no memory left) closes the game as a panic does:
a report with the error, the thread and the stack it comes from, and a message. A game with a `RenderErrorHandler` of its
own decides by itself.

A game that goes down has **one report**. It fails in other places too: what comes right after the first error is added
below it, up to twenty times, and the player reads one message. Not every error closes the game, though: what goes wrong
more than 30 seconds after the report was begun and the message was read has a report and a message of its own.

| Environment variable of the game | |
|---|---|
| `OXIDE_GPU_CHECKPOINTS=0` | no marks around the passes: the log does not name them |
| `OXIDE_DEBUG_GPU_LOSS=1` | the card is made to stop after 600 frames, to see all of this. The whole screen stops for some seconds, and other programs may lose the card too: save your work first |
| `OXIDE_DEBUG_RENDER_ERROR=1` | an error of wgpu after 600 frames |
| `OXIDE_DEBUG_PANIC=render` | a panic after 600 frames, with a frame half drawn (any other value: a panic in the third frame of the game) |

## Meshes that are only on the graphics card

A mesh made with `RenderAssetUsages::RENDER_WORLD` alone has no data in the main world after its first frame: hardware
rays, effects on its surface, virtual geometry made during play and the navigation map leave it out. The log says it once
for the rays.

## Checks

In the editor (port 17821, control API: `component.add`, `entity.set_field`, `editor.screenshot`):

| Test | Result |
|---|---|
| Sandbox, physical sky | sky and haze at the horizon (`docs/rendering/sandbox-cielo.png`) |
| Sandbox, bloom + SSAO + TAA, color grading, exponential fog, automatic exposure | each changes the image as expected |
| Sandbox, 12×4×12 m `FogVolume` + volumetric fog | fog in the box, sun with `VolumetricLight` (`docs/rendering/sandbox-nebbia-volumetrica.png`) |
| FacetTest (Facet, deferred), `height_fog` turned on from the editor (`entity.set_field`), low sun in front of the camera | the fog thins with height; backlit, the shadows of cliffs and plants cut the fog into rays (`docs/rendering/nebbia-altezza.png`); turned off and on again without errors |
| FacetTest (Facet, deferred): depth of field (f/1.4 at 6 m), chromatic aberration, vignette, film grain | the near cliff and the far plants blurred, colored fringes on the edges, stronger grain in the dark sky (`docs/rendering/effetti-lente.png`) |
| FacetTest: metal slab (roughness 0.05) with a cube on top, `screen_space_reflections` | the cube mirrors sharply in the slab (`docs/rendering/riflessi-ssr.png`); the thin leaves of the bush only as dots, as happens with SSR |
| FacetTest: `contact_shadows` with the sun asking for them | fine shadows in the crevices of the Facet cliff |
| FacetTest: distortion 0.4 with scale 1; 0.2 with scale 1.1 | barrel; with scale 1 the edges stretch, with 1.1 they do not (hence the default) |
| FacetTest: motion blur, editor camera moved every frame | the plants stretch horizontally; off, they return sharp |
| FacetTest at night (sun at 3 lux, `ev100` 6), dense `height_fog`, a point light and a spot with shadows pointing down | halo around the point light; the spot's cone in the fog with the plants backlit, continuous even against the sky (`docs/rendering/nebbia-luci-locali.png`); with `local_lights_intensity` 0 they disappear. Cost under the measurement noise (116–119 FPS with the lights, 113–115 without, CPU busy with other sessions) |
| Scene saved and reloaded | settings and fog box come back; the internal planet is not saved |
| Sponza (Facet + Patina, game in release), global settings | post-processing, fog and sky without errors (`docs/rendering/sponza-impostazioni.png`) |
| Sandbox: color-only forward decal; probe with bake | the decal on the floor; after the bake the cube's ambient light changes (`docs/rendering/sandbox-decal-probe.png`) |
| FacetTest (scanned models): bake of a 256² probe | 3 MiB KTX2 in `Content/probes`; continuous faces along the edges, sky at the top and ground at the bottom (`docs/rendering/probe-cubemap.png`); after the import and the scene reload Bevy generates the filtered map from the file |
| Sponza: forward decal with a Content texture | on the floor |
| `facet_demo --facet-deferred --decal` | the decal on the Facet sphere, cut where there is no surface (`docs/rendering/decal-su-facet.png`) |
| New project from the template (`oxide new`), opened in the editor | the cube with the Content shader's stripes, in deferred; saving `pulse.wesl` with red stripes changes it at once, without restarting the game (`docs/rendering/materiale-custom-hot-reload.png`) |
| Editor panels (sandbox): `render.ensure_settings`, sky and bloom via `entity.set_field`, `panel.show`, sun selection, `entity.create` of fog/probe/decal, saved scene | the panel shows and edits the scene's settings, Lights lists and edits the sun; everything ends up in the scene (`docs/rendering/editor-render-settings.png`, `docs/rendering/editor-lights.png`); same FPS with or without the panels in view (~145) |

Note: a first attempt made Bevy panic (`atmosphere/environment.rs`): the atmosphere's environment probe was on the camera before the planet had been extracted. Now the planet is created first and the atmosphere components go on the camera from the next frame.

## Measurements to redo on an idle machine

The tests were done with the CPU at 50–60% from other sessions: the FPS are valid only as comparisons within the same moment. To measure: cost of bloom, SSAO, TAA, automatic exposure, physical sky with the environment map, volumetric fog, of the probe bake and of custom materials.
