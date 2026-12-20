# Asset Credits & Licenses

The botanical models, rocks, and terrain PBR textures in this template are
derived from open-licensed datasets:

- **NVIDIA Forest Content Pack** (`vk_forest_ray_tracing` / `dx12_forest_ray_tracing`
  content pack, <https://github.com/nvpro-samples/vk_forest_ray_tracing>) —
  **MIT License**, Copyright (c) 2025-2026 NVIDIA CORPORATION & AFFILIATES.
- **Poly Haven** (<https://polyhaven.com>) — **CC0 1.0 Universal** (Public Domain).

Full license texts are placed directly next to the assets in
`foliage/LICENSE.txt` and `ground/LICENSE.txt`.

## Foliage & Rocks (`foliage/`)

| File | Source | License |
|---|---|---|
| `pine.glb` | Forest Content Pack `biome/Pine_A/model/SM_Pine_A1_1.xml` (a share of the needles, one triangle each; simplified wood) | MIT |
| `maple.glb` | Forest Content Pack `biome/Maple_A/model/SM_Maple_A1_5.xml` (every leaf simplified on its own) | MIT |
| `young_tree.glb` | Forest Content Pack `biome/Tree_A/model/SM_Tree_A_Young_A2_1.xml` (every leaf simplified on its own) | MIT |
| `shrub.glb` | Forest Content Pack `scatter/Tree_A_Sprout/SM_Tree_A_SproutPatch01_1.gltf` | MIT |
| `fern.glb` | Forest Content Pack `scatter/Fern_B/SM_Fern_BPatch01_1.gltf` | MIT |
| `nettles.glb` | Forest Content Pack `scatter/Nettles_A/SM_Nettles_APatch01_1.gltf` | MIT |
| `grass.glb`, `grass_b.glb` | Forest Content Pack `scatter/WildGrass/SM_WildGrass_Patch01_01.gltf` and `Patch03_01.gltf` (the fine tufts of the patch, every blade reduced to a strip, many copies per square metre) | MIT |
| `fallen_branch.glb` | Forest Content Pack `scatter/Dead_Branch_A/SM_Dead_Branch_A7_01.gltf` | MIT |
| `cliff_boulder.glb` | Forest Content Pack `scatter/cliff_boulders/cliff_boulder_b.gltf`, its shape derived there from Poly Haven's Rock Moss Set 01 / 02 (Kless Gyzen), its textures from the pack's `natural_rock_dry` | CC0 1.0 (shape), MIT (textures) |
| `moss_rock_a.glb`, `moss_rock_b.glb` | Poly Haven `rock_moss_set_01` (`sm_rock_moss_set_01_a.gltf`, `_d.gltf`; Kless Gyzen, <https://polyhaven.com/a/rock_moss_set_01>) | CC0 1.0 |
| `fallen_log.glb` | Poly Haven `dead_tree_trunk_02` (Jenelle van Heerden, Rico Cilliers, <https://polyhaven.com/a/dead_tree_trunk_02>) | CC0 1.0 |

All models are simplified for real-time virtual geometry, with 1K PBR textures
and ambient occlusion per vertex computed on the plant itself. The scripts that
convert them are in the engine's repository, under `tools/forest_pack`.

## Ground Textures (`ground/`)

All ground PBR sets include sRGB albedo (`.jpg`), OpenGL tangent-space normal
(`_normal.png`), packed ORM (`_surface.png`: R = AO, G = Roughness, B = 0),
and linear grayscale height (`_height.png`).

| Layer | Source | License |
|---|---|---|
| `meadow.*` | Forest Content Pack `terrain/materials/lowVegetation/T_veg_low_A1_*` | MIT |
| `forest_floor.*` | Forest Content Pack `terrain/materials/ground/T_ground_dirty_A1_*` | MIT |
| `path.*` | Forest Content Pack `terrain/materials/road/dry/forest_rocky_path_*` | MIT |
| `rock.*` | Forest Content Pack `terrain/materials/rock/natural_rock_dry_*` + `natural_rock_Height.png` | MIT |
