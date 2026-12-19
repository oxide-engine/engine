# Ray tracing Facet: RTX Mega Geometry and the alternatives

Analysis, 2026-12-19. Status: proposal, nothing implemented.

The question: should Patina's hardware ray tracing see the geometry that Facet draws, and should it use NVIDIA's
RTX Mega Geometry (cluster acceleration structures) to do it?

## Summary

- **There is a gap to close first, with no new API at all.** Patina's hardware RT, its SDF atlas and its
  surface-cache cards only see entities with `Mesh3d`. Facet replaces `Mesh3d` with `FacetMesh3d`, so **every model
  drawn by Facet is missing from Patina except in screen space**. Facet foliage (bulk instances) is missing too. The
  fallback mesh that Facet already builds "for ray tracing, distance fields, GI cards" was never wired in.
- **Mega Geometry is the right long-term model**: ray tracing built from the same clusters that the raster draws, with
  their LOD and streaming. Since October 2026 it is no longer NVIDIA-only on paper: Microsoft has a DXR preview of
  clustered geometry and partitioned TLAS that NVIDIA, AMD and Intel support.
- **It does not fit our stack today.** We run wgpu 30 on Vulkan. wgpu has no cluster AS and no partitioned TLAS. On
  Vulkan the extensions are NVIDIA-only (`VK_NV_*`) and `ash` 0.38 has no bindings for them. The DXR version is a
  preview that needs Windows Developer Mode and Shader Model 6.10, and our shaders are WGSL only.
- **Recommendation**: phase 0 now (Facet's fallback mesh into Patina's BLAS, SDF and cards, plus foliage instances);
  phase 1 when phase 0 shows its limits (Facet clusters streamed into ordinary BLAS); phase 2, real CLAS, only when
  the DXR feature ships in a retail Agility SDK or a cross-vendor Vulkan extension appears, and wgpu or our own
  hal-level code can drive it. Take the ideas of NVIDIA's forest demo for Facet foliage now; they do not need the
  extensions.

## What RTX Mega Geometry is

- **CLAS** (cluster-level acceleration structure): the acceleration structure of one small indexed mesh, at most 256
  triangles and 256 vertices, optionally with quantized positions and a 32-bit cluster id that hit shaders can read.
  A CLAS is not traced directly: a **Cluster BLAS** is built from a list of CLAS references, and TLAS instances point
  to it.
- **Cluster templates**: a CLAS built without positions. Instantiating it with new vertices of the same topology is
  much cheaper than a build. Templates replace refit for deforming geometry (a CLAS cannot be updated in place).
- **Partitioned TLAS (PTLAS)**: the TLAS is split into partitions and only the partitions whose instances changed are
  rebuilt.
- Every operation is **GPU-driven**: one multi-indirect command reads its arguments from GPU memory. This is what lets
  a virtual geometry-style LOD cut, computed on the GPU, become ray-tracing geometry without a CPU round trip.
- **Cluster LOD and streaming** (RTXMG "Cluster LOD" path, the "Mega Geometry 2.0" of the press): pre-baked clusters
  are picked each frame from a continuous LOD hierarchy and streamed on demand into fixed pools (default 2 GB of
  geometry and 2 GB of CLAS); a smaller budget lowers detail instead of failing. NVIDIA's Zorah scene, 1.6 billion
  unique triangles, runs at 15.5 ms on an RTX 5090 at 4K with DLSS Quality, with 1.5 GB of resident mesh and 2.3 GB of
  CLAS.
- **Cluster tessellation** (the other RTXMG path): subdivision surfaces tessellated and displaced every frame, built
  from templates.

### The forest demo (2026-12-18)

The demo in the news: about 60 million plants from 29 models over 25 km², every plant moved by the wind, above 60 FPS
on an RTX 4090 (1440p rendered, 4K output with DLSS Ray Reconstruction), 6.0 GB of VRAM for assets and acceleration
structures. Paper: "Real-time Path Tracing of Massive Dynamic Foliage" (HPG 2026). The ideas that matter to us:

- **Wind without rebuilding vertices**: each plant is split into rigid parts, one per bone. Their transforms come from
  the wind field, the time and the skeleton, with no stored state. Only instances move; no BLAS is rebuilt for the
  wind.
- **Partitions by area**: instances are grouped by a quadtree into PTLAS partitions of about 1024 instances; only
  partitions with visible motion are rebuilt (−25% frame time).
- **LOD that shares geometry**: LOD levels share CLAS; far away, parts merge into fewer BLAS without copying geometry.
- **Opacity micromaps on proxies**: a far plant is three masked triangles with an opacity micromap. Geometry reuse and
  micromaps cut memory 8×.
- **Terrain** from CLAS templates instantiated every frame with displaced vertices.

## API landscape

| Route | Vendors | Status | Fits us? |
|---|---|---|---|
| `VK_NV_cluster_acceleration_structure`, `VK_NV_partitioned_acceleration_structure` | NVIDIA RTX | Shipping, vendor extensions, not ratified | Vulkan is our backend, but NVIDIA-only; no `ash` 0.38 bindings (Vulkan headers 1.3.281) |
| DXR clustered geometry + partitioned TLAS | NVIDIA RTX, AMD RX 9000 (special driver), Intel Arc B / Core Ultra 200V; Qualcomm in 2027 | Preview since 2026-10-28: Agility SDK 1.722.0-preview, Shader Model 6.10, Windows Developer Mode | Cross-vendor, but preview only; needs the DX12 backend and HLSL intrinsics |
| NVAPI on DX12 | NVIDIA | Shipping | NVIDIA-only, DX12, C API |
| `VK_AMDX_multi_level_acceleration_structure`, `VK_AMDX_dense_geometry_format` | AMD | Provisional | AMD-only, different model |
| wgpu | all | Ray queries and BLAS/TLAS experimental (`EXPERIMENTAL_RAY_QUERY`); CLAS, PTLAS and micromaps listed as "nice to have" in issue #6762, no design work | Our only portable route; nothing to use yet |

No cross-vendor `EXT`/`KHR` Vulkan extension for clusters or partitioned TLAS has been announced (not found as of
2026-12-19).

### Code we can learn from

- **nvpro-samples** (C++, Vulkan, Apache-2.0): `vk_animated_clusters`, `vk_tessellated_clusters`, `vk_lod_clusters`
  (streaming), `vk_forest_ray_tracing` / `dx12_forest_ray_tracing` (the forest demo), the libraries
  `nv_cluster_builder` and `nv_cluster_lod_builder`. Apache-2.0 is compatible with our MIT OR Apache-2.0: ideas and,
  with attribution, code can be ported.
  - `vk_forest_ray_tracing` (github.com/nvpro-samples/vk_forest_ray_tracing) is the Vulkan version of the forest
    demo, Windows only. It needs an NVIDIA RTX GPU with driver 616.92 or newer and the device extensions
    `VK_NV_partitioned_acceleration_structure`, `VK_NV_cluster_acceleration_structure`, `VK_EXT_opacity_micromap`,
    `VK_EXT_descriptor_heap`, `VK_KHR_shader_untyped_pointers` and `VK_KHR_internally_synchronized_queues`. Its forest
    asset pack is MIT. It is the closest reference for our case: Vulkan, foliage, wind, partitions, micromaps.
- **RTXMG** (github.com/NVIDIA-RTX/RTXMG, C++, DX12 and Vulkan, HLSL): the reference SDK. Its license is the
  proprietary "NVIDIA RTX SDKs LICENSE": read it to learn, **never copy its code into this repository** (public
  mirror, MIT OR Apache-2.0).
- **another engine**: UE 5.9 `r.RayTracing.virtual geometry.Mode=2` builds CLAS straight from virtual geometry clusters as they stream in (DX12,
  supported NVIDIA GPUs; otherwise the fallback mesh). NVIDIA's NvRTX branch carries more, marked experimental.

## Where we are

### Patina hardware RT

- On with `PatinaSettings::hardware_ray_tracing`, `--oxide-patina-hardware-rt`, an Ultra camera or the RT compare view
  (`patina/hardware_rt.rs`). The whole view falls back to SDF while any mesh is not loaded yet.
- The rays see bevy_solari's BLAS/TLAS. `sync_raytracing_meshes` copies every entity with `Mesh3d` +
  `MeshMaterial3d<StandardMaterial>` into a hidden child with `RaytracingMesh3d` (real positions, filler attributes),
  at most 4M vertices converted per frame. bevy_solari builds the BLAS (fast trace, compaction) and the TLAS; its TLAS
  build already goes through `wgpu_hal` (`as_hal::<Vulkan>` / `<Dx12>`), so there is a precedent for hal-level code
  in our dependency tree.
- **Not seen by the rays**:
  - everything drawn by Facet (`FacetMesh3d` has no `Mesh3d`; the full-detail mesh is freed after the switch);
  - Facet foliage bulk instances (`FacetInstances`);
  - graph materials (the `StandardMaterial` filter);
  - skinning and World Position Offset (the static asset is copied; skinned meshes are probably traced in bind pose,
    not checked).
- The same holds for the **SDF atlas** (`sdf.rs` queries `Mesh3d`) and the **surface-cache cards** (built from the SDF
  scene). On Facet scenes Patina has only its screen-space part.
- Known limits from `docs/patina.md`: no hit lighting, surface-cache shadows still on SDF, one TLAS with no far field,
  RT copies at 48 B per vertex never measured, +1.7 ms of TLAS for Sponza with 10k candles, SDF atlas of 131,072 bricks
  that large primitives fill.

### Facet

- Clusters of at most 128 triangles and 255 vertices (`core/dag.rs`), within the CLAS limits (256/256).
- Groups of about 16 clusters simplified to half with locked borders; monotonic error; LOD cut on the GPU (error ≤ 1 px,
  parent > 1 px) with two-pass HZB occlusion; shadows cut per light view.
- 128 KiB pages, the same on disk and on the GPU; root pages always resident; a 256 MiB pool by default with LRU
  eviction and prefetch.
- `GpuCluster` (128 B) already has an **AABB**, bounding spheres, errors and the position quantization grid: what a
  CLAS build needs per cluster. Positions are bit-packed and indices 8-bit, so a build needs a decode pass into a plain
  vertex/index layout (or a check that the CLAS quantized-position format can take our grid).
- `FacetAsset::fallback_mesh`: 1/16 of the triangles, clamped to 128..65,536. Today used only by `--facet-fallback`,
  graph-material demotion and editor vertex snap.

### Backend and wgpu

- wgpu / wgpu-hal 30.0.2, ash 0.38 (Vulkan 1.3.281 headers), Bevy `=0.20.1`.
- Ray queries and BLAS/TLAS with triangle or AABB geometry on Vulkan and DX12; ray tracing pipelines on Vulkan only. No
  cluster AS, no partitioned TLAS.
- We never set a backend, so wgpu picks **Vulkan** on Windows (DX12 only without `vulkan-1.dll`). `docs/live.md`
  says DX12; that line is wrong and should be fixed.
- Interop that exists: `Device::as_hal`, `create_buffer_from_hal`, `Blas::as_hal`, `Blas::handle()` (the address for
  instance buffers); on Vulkan, `Adapter::open_with_callback` can enable extra device extensions. No way to wrap a
  foreign acceleration structure as a wgpu `Blas`/`Tlas` was found, and naga cannot bind a PTLAS or read a cluster id.

## Options

### Phase 0: Facet's fallback mesh in Patina (no new API)

What another engine does by default for virtual geometry. Closes the gap above on every GPU.

- For every `FacetMesh3d`, give Patina a `RaytracingMesh3d` (and an SDF entry and cards) from
  `FacetAsset::fallback_mesh`, shared by all instances of the same mesh.
- Facet foliage: one BLAS per foliage mesh, many TLAS instances; cap the instance count by distance.
- Graph materials: let opaque and Masked graph materials into the RT copy (a neutral material is already used).
- Per-mesh option in Import Settings: fallback triangle budget for ray tracing (the 1/16 default can be too coarse for
  large rocks and buildings).
- Cost to measure: VRAM of the copies (48 B per vertex today), TLAS build time with foliage, the "any mesh pending"
  rule that sends the whole view back to SDF.

### Phase 1: Facet clusters in ordinary BLAS (wgpu only)

the usual `virtual geometry.Mode=1`: the clusters of a coarser LOD cut, decoded from Facet pages into ordinary BLAS, rebuilt when
the cut changes.

- Works with today's wgpu, any vendor.
- Expensive: BLAS builds are per mesh, not per cluster, so a cut change rebuilds the whole BLAS; Epic calls its own
  mode 1 experimental. Worth it only for a few large, close meshes where the fallback is visibly wrong (shadows and
  reflections of hero rocks and buildings).
- Needs a GPU decode pass from Facet pages to vertex/index buffers, the same pass phase 2 needs.

### Phase 2: CLAS and partitioned TLAS

Facet's resident clusters become CLAS, Facet's LOD cut becomes the Cluster BLAS list, and foliage moves through a
partitioned TLAS: the Mega Geometry model.

- **DXR route** (cross-vendor): switch the game to the DX12 backend at least when RT is on, drive the cluster API
  through `wgpu_hal::dx12` with raw D3D12 calls on wgpu buffers, and trace with ordinary ray queries. Blockers: preview
  only (Developer Mode), and the cluster id is an SM 6.10 HLSL intrinsic that WGSL cannot reach. Tracing itself does
  not need the cluster id if the hit is resolved through the surface cache by instance and position.
- **Vulkan route** (NVIDIA only): write our own bindings for `VK_NV_cluster_acceleration_structure` and
  `VK_NV_partitioned_acceleration_structure` (ash has none), enable them through `open_with_callback`, build on wgpu
  buffers through hal. Keeps the Vulkan backend, but leaves AMD and Intel on phase 0/1.
- Both routes need our own TLAS for Patina instead of bevy_solari's, or a change to bevy_solari: wgpu cannot wrap a
  foreign acceleration structure.
- Shaders stay WGSL: we trace with `rayQuery`, never with HLSL. Anything that needs a cluster intrinsic is out until
  naga supports it.

### Ideas from the forest demo for Facet, now

None of these need the extensions, and they help the raster today:

- **Rigid-part wind**: split a plant into parts by bone and move the parts as instances from a stateless wind
  function (Facet bulk wind today bends vertices in the raster only).
- **Partitions by area** for foliage instances, so only moving or changed areas are updated (raster culling and, later,
  the TLAS).
- **Masked proxies for far plants** (a few alpha-tested triangles) as the last LOD of foliage, for the raster and for
  phase 0 ray tracing.

## Recommendation

1. **Phase 0 now.** It is a correctness fix: Facet scenes get indirect light, reflections and shadows from Patina's
   hardware path and SDF, on every GPU. One work item, in `patina/hardware_rt.rs`, `patina/sdf.rs`,
   `patina/surface_cache.rs` and `facet/asset.rs`.
2. **Measure** on the Showcase Facet level and on foliage: VRAM, TLAS time, visual difference between fallback and
   full detail in reflections and shadows.
3. **Phase 1** only for the meshes where the measurement shows the fallback is not good enough.
4. **Phase 2** when the DXR cluster API is in a retail Agility SDK, or a cross-vendor Vulkan extension exists, or wgpu
   gets cluster AS. Revisit then; prototype first on the DXR route, which reaches all three desktop vendors.
5. **Forest-demo ideas** for Facet foliage as separate work items, independent of ray tracing.

## Open questions

- Cluster and page counts of the Showcase rock (`oxide facet models/rock.glb` prints them).
- Whether skinned meshes are really traced in bind pose.
- How much indirect light Patina gives on Facet scenes today beyond screen space.
- Which backend the user's machine really runs (Facet logs `adapter.backend` at start).
- Whether the CLAS quantized-position format can take Facet's per-mesh grid directly.
- When the DXR cluster API leaves preview, and which DXR version it becomes.

## Sources

- NVIDIA forest demo write-up: https://github.com/NVIDIA-RTX/Whitepapers/tree/main/blogs_demos/forest_blog
- RTX Mega Geometry SDK: https://github.com/NVIDIA-RTX/RTXMG
- Vulkan `VK_NV_cluster_acceleration_structure`: https://docs.vulkan.org/features/latest/features/proposals/VK_NV_cluster_acceleration_structure.html
- DXR clustered geometry and partitioned TLAS preview: https://devblogs.microsoft.com/directx/clas-ptlas-preview/
- nvpro-samples, forest ray tracing: https://github.com/nvpro-samples/vk_forest_ray_tracing
- nvpro-samples, partitioned TLAS: https://github.com/nvpro-samples/vk_partitioned_tlas
- NVIDIA blog, Vulkan samples: https://developer.nvidia.com/blog/nvidia-rtx-mega-geometry-now-available-with-new-vulkan-samples
- wgpu ray tracing: https://wgpu.rs/doc/wgpu/documentation/extensions/ray_tracing/index.html and https://github.com/gfx-rs/wgpu/issues/6762
- another engine hardware ray tracing (virtual geometry modes): (link removed)
- AMD Dense Geometry Format: https://gpuopen.com/learn/amd-dgf-an-open-geometry-compression-standard/
- Paper: https://dl.acm.org/doi/10.1145/3820021
