# Project and asset pipeline

Status: decisions of Phase 2. The prototype implements points 1–6 and the archive of point 7 (without per-entry compression); points 8–9 are the plan.

## 1. Project

```text
MyGame/
  <Name>.oxideprj   configuration (TOML), in git; double-click opens it in the editor
  Content/          sources + .oxassets (GUIDs and settings), in git
  Source/           Rust crate of the game (Phase 3)
  .oxide/           local cache, never in git
    index.db        asset index (SQLite, regenerable)
    imported/       processed blobs + manifest.json
    logs/           Output Log of the last editor sessions, not a cache: never cleared with it
    state.toml      what the editor reopens on this machine: last level, last game build
  Build/            output of `oxide package`
```

```toml
[project]
name = "Sponza"
format = 1                    # version of the project file format
show_readme_on_open = true    # the editor shows README.md when the project opens

[content]
dir = "Content"

[import]
max_texture_size = 2048       # sources stay at full resolution

[package]
roots = ["main_sponza/NewSponza_Main_glTF_003.gltf"]
output = "Build"

[game]
start_level = "levels/main.scn.ron"   # the level the game starts with outside the editor
```

TOML because it is Cargo's format: whoever writes gameplay in Rust already knows it. The file has the name of the project and the extension `.oxideprj`. With a double-click, Windows opens it in the editor (`oxide_editor.exe --project "<file>"`) and shows it with the project icon (`docs/brand/gen_project_icon.py`). The editor registers itself for the user (`HKCU\Software\Classes`) on first start, if no other editor is registered. Editor Preferences → Startup → *Project files* says which editor opens them and can take its place (`crates/oxide_editor/src/file_association.rs`). Windows 11 does not let a program make the final choice for a file type: on the first double-click on an `.oxideprj` it shows the app choice, and you just pick **OxideEngine Editor** with **Always** (the name and icon come from `HKCU\Software\Classes\Applications\oxide_editor.exe`). `oxide new` also creates the `.gitignore` for `.oxide/` and `Build/`.

## 2. Asset identity, metadata and the index

Decided on 2026-12-08, replacing the per-file `.oxmeta` sidecars. Two layers:
the **truth** is text in git, everything **derived** is a local database.

**Registry: `Content/.oxassets`, in git.** One file for the whole project,
JSON Lines, one asset per line, sorted by path:

```text
{"path":"levels/club.scn.ron","guid":"57df0494-909b-4903-bc14-7a42c98e9da0"}
{"path":"textures/wood_n.png","guid":"…","texture":{"role":"normal","max_size":1024}}
{"path":"props/rock.glb","guid":"…","gltf":{"virtual_geometry":true}}
```

- Every asset of `Content` has a line: its GUID and only the import settings
  chosen by hand. No file next to each asset.
- The repository marks it `merge=union` (`.gitattributes`): two branches or
  worktrees that add assets merge without conflicts. Loading tolerates what
  a union merge can leave (the same path twice: the first line wins; the same
  GUID on two paths: the second gets a new one), and the next scan writes the
  file back clean. The file is written only when its text changes.
- Rename, move and duplicate in the editor update the registry: the asset
  keeps its GUID and settings (a duplicate gets a new GUID and the same
  settings). A deleted asset leaves the registry at the next scan.
- Moved outside the editor (Explorer, git): the scan finds a registry line
  whose file is gone and a new file with the **same BLAKE3 hash**, and gives
  the new path the old GUID. The editor then rewrites the quoted paths in the
  text assets that named the old path (levels, materials, scripts, UI…), as a
  rename in the editor does. A glTF's internal URIs are paths of the source
  format: a texture moved away from its glTF is reported as missing.
- Why not the GUID inside each file: Bevy scenes (`.scn.ron`) and the source
  formats (PNG, WAV, glTF) cannot hold it, and one uniform file is simpler
  than a header per format.

**Index: `.oxide/index.db`, never in git.** A SQLite database (bundled, with
FTS5), behind the `index` feature of `oxide_project`: the editor, the CLI,
import and packaging have it; the game never links it.

- `assets`: GUID, path, kind, size, date, BLAKE3 hash and the resolved
  record; `dependencies` (asset → target, indexed both ways).
- `search`: an FTS5 table (`unicode61`, no diacritics) with name, path and
  body. The body is the whole text of the engine's text formats (levels,
  materials, effects, UI, themes, string tables, animation graphs, mixers,
  terrains, Tarsia scripts, shaders) up to 2 MiB, the clip names of a glTF,
  nothing for binary files. Only assets whose hash changed are read again.
- It is a cache: deleting it costs one hash of the content. A file with
  another layout (`PRAGMA user_version`) is rebuilt, never migrated.
- Search (`AssetDatabase::search`): every word of the query must match as a
  word prefix (`cam` finds `CameraShake` and `camera_rig`), ranked by BM25
  with the name weighing more than the path and the body; each hit carries
  the snippet and the byte ranges of the matching words. Query text is
  always quoted, never FTS syntax.
- In the editor: **Find in Project** (Window menu, Ctrl+Shift+F, or the
  button next to the Content Browser search). Click selects the asset in the
  Content Browser, double click opens it. Control API: `content.find`
  (`{ "text", "kinds"?, "limit"?, "show"? }`).

Things that belong to one user (favourites, recent assets, saved filters)
go in the user's settings, never in the registry.

## 3. Import pipeline

```text
Content/ (source)  ──scan──▶  index.db (GUID, hash, dependencies, search)
                   ──import─▶ .oxide/imported/<key>.<ext> + manifest.json
```

| Source | Processed |
|---|---|
| glTF + `.bin` | glTF with image URIs rewritten to `.ktx2`, lights with intensity 0 removed, `range` computed for lights that lack it; `.bin` identical |
| GLB | turned to the engine's axes; quantized meshes (`KHR_mesh_quantization`, gltfpack) are written back as float, which the game's loader requires; the images inside become KTX2 with BCn and mips (BC7, BC5 for normal maps), by what the materials use them for, like those in their own files; one that cannot be read stays as it is, with a warning; with `virtual_geometry` Facet converts the converted GLB, reading its binary chunk |
| `.oxanim` | copied as it is; depends on the glTFs it names (see [animation.md](animation.md)) |
| PNG / JPEG | KTX2, BC7 (color/data) or BC5 (normal), full mips, zstd supercompression. What the file holds counts, not its extension (`oxide_import::picture`): a WebP called `.jpg` comes in as well |
| WebP, BMP, GIF, TIFF, TGA | converted to a `.png` with the same name when imported from outside, as an FBX becomes a `.glb`; left as they are next to a `.gltf`, which calls its images by name |
| HDR / EXR | copied (BC6H and cubemap: to do) |
| FBX | converted to a `.glb` with the same name (or one per object, with `split`) when it is imported from outside (Content Browser drop, Import button, `content.import`), by `oxide_import::fbx` (ufbx): node hierarchy, meshes, materials with base color, normal, roughness and metallic maps (embedded or next to the file, PNG/JPEG; roughness and metallic, or glossiness, are packed into the green and blue channels of one PNG as glTF wants; Blender's PBR properties are read), skins (four bones per vertex, inverse bind matrices from the clusters) and every animation stack, baked into linear keys and named after the action (`Armature|Walk` → `Walk`). Blend shapes become morph targets with their names, default weights and animation. Emissive colour, strength and map; opacity (value or map) goes into the alpha of the base colour, as a cut-out if it is nearly all or nothing, else blended; the occlusion map (the material's own, or the one in the ambient colour slot) into the red channel of the packed PNG. Tangents when the file has them, LOD groups with their distances. Not converted: the second UV set and vertex colours. |
| USD | not supported: convert it to glTF outside the engine (Blender) |

A file that cannot be read (a download that left a web page called `bird.jpg`, a picture still being written) does not stop the import: the others come in, the report says what the file really is (`ImportReport::file_errors`), and the level keeps what the last import made of it. Packaging stops on these files.

From Blender, the **OxideEngine Link** add-on writes a glTF with separate files straight into `Content/` and updates the same asset at each send: see [blender.md](blender.md).

- The **cache key** is the hash of (source hash, effective settings, importer version). Renaming a source rebuilds nothing. Changing a setting redoes only the assets it touches. Changing `TEXTURE_PIPELINE_VERSION` redoes the textures. The blob of a glTF is addressed by the JSON produced, so it needs no version.
- **Lights without `range`**: glTF allows it and Bevy uses 20 m. The import writes the distance at which illuminance falls below 0.1 lux (`√(I/0.1)` with I in candelas), so the clustering can discard them.
- **Point light budget** (`[import] max_point_lights`, default 256 per glTF): above the budget, the import merges them into a grid (a 0.5 m cell that doubles until it fits the budget). Each cell becomes one light at the weighted centroid, with summed intensity and average color. Nodes left empty drop out of the hierarchy, so they do not become entities.
- The **role of a texture** is inferred from the glTF materials and material graphs that use it (base color → sRGB, alpha if the material is MASK/BLEND; normal → BC5; metallic-roughness/occlusion → linear; in a graph, a sample that reaches only data pins of Material Output — metallic, roughness, specular, ambient occlusion, opacity — is linear, one that reaches Normal is BC5). The asset registry can force it.
- A texture that nothing uses yet is processed too, with the role its name suggests (`oxide_import::import::role_from_name`: `_BaseColor`/`_Albedo` color, `_Normal`/`_nrm` normal, `_ORM`/`_Roughness`/`_AO` linear): a material graph being edited can show it before it is saved. The game retries a texture it could not load once the file exists.
- **Pivot** (`gltf.pivot`: `file`, `center`, `bottom_center`, and `gltf.pivot_offset`, metres in the model's axes): after the conversion to the engine's axes a `Pivot` root node carries the scene so the chosen point is the origin (`oxide_import::objects::apply_pivot`). The bounds come from the `min`/`max` of the POSITION accessors through the node transforms. Edit Pivot in the editor (`session/pivot.rs`) writes `pivot_offset` and moves the instances of the open level by the same amount in their own axes.
- **Edit Pivot** (Details › Pivot on a model placed in the level, or `model.edit_pivot`): a *Pivot* marker appears on the model's origin and is moved with the gizmo; **Apply** makes it the pivot. While editing, the bar in Details has:
  - **Center**, **Bottom Center**, **Top Center**: the marker jumps to that point of the model's box (the box of its meshes, in the model's own axes: `oxide.entity.bounds`);
  - one row per axis, **X** Back / Center / Front, **Y** Left / Center / Right, **Z** Bottom / Center / Top: the marker moves along that axis only, the others stay. The centre of a face is Center plus one click (Front), a corner is one click per axis;
  - **Snap to Vertex (hold V)**: while dragging the marker with the gizmo, holding V makes it jump to the mesh vertex nearest to the cursor (24 px), of this model or of any other; a yellow square marks it. On an arrow only that axis takes the vertex's coordinate, on a square only those two, from the centre all three. It works for any entity moved with the gizmo, not only the marker; the dragged entities are left out. Meshes drawn by Facet give the vertices of their fallback mesh (a simplified cut, so the snap lands near the real vertex). The search lives in the game (`oxide_remote::editor::vertex_snap`, also `oxide.pick.vertex`).
  - From the control API: `model.edit_pivot { "preset": "bottom_center" }` (words center, bottom, top, back, front, left, right; axes not named are at the centre), `{ "axis": "z", "side": "min" }`, `{ "snap_vertex": [x, y], "axes": "z" }` (viewport pixels, world axes).
- **Options of a model** (`GltfSettings`, the same for glTF, GLB and FBX; in the Import dialog, in Import Settings, and as keys of `content.import` and `content.settings`). They are applied when the model is processed, not when it is copied, so they can change at any time and a reimport of the file keeps them:

  | key | what it does |
  |---|---|
  | `scale` | multiplies the size; baked in the vertices, bones, animations and collision, so the instance stays at scale 1 |
  | `axes` | `y_up`, `z_up`: which axis of the file is up, for files that declare a wrong one |
  | `turn` | 0, 90, 180, 270: turns the model around the vertical, clockwise from above |
  | `split` | one model per object (only when it comes in) |
  | `animations` | `false` leaves them out |
  | `materials` | `false` keeps the names of the slots without colours and textures |
  | `normals` | `file`, `compute`: smooth again, keeping hard the edges sharper than `smoothing_angle` (60°) |
  | `tangents` | `file`, `compute`: again from the texture coordinates |
  | `collision`, `max_hulls` | see [physics.md](physics.md#collision-of-imported-models) |

  Models with assemblies (section 9) ignore `axes` and `turn`.
- **Levels of detail made by hand** (`oxide_import::lods`): nodes called `Crate_LOD0`, `Crate_LOD1`… (a plain `Crate` next to `Crate_LOD1` is the first level), or the LOD group of an FBX with its distances. The nodes keep the distances they are shown at in their extras, and the game (`oxide_runtime::lods`) makes them `VisibilityRange`s with a short cross-fade. Without distances in the file the levels start at 0, 15, 40 and 100 times the radius of the object; they grow with the scale of the instance. **With Virtual Geometry only the first level is kept**: Facet makes its own levels, continuous and per cluster, from the most detailed one. Splitting a model keeps the levels and the `UCX_…` shapes with their object.
- **Import dialog** (`crates/oxide_editor/src/import_dialog.rs`): a drop from Explorer or the Import button opens it when a model or a texture is among the files. One file: its settings (pivot, split, virtual geometry and the foliage switches, the options above; role and max size). Several: Import with Defaults, or Advanced, a table with a row per file and a column per setting, plus an "All files" row. The settings (`import_files::ItemSettings`) go into the registry with `AssetRegistry::preset` before the first import, after any import already running. `content.import` takes the same settings (at the top level for every file, or per file as `{ "path", … }`), `dialog=true` opens the dialog and `content.import_dialog` drives it.
- **One model per object** (`oxide_import::objects::split_glb`, `content.split`, `content.import split=true`): the objects are the top nodes of the scene below the nodes that only hold others; a skinned mesh stays with the object of its bones. Each part keeps only the nodes, meshes, materials, textures, images, skins, animation tracks and buffer data it uses, and has its origin at the object's origin (rotation and scale kept).
- The **logical path** of the processed asset is that of the source (textures change their extension to `.ktx2`). The game loads `main_sponza/NewSponza_Main_glTF_003.gltf#Scene0`, and the manifest says in which blob it is.
- The import runs in parallel (rayon) inside `oxide_import`, which does not link Bevy. Both the CLI and the editor use it.

## 4. Relationship with Bevy 0.20's AssetProcessor

**We do not use Bevy's `AssetProcessor` as the engine of the pipeline. We use its parts.**

Why not:
1. The `AssetProcessor` runs inside a Bevy `App`. The editor and the CLI do not link Bevy.
2. Identity by path: renaming a file makes it be processed again and breaks references. We have the GUID.
3. It processes each PNG on its own. Only the glTF loader knows that a PNG is a normal map, at load time (`is_srgb` passed through `load_builder().with_settings`). With the `AssetProcessor`, normal maps would be compressed as sRGB, unless you write a `.meta` RON by hand for each image.
4. The output keeps `foo.png` with a KTX2 inside and a `.meta` that redirects to it. Packaging would still need an index of its own.

What we reuse:
- **Loaders**: Bevy's glTF and KTX2+zstd loaders read our processed files without any code of ours (Bevy's `3d` feature: `ktx2` and `zstd_rust` are already included).
- **`AssetSource`/`AssetReader`**: `oxide_runtime::assets::ProjectAssetsPlugin` registers a reader that resolves logical paths with the manifest. The same reader will read the package.
- **`ctt`**: it is the compressor of Bevy 0.20's `CompressedImageSaver`, at the same version (0.5), with the same choices (BC7/BC5, Lanczos3 mips and Triangle for normals, KTX2 zstd).
- **Meshlets**: `MeshletMesh::from_mesh` and the `.meshlet_mesh` format of `bevy_pbr` (see point 9).

If an import step needs Bevy, a worker process that links the runtime runs it (`oxide_runtime`, binary `oxide_worker`): JSON jobs on stdin, results on stdout. The rule that the editor and the CLI do not link Bevy still holds.

## 5. Texture compression

- Windows desktop: **BC7** for color and data (sRGB for color), **BC5** for normals (Z rebuilt in the shader: `StandardMaterial` turns on `TWO_COMPONENT_NORMAL_MAP` by itself with a 2-channel format), **BC6H** for HDR (to do). No Basis/UASTC: it is needed only where GPU formats vary, and we are Windows only.
- **KTX2 container with zstd**, full mips generated at import. Bevy's KTX2 loader loads it directly; no transcoding at runtime.
- A processed glTF names its textures `….stream.ktx2`: the same file, which may load with its small mips alone ([texture streaming](rendering.md#texture-streaming)). Each mip is compressed on its own and the small ones come first, so they are read without the large ones.
- A **virtual texture** (`virtual_texture` in the settings of the texture, or by its size: `[import] virtual_texture_size`, 8192) is cut into tiles right after it is compressed: the `.ktx2` keeps the levels up to 512 texels, the `.vt` next to it has the tiles, each zstd on its own and read alone, also from the `.oxpak` ([virtual-textures.md](virtual-textures.md#streaming-virtual-textures)). UDIM sets (`name.1001.png`…) become one texture.
- `max_texture_size` in the project and `max_size` per texture. For Sponza at 2048: 80 4K textures go from ~1.7 GB of VRAM (4K BC7 with mips) to ~0.45 GB.
- ctt quality `basic` by default; `oxide import --quality slow` for final builds.

## 6. Dependency graph

In the database each record has `dependencies: [GUID]`, resolved at scan time. For glTFs: external buffers and images. For state machines: the glTFs they name. For levels, terrains, materials, effects and UI documents: the assets they name between quotes. From this:
- **Packaging**: `closure(roots)` = the roots in `[package] roots` plus everything they depend on. In Sponza the main glTF brings 73 assets with it; the 67 unused textures stay out.
- **Hot reload**: `dependents(guid)` says which processed assets to redo when a source changes (a PNG changes → only its KTX2 is redone; the role changes in the glTF → the textures involved are redone). The new manifest lists the logical paths that changed, and the game calls `AssetServer::reload` on them.
- Missing references: they stay in the record (`missing`) and the import reports them.

### Reference Viewer

The graph is shown in the editor, in the Reference Viewer (`crates/oxide_editor/src/references.rs` for the index, `panels/reference_viewer.rs` for the panel):

![Reference Viewer on a material: on the left what uses it, on the right the textures it uses](asset-pipeline/reference-viewer.png)

- **Opens** from the Content Browser (right-click an asset, *Show References*), from the Outliner (right-click an entity, *Show References*: its assets), from *Edit → Show References* (Alt+Shift+R: the asset selected in the Content Browser, otherwise the selected entity) and from *Window → Reference Viewer*.
- **Direction**: the chosen node is in the center. On the left is what uses it, on the right what it uses. Arrows always go from the user to the used. *Referencers* and *Dependencies* say how many steps to show per side. Beyond 40 nodes per column the others are counted ("+N more").
- **Nodes**: besides assets there are the entities of the open level (asked from the game with `oxide.level.assets`: models, materials, effects and the script of a `TarsiaScript`), the game code (the `.rs` files that name the asset between quotes, also in `include_str!("../Content/…")`) and the project settings (the start level). *Level* and *Code* hide them. Among assets, the `use` statements of Tarsia scripts count too.
- **Mouse**: click selects and highlights the node's arrows. Double-click brings it to the center (Back and Forward in the bar). Right-click: *Show References*, *Open*, *Show in Content Browser*, *Select in Outliner*. Dragging pans the view, the wheel zooms.
- The index is computed in the background on open, when the database changes, and with the refresh button.
- **Control API** (version 26): `references.show { path | entity, referencers?, dependencies?, level?, code? }` and `references.state` (nodes with column and row, arrows, whether it is still searching).

## 7. Shipped game package (Phase 4)

**A single archive `<game>.oxpak` next to the executable.** Extra archives only for patches and DLC, mounted in order: the last one wins.

```text
header   magic "OXPK", version, offset and size of the TOC
blob...  each aligned to 4 KiB
TOC      manifest: logical path → (offset, size, compression, hash)
```

- Direct access: the file is memory-mapped, the TOC is at the end and is read at startup. 4 KiB alignment is for unbuffered reads and, later, DirectStorage.
- Per-entry compression: KTX2 is already zstd and is stored as it is. glTF and `.bin` go in **256 KiB zstd frames** with a frame table, so a partial read (meshlet streaming) decompresses only the frames it needs.
- The TOC is the same `Manifest` as today, with `blob` replaced by a range: the runtime reader changes backend, not interface.
- The archive is separate from the executable (not appended to the `.exe`): you sign the executable once and patch the data alone.

**Implemented.**
- Format: `oxide_project::pack` (`write_pack`, `PackReader`), used both by the writer and by the runtime. The TOC is JSON. Entries are stored without extra compression (KTX2 files are already zstd; the zstd frames for glTF and `.bin` come with streaming).
- Crate split: `oxide_import` produces processed assets and the manifest; `oxide_build` (Phase 4) builds the game and asks for assets from the `AssetPackager` trait. `oxide_import::OxpakPackager` implements it, so `oxide_build` does not know the database:
  1. finds the project by walking up from the game folder (`Source/<game>/`) to the `.oxideprj` file;
  2. scans and imports, so the manifest is up to date;
  3. takes `AssetDatabase::closure` of the roots of `[package] roots`, plus the start level, and keeps the manifest entries whose `source` is in the closure;
  4. writes `<executable>.oxpak` in the distribution folder, with the start level and the project's console variables (`[cvars]`) in the TOC.
- **Start level** (`[game] start_level`): a game running on its own (shipped, or launched outside the editor) loads it in `PostStartup`, in place of what its code created in `Startup`, as happens when you open it in the editor. Inside the editor, the editor opens levels. The first level saved in Content becomes the start level. You change it from the Content Browser (right-click a level, **Set as Start Level**) or with `project.start_level`. The tile of the start level has a start mark. Renaming or deleting it updates the project file. Without a start level, packaging reports it. When the project opens, with no recent level, the editor opens the start level.
- Runtime: `ProjectAssetsPlugin::from_env` uses, in order, `--oxide-pack <file>`, `--oxide-project`, `OXIDE_PROJECT`, then `<executable>.oxpak` next to the exe. So the shipped game needs no arguments.
- **Large worlds.** The tiles of a [large world](large-worlds.md#a-packaged-game) do not go in the archive: each level becomes one file with its cells (`levels/city.oxworld`), in the order in which somebody who walks meets them, read a cell at a time with `PackReader::read_range`. The cells that did not change since the last package are taken from it.
- **Distance fields** of the models, which Patina otherwise makes the first time a model is seen, are made with the package: `oxide/patina.oxfields`, one file with a field for each piece of a mesh and each scale, compressed one by one (to a fourteenth) and read when a model is seen. Those of the last package and of this computer are used again.
- CLI: `oxide pack` writes only the archive in `Build/`; `oxide package` does the full Phase 4 packaging with this packager.
- Editor: **File › Package Project…** shows the step and, when it has one to say, the time left (`crates/oxide_editor/src/packaging/estimate.rs`).
  - Crates are not counted alike: nine in ten are compiled in a tenth of the time, and the last one, the program, takes more than half of it, because there the whole game and the engine are optimized together. The work is measured on a package that was timed: the start of certain crates (`bevy_render`, `oxide_render`, `oxide_runtime`…) says how far the build is, and how long it took to get there how fast the computer is.
  - The last package of the same project and configuration (`.oxide/package-times.json`) gives the whole time, the time of the program and that of the steps after it. It counts most at the start, and how this one is going more and more: with the build already cached the estimate goes straight to the time of the program.
  - Without an earlier package nothing is said in the first minute or so, until something was measured. If only the game had to be compiled there is nothing to measure: the last step is then called by its name, **Optimizing the whole game…**, with the minutes it has been going on in the place of those left. The same when a step lasts longer than thought.
  - The bar follows the work, and goes on with the time inside the long step too.

Sponza with only the main hall and curtains as roots: 84 entries, 549 MiB, written in 1.2 s; 70 assets excluded (candles and unused textures). Loading from the archive ≈ 1.0 s, the same as the folder of processed assets. The game `games/sponza` has all three variants as roots.

## 8. The editor and the database

The editor is project-based. At startup it shows the **Project Browser**: recent projects (saved in the preferences), **Open Project…** (you pick an `.oxideprj` or its folder) and **New Project** (the same as `oxide new`: the template's cards with their preview, Blank selected, then name, location and Create Project; the game crate plus `<Name>.oxideprj` and `Content/` with the template's level, see [gameplay.md](gameplay.md)). With `--project <folder>` the window is skipped. The CLI and agents use `oxide editor launch --project <folder>` or the methods `project.open`, `project.templates`, `project.browser` and `project.new`.

Once a project is open, the editor builds the game crate with `oxide_devloop` (cargo with diagnostics in the Output Log) and launches it with `OXIDE_PROJECT=<folder>`. The crate is the one named in `[game] dir`, or the project root if it has a `Cargo.toml`, or the only crate in `Source/`. `OxidePlugins` sees `OXIDE_PROJECT` (or `--oxide-project`, `--oxide-pack`, the archive next to the executable) and adds `ProjectAssetsPlugin` by itself. A game that loads from `assets/` and receives no project stays as it was. **Build › Compile** rebuilds: the open level stays usable and moves to the new code only if the build succeeds, with the scene as it was. **Build › Reload Level** restarts without rebuilding.

The editor links `oxide_project` and `oxide_import` (neither depends on Bevy) and asks the game nothing to know which assets exist:

- **Scan and import** run on a worker thread when the project opens, from **⟳ Import**, from **File › Import All Assets**, and on every change in `Content/`. A watcher (`notify`) waits for 400 ms of calm before starting. Requests that arrive during an import are queued into one.
- **Content Browser** (dockable panel, under the viewport):
  - the folder tree of `Content` and the assets, as thumbnails or as a list;
  - a search that, with some text, also looks in subfolders;
  - a filter by kind;
  - the thumbnail size: the slider at the bottom right, or Ctrl+mouse wheel over the assets, in steps from 48 to 224 px; below the smallest tiles comes the list view (name, type, folder in search results, size on disk). The size is a preference (`content_thumbnail_size`), and `content.view` reads and sets it.
- **Thumbnails** (Content Browser, asset picker and tooltips): 256 px PNGs in `.oxide/thumbnails/`, made without stopping the UI and kept from one session to the next:
  - textures: 2 to 4 editor worker threads; the name is the source's hash (with the size), so a changed source gets a new one and GPUI's image cache never shows the old one;
  - materials, instances, effects and glTFs are drawn by the game (`oxide.thumbnail.render`, see below). The name is the hash of the asset, its import settings and everything it uses (textures, functions, the parent material), so changing a texture redoes the thumbnails of the materials that use it;
  - effects also have a two-second animation (24 frames in `<thumbnail>.png.frames/`): it plays when the mouse is over the tile, in the Content Browser and in the picker, and stops when it leaves;
  - material functions, buffers, sounds and documents have an icon per type;
  - without a connected game, the thumbnails drawn by the game wait, and arrive as soon as the game is ready.
- **Thumbnail studio** (`oxide_runtime::thumbnails`): the editor sends a queue of jobs (key, type, asset, file to write) and repeats it at intervals until they are done. The game does six at a time, each in a studio of its own (its own render layer, far from the scene, torn down when the job ends). The two lights are a single pair for all studios, because Bevy lights with ten directional lights at most. Models enter without the lights they carry, because Bevy counts every point light in the clustering of the level view, whatever its render layer. The game writes the PNGs on a separate thread, only in the `thumbnails` folder:
  - **material**: a sphere with the material, the light and the environment map of the Materia Editor preview. A material with errors shows the error material;
  - **glTF**: the first scene, framed whole from three quarters (parts in Facet too);
  - **effect**: its own clock, stopped until textures and shaders are ready, then the effect at steady state (a continuous effect starts already full, a burst from the start), then 24 frames at 1/12 of a second. The still thumbnail is the fullest frame;
  - rendering is at double resolution and then reduced (soft edges without MSAA). An image is taken when there is something beyond the background and it equals the previous one (shaders, textures and geometry have arrived), or after eight attempts. A job that does not finish in 40 seconds fails and is not requested again until the asset changes.
- **glTF viewer**: the document of a glTF without animations (double-click in the Content Browser) shows the model alone, rendered by the game in a studio of its own (`oxide.model.preview`, image in shared memory like the effect preview). Dragging with the left button orbits around the model. Dragging with the right button, the middle button or Shift pans it. The wheel moves closer. A double-click or **Reset View** goes back to the full view. **Floor** shows the floor under the model, with shadows; **Collision** the shapes it collides with. At the bottom: size in meters, meshes, triangles and materials. After a reimport the model reloads. glTFs with animations open in the animation editor, which has its own preview.
- **Tested live** (copy of MaterialTest, editor driven by the control API): thumbnails of four materials and instances (crystal, foliage with the mask, lava, blue lava), of the three effects (24 frames, all different from each other) and of the two glTFs; the glTF document with model, floor, shadow and numbers; the material instance with the preview and the parent's thumbnail in the picker. **Not tested**: the animation on mouse hover and the open picker (the control API does not move the mouse).
- **Import Settings** (dockable panel, next to Details) shows the settings of the selected asset:
  - for a texture: role (Auto, that is, the one inferred from materials, then Color/BC7 sRGB, Color+Alpha, Normal/BC5, Linear/BC7) and maximum side;
  - for a glTF: pivot, size, axes, normals and the other options of a model, its collision with the list of the shapes, merging of point lights (yes/no) and their budget, with the result of the last import;
  - for the project (`[import]` of the project file): BCn quality, maximum side, light budget.

  The asset's settings go in its row of `Content/.oxassets` (`texture`, `gltf`). Every change reimports, and **Reimport** redoes the processed files of that asset even if the cache is valid (it deletes its blobs before the import).
- **Hot reload**: after each import, the editor compares the manifest with the previous one (`oxide_import::import::changed_paths`). If a processed file changed, it sends the game `oxide.asset.reload` with the logical paths. The game rereads `manifest.json`, calls `AssetServer::reload` for those it had loaded, and Bevy regenerates the instances of the changed scenes. The Output Log notes the file changed on disk, the import and the reloaded assets.
- **Assets in the scene**: a glTF dragged from the Content Browser into the viewport becomes an entity with `AssetInstance { path }`, a data-only component like `Shape` (`oxide.asset.spawn`):
  - the instance goes where the ray from the editor camera hits the scene, or on the plane at height 0;
  - a system adds the `WorldAssetRoot` of the first scene of the glTF to it;
  - the nodes created by the scene are marked `AssetPart`: the Outliner does not show them, scenes do not save them, and a click on one of them selects the instance;
  - because of this, the instance is saved in scenes, copied, duplicated, comes back with Stop after Play, and is undone like any other entity (the spawn records a `Spawned` with the serialized group).

The game is never the owner of the database: it only reads the manifest. The CLI exposes the same database with `oxide assets --json` and `oxide deps <path>`, the editor control API with `content.list`, `content.search`, `content.find`, `content.info`, `content.settings`, `content.import`, `content.reimport` and `content.spawn`.

## 9. Virtualized geometry (Facet)

**One import step per glTF**, turned on in the asset registry with `"gltf":{"virtual_geometry":true}` (Import Settings or `content.settings`). No Bevy worker is needed: the builder (`oxide_render::facet::core`) does not depend on Bevy and runs inside `oxide_import`.

1. The triangle primitives are read from the glTF and its `.bin` files: `POSITION`, `NORMAL`, `TEXCOORD_0`, `COLOR_0` and indices. Without normals, smooth ones are computed. Primitives with `BLEND` materials stay normal meshes, unless `[gltf] alpha_blend_as_mask = true` (bought foliage, cut out but marked `BLEND`): then they enter as alpha mask. `ignore_vertex_colors = true` discards `COLOR_0` (the same foliage uses it for shader data).
2. For each primitive, the cluster DAG, the hierarchy and the pages are built, on a single position grid per project (`[import] facet_position_precision`), so adjacent meshes have no cracks.
3. Two blobs come out, addressed by (source, buffer, precision, pipeline version):
   - `<glTF>.facet`: hierarchy, tables and root pages, loaded by the `AssetServer`;
   - `<glTF>.facet_pages`: streaming pages.
4. The runtime knows from the manifest which glTFs have Facet. Facet draws their primitives in place of the normal mesh, with the same material.

The Sponza candles: 19.5 M triangles converted in 30 s, `.facet` 5.6 MiB + `.facet_pages` 502 MiB. Details, options and checks are in [facet.md](facet.md).

Streaming pages are read in ranges from the blob or from the `.oxpak` entry (`PackReader::read_range`), on I/O threads and with prefetch. Independent zstd frames in the package remain the plan to compress them.

### Assemblies

A tree is a dozen twigs repeated thousands of times. A primitive of a `.gltf` or a
GLB may say so, instead of writing every leaf: the extension `OXIDE_assembly` (format in
`crates/oxide_import/src/assembly.rs`) lists the pieces and the places where each one
goes, with a colour, an occlusion and a direction the normals lean to for every copy.
The pieces are put together when the model becomes virtual geometry, so Facet simplifies
the whole tree and nothing changes at runtime. The trees of the Landscape template are
made this way (`tools/forest_pack/trees.py`): a pine with a million needles is 4 MB. It
needs `virtual_geometry`: without it only the primitive's own attributes are drawn, a
bare trunk with a few twigs.

## Test case: Intel New Sponza

Sources: glTFs of `main_sponza`, `pkg_a_curtains`, `pkg_d_10k_candles` (Y-up, meters, generated by Babylon for 3ds Max and by Blender).

| Aspect | State | Decision |
|---|---|---|
| Axes and scale | glTF Y-up, meters (atrium ~36×36 m) | the import converts every glTF to the axes of the engine (X forward, Y right, Z up, [axes.md](axes.md)) |
| Normals and tangents | present on all 405 primitives | nothing to do |
| Textures | 72 + 8 4096² PNGs, ORM already packed (`Roughness…Metalness`: G roughness, B metallic) | KTX2 BC7/BC5 at 2048 in the import |
| Alpha | no foliage; one BLEND decal; curtains are opaque | ColorAlpha role only for MASK/BLEND |
| Glass | `glass` and `lamp_glass` exported opaque and black: transmission lost | material override (to do), not Blender |
| Lights | 24 lights with intensity 0 (units lost by the exporter) | removed at import; the scene supplies the light |
| `COLOR_0` | on 59 primitives, always white: 16 B/vertex wasted | to be removed at import (to do) |
| Draw calls | 405 primitives, each mesh used once | acceptable; batching not needed now |
| Candles | a single 19.5 M triangle mesh in 3 primitives (~1,950 per candle) + 10,000 point lights of 1 cd without `range` | geometry not instanced; lights merged at import (below) |

**Blender is not needed.** For main and curtains, all the problems found are solved in the pipeline, which holds for every future asset.

**The candles, measured.** With the original 10,000 lights: 5 FPS with Bevy's default range (20 m), 7–9 FPS with the computed range. There are still hundreds of lights per cluster.

- **Lights: merged in the pipeline.** With a budget of 256 the import reduces them to 75, with 4 m cells: the variant with the candles goes to ~75 FPS. The luminous energy stays the same and in the same place. What is lost is the flicker of individual flames, which at 1 cd each with sunlight exposure cannot be seen. For a night scene, the right way remains sampling the emissive flames (Solari/ReSTIR, Phase 5).
- **Geometry: not instanced.** Draw calls are already 3, the minimum possible: instancing would not reduce them and would leave the per-vertex cost identical. It would save only memory (618 MiB of buffers) and would require splitting the fused mesh by recognizing identical parts. Without lights, the candles run at ~109 FPS against ~220 for base Sponza: the cost is the 19.5 M triangles of small objects, that is, LOD is needed. That comes with meshlets (§9), which also act as instancing.

### The Sponza game

`games/sponza` loads the three variants from the same project and switches them at runtime: keys 1/2/3, or the reflected resource `sponza::ActiveVariant` via BRP (from the editor with `oxide editor game.brp method=world.mutate_resources …`). A part is loaded the first time it is needed and then stays in memory: going back to a variant already seen is only a visibility change. The same executable finds the assets with `--oxide-project`, `OXIDE_PROJECT` (also fixed at build time, for when the editor launches it) or `OxideSponza.oxpak` next to itself.

Measurements (`sponza.exe --bench`, release, 1600×900, no vsync; machine shared with other builds, repeated twice):

| Variant | First load | Average FPS | p99 |
|---|---|---|---|
| 1 Sponza | 0.85–1.65 s | 210–240 (114–118 with 13 builds in parallel) | 4.9–6.2 ms |
| 2 + curtains (on top of 1, already loaded) | 0.18–0.39 s | 214–223 | 5.5–5.9 ms |
| 3 + candles (on top of 1, already loaded) | 1.1–2.7 s | 74–77 | 17.6 ms |
| 1 again (parts already in memory) | 0.00 s | 198–202 | 5.9–6.2 ms |

Distribution: `oxide package --project C:\OxideProjects\Sponza --game games/sponza --no-zip` produces `OxideSponza.exe` (63.7 MiB) and `OxideSponza.oxpak` (86 entries, 1.17 GiB, all three variants; 68 assets excluded) in 5.5 min of `dist` build. Moved to a temporary folder and launched without arguments, it loads from the archive with the same times: 0.8 s for variant 1, 0.2 s for the curtains, 1.0–1.3 s for the candles; 200–208 FPS for variant 1. In a first pass, variants 1 and 2 were stuck at 60 FPS: a limit external to the window, which disappeared when the measurement was repeated.

After visiting the candles, variant 1 loses ~10–15% even if the candles are hidden. Hidden lights do not enter Bevy's clustering, so what it costs remains to be understood: resident memory or preparation of the hidden meshes. This needs investigation.

### Measured numbers

Ryzen 9 5950X, RTX 4080, Vulkan, release build, 1600×900 window, no vsync.

| Measure | Value |
|---|---|
| First scan (154 files, 3.6 GB of BLAKE3 hash) | 1.7 s |
| Next scan (nothing changed) | 0.1 s |
| Full import: 80 4K textures → KTX2 2048 BC7/BC5 with mips, 3 glTFs, buffers | 9.4–9.8 s |
| Import with a valid cache | 0.1 s |
| Processed textures (80) | 345 MiB on disk, against 2.1 GiB of source PNGs |
| Total processed files (with the `.bin` files, 618 MiB of which are the candles) | 1.19 GiB |
| Sponza load from the request, processed | 1.3–1.5 s |
| Sponza load from the request, source PNGs (`--raw`) | 9.9–10.2 s |
| Renderer start (Vulkan) before the requests | ~2–3 s |
| Sponza FPS (3.7 M triangles, 405 primitives, sun with cascaded shadows, SMAA) | 120–125 |
| Sponza + curtains FPS | 111 |
| Sponza + curtains + candles FPS, without glTF lights (≈25 M triangles) | 98 |
| Sponza + curtains + candles FPS with the 10,000 lights | 5 (range 20 m) / 7–9 (computed range) |

The FPS of processed and unprocessed Sponza are the same (~120): at this resolution the bottleneck is not texture bandwidth. The difference of the processed assets is in loading (7× faster) and in VRAM (BC7 textures at 2048 with mips ≈ 0.45 GB, against ≈ 5 GB for the same 4K PNGs loaded by Bevy as RGBA8, and without mips on top).
