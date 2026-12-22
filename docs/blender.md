# Blender add-on (OxideEngine Link)

Status: version 1.1.0, Send to Oxide. Next steps in [roadmap.md](roadmap.md).

A Blender add-on with one button, **Send to Oxide**: the selection, or a collection, becomes a glTF in the `Content/` of the project open in the editor; the editor imports it, puts it in the level the first time, and the game reloads it at every new send. The user documentation is the page *Blender add-on* of the documentation site (`web-docs/content/3.content/5.blender.md`).

## Where it lives

- The code is in its own private repository, `altercode/oxideengine-blender`, mounted here as the **optional** submodule `tools/blender` (`update = none`, like `web-docs`): `git submodule update --init tools/blender` to have it. The engine builds without it.
- `tools/blender/oxide_link/` is the add-on: Python, standard library only. The same folder is an **Extension** (Blender 4.2+, `blender_manifest.toml`) and a **classic add-on** (Blender 3.6–4.1, `bl_info` in `__init__.py`), so one zip installs everywhere.
- The add-on has its **own version**, starting at 1.0.0 (manifest and `bl_info`, kept equal; `build.py` refuses a mismatch).

## How a send works

Nothing new on the engine side: the add-on uses the editor's control API (`oxide_protocol::editor_control`).

1. The port comes from the discovery file (`%LOCALAPPDATA%\OxideEngine\editor-control.json`) or from the add-on preferences; `project.status` gives the project's `root` and `content`.
2. The glTF exporter writes `.gltf` + `.bin` + images (not a GLB: the images stay files of their own, with their settings, and several models can share them) into `<root>/.oxide/blender/<name>/`, outside the watched `Content`. Then the files are moved into `Content/<folder>/<name>/`, buffers and images first, the `.gltf` last; files of the previous send that are no longer named are removed.
   Before the move, `materials.repair` compares the staged `.gltf` with the Blender materials. Where the Base Color, Metallic or Roughness socket is fed by nodes the exporter cannot read (a ColorRamp on a Layer Weight, noise, mixes: the usual procedural car paint), the exporter leaves the value out, and glTF then reads white, full metal, fully rough. The add-on writes a plain value instead: for the colour, the nearest colour found walking up the nodes (an RGB node, a ColorRamp at 0.5, the mean of an image, an unconnected colour field, through node groups), otherwise the viewport display colour; for metallic and roughness, the material's viewport values. The send's message and the editor's toast (a warning then) name the materials changed; the `.blend` is not touched. The clear coat travels as `KHR_materials_clearcoat`.
3. `content.import { files: [<the .gltf>] }` imports it at once (a file already in `Content` is not copied), the add-on waits for `project.status.busy` to clear on a Blender timer, then — for a new asset with *Place in Level* — `content.spawn { path, position }`, and `toast.show`.
4. An asset already in the level reloads by itself: the import changes its processed file and the editor sends the game `oxide.asset.reload` (hot reload, [asset-pipeline.md](asset-pipeline.md)).

The `.blend` keeps the Content path in the custom property `oxide_asset` of the object or collection sent, so the next send overwrites the same file: the asset keeps its GUID.

Without an editor (no answer on the port), the add-on writes into the `Content` of the project folder set in its preferences (`[content] dir` of the `.oxideprj`), and the editor imports it when the project opens.

## Displacement

glTF has no displacement. The engine reads it from the material extension **`OXIDE_materials_displacement`** (import side: `oxide_import::displacement`; what the game makes of it: `docs/material-graph.md`, "Displacement"). The add-on writes it into the staged `.gltf`, next to `materials.repair`; list it in `extensionsUsed`, not in `extensionsRequired` (other glTF readers just ignore it).

```json
"materials": [{
  "name": "Bricks",
  "pbrMetallicRoughness": { "baseColorTexture": { "index": 0 } },
  "extensions": {
    "OXIDE_materials_displacement": {
      "heightTexture": { "index": 3 },
      "scale": 0.04,
      "midlevel": 0.5,
      "method": "displacement",
      "tessellationEdge": 0.01
    }
  }
}]
```

| Field | Type, default | From Blender |
|---|---|---|
| `heightTexture` | glTF `textureInfo`, required | The Image Texture feeding the Height of the Displacement node on Material Output › Displacement. Height in the **red** channel (a grayscale image), read linear (the import gives it the Linear role). The image must be a file next to the `.gltf` (the add-on exports `.gltf` + images): a GLB or a `data:` URI is ignored with a warning. `texCoord` other than 0 and `KHR_texture_transform` are not read. |
| `scale` | number, metres, 0.1 | Displacement node Scale × the object's scale (Blender displaces in object space): how far a height of 1 moves the surface along the normal. Negative digs in. |
| `midlevel` | number 0..1, 0.5 | Displacement node Midlevel: the height that stays on the mesh. |
| `method` | `"displacement"` \| `"bump"` \| `"both"`, `"displacement"` | Material › Settings › Surface › Displacement: *Displacement Only* → `"displacement"`, *Bump Only* → `"bump"` (only the normal bends, strength = `scale`, no vertex moves), *Displacement and Bump* → `"both"` (the engine's displaced normal already carries the fine detail, so it is the same as `"displacement"`). |
| `tessellationEdge` | number, metres of the mesh, 0 | The density the engine adds so the vertices have room to move: where the objects with this material have a **Subdivision Surface** modifier, the add-on exports the cage (modifier off for the export) and writes the cage's mean edge length × the object's scale ÷ 2^(render levels). The engine cuts edges in half, it does not smooth like Catmull-Clark: a cage that relies on the smoothing for its shape should be exported with the modifier applied and `tessellationEdge` 0. 0 uses the exported mesh as it is (as in Blender, a coarse mesh then barely moves). With several objects, the smallest edge. |

The import turns the material into a material graph with the same PBR plus the displacement, gives it to the meshes of that slot (unless the level chose another material for the slot) and, with Virtual Geometry, subdivides those primitives at `tessellationEdge`. A material without the extension imports as before.

## Lights

The add-on exports point, spot and sun lights (`export_lights`) as `KHR_lights_punctual`, with the exporter's standard conversion (`export_import_convert_lighting_mode = "SPEC"`): watts become candela for point and spot lights (W × 683 / 4π) and lux for a sun (W/m² × 683). Bevy reads glTF candela as lumens × 4π and lux as they are, so a light keeps its photometric value. Area lights have no glTF equivalent: they are left out and the send says so.

glTF has no shadows, so the add-on writes them into the `extras` of each light definition:

```json
"KHR_lights_punctual": { "lights": [
  { "name": "Bulb", "type": "point", "intensity": 54351.4, "extras": { "oxide": { "shadows": true, "radius": 0.2 } } }
] }
```

| Field | From Blender | In the engine |
|---|---|---|
| `shadows` | the light's Shadow checkbox (`use_shadow`) | `shadow_maps_enabled` of the `PointLight`, `SpotLight` or `DirectionalLight` |
| `radius` | Radius (`shadow_soft_size`), point and spot only | `radius`: softer shadows and highlights |

Bevy copies the light's `extras` onto the light entity as `GltfExtras`; `oxide_runtime::gltf_lights` applies them when the light is spawned. Without the `extras` (a glTF from elsewhere) glTF lights keep Bevy's default, shadows off. The import keeps the `extras` (the point-light merge of big scenes drops them: merged lights have no shadows).

## Axes

The add-on writes standard glTF (Y up) and converts nothing: the engine's import does ([axes.md](axes.md)). Blender (Z up, right-handed, front along −Y) ends up as: Blender −Y → engine +X (forward), Blender −X → engine +Y (right), Z → Z. The placement in the level uses the same mapping, `(-y, -x, z)` of the Blender point (`export.engine_position`).

With *Export at Origin* (selection only), the roots of the export are moved so that the active object's origin is at the world origin during the export, then put back.

## Collision and levels of detail

They travel by name, as in Unreal: an object called `UCX_Crate_01` is a convex collision shape of what is sent with it (`UBX_` a box, `USP_` a sphere, `UCP_` a capsule), `Crate_LOD0`, `Crate_LOD1`… are its levels of detail. The add-on does nothing special: select them together with the model (or send their collection) and the engine's import reads the names ([physics.md](physics.md#collision-of-imported-models), [asset-pipeline.md](asset-pipeline.md)). Without collision objects the model gets an automatic one. A new send keeps the import settings chosen in the editor.

## Installing

| Way | Who does it |
|---|---|
| Editor command *Install Blender Add-on…*, control API `blender.install` | `oxide_devloop::blender`: finds Blender (Program Files, the `.blend` association, `PATH`), zips `tools/blender/oxide_link` and runs Blender in the background: `--command extension install-file -r user_default --enable` for 4.2+, `preferences.addon_install` + `addon_enable` + `save_userpref` for older versions |
| `oxide blender list` / `install` / `zip` | the same, from the CLI, without the editor |
| By hand | the zip from `https://download.oxideengine.com/blender/oxide_link.zip`, *Install from Disk* (4.2+) or *Add-ons › Install* (older) |

The installed engine has the add-on in `Engine\tools\blender\` (`tools/release/stage.ps1` archives the submodule, which `git archive` skips).

## Releases

In the add-on repository: bump the version, tag `v<version>`, push the tag. On the docs page (`web-docs/content/3.content/5.blender.md`), add the version's entry to the changelog at the end and change the version in the download button and its `?v=` (the zip keeps one name and is cached for hours, so a new `?v=` is what makes browsers and the CDN fetch the new one). Its CI (`.gitlab-ci.yml`) builds `oxide_link-<version>.zip` with `build.py`, uploads it as a generic package, creates the GitLab release and puts the zip on the download server (Cloudflare R2, `https://download.oxideengine.com/blender/`) under its own name and as `oxide_link.zip`, with `release.json`, which the download section of oxideengine.com reads. It keeps the latest three versioned zips. The add-on project needs the CI/CD variables `R2_ACCESS_KEY_ID` and `R2_SECRET_ACCESS_KEY`.

## Testing

```powershell
cd tools\blender
& "C:\Program Files\Blender Foundation\Blender 5.1\blender.exe" --background --factory-startup --python tests/send_test.py -- A:\<your folder>
```

The test makes a project in that folder and sends models without the editor: files written, the place in the engine's axes, no duplicates at the second send, collections with hidden objects, selection put back. With `--port <n>` it sends to an editor started on that port (`oxide editor launch --port <n> --project …`) and checks that the editor imported the asset. Install tests use `BLENDER_USER_RESOURCES` pointing to a scratch folder, never the user's Blender profile.
