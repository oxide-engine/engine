// Radiance cache update (ch. 06 §2.3), opaque instance of the screen
// probes. One pass per entry point, in order:
//   clear → (reset) → mark → carry → allocate → select → emit → finalize
//   → trace → filter → border.
// The management passes (PASS_UPDATE) share a layout; trace, filter and
// border have their own because they read and write the same atlases.

import package::patina::shaders::radiance_cache_common::{
    CacheParams, ProbeRecord, RC_CLIPMAPS, RC_GRID, RC_RES, RC_FINAL_RES, RC_MAX_PROBES, RC_TEMP_PROBES_X,
    RC_MAX_TRACES, RC_EMPTY, RC_USED, RC_FRAMES_TO_KEEP, RC_FLAG_RESET, RC_FLAG_IRRADIANCE, RC_SH_STRIDE, RC_PI,
    RC_SQRT3, rc_pack, rc_valid, rc_coord,
    rc_level, rc_texel_index, rc_grid_position, rc_fade, rc_probe_center, rc_probe_t_min, rc_atlas_origin,
    rc_square_to_sphere, rc_sphere_to_square,
};

import package::patina::shaders::sdf_scene::{trace_global_sdf, sample_global_hit, sky_light, light_of_hit, storable};
@if(HARDWARE_RT)
import package::patina::shaders::hardware_rt::{hw_trace, hw_sample};

@group(0) @binding(0) var<uniform> params: CacheParams;

// ---- Probe management ------------------------------------------------------

struct CacheState {
    // Arguments of the indirect dispatch of trace, filter and border.
    dispatch_x: u32,
    dispatch_y: u32,
    dispatch_z: u32,
    // The highest index ever assigned.
    allocator: atomic<u32>,
    // Free indices in the free list (signed: it can drop below zero during allocation).
    free_count: atomic<i32>,
    trace_count: atomic<u32>,
    selected_bucket: u32,
    // How many probes of the selected bucket can still be traced.
    last_bucket_budget: atomic<i32>,
    histogram: array<atomic<u32>, 16>,
};

struct ScreenProbe {
    position: vec4<f32>,
    normal: vec4<f32>,
};

@if(PASS_UPDATE)
@group(0) @binding(1) var<storage, read_write> indirection: array<atomic<u32>>;
@if(PASS_UPDATE)
@group(0) @binding(2) var<storage, read_write> state: CacheState;
@if(PASS_UPDATE)
@group(0) @binding(3) var<storage, read_write> free_list: array<u32>;
@if(PASS_UPDATE)
@group(0) @binding(4) var<storage, read_write> records: array<ProbeRecord>;
@if(PASS_UPDATE)
@group(0) @binding(5) var<storage, read_write> trace_list: array<u32>;
@if(PASS_UPDATE)
@group(0) @binding(6) var<storage, read> screen_probes: array<ScreenProbe>;

const TEXELS: u32 = RC_GRID * RC_GRID * RC_GRID * RC_CLIPMAPS;

// Empty indirection; clears the frame counters.
@if(PASS_UPDATE)
@compute @workgroup_size(64, 1, 1)
fn clear(@builtin(global_invocation_id) id: vec3<u32>) {
    let index = id.x + id.y * 65535u * 64u;
    if index == 0u {
        atomicStore(&state.trace_count, 0u);
        for (var b = 0u; b < 16u; b++) {
            atomicStore(&state.histogram[b], 0u);
        }
    }
    if index < TEXELS {
        atomicStore(&indirection[index], RC_EMPTY);
    }
}

// Non-persistent cache (first frame, global light change): all the probes
// are freed and reallocated from zero (§2.3.1).
@if(PASS_UPDATE)
@compute @workgroup_size(64, 1, 1)
fn reset(@builtin(global_invocation_id) id: vec3<u32>) {
    if id.x == 0u {
        atomicStore(&state.allocator, 0u);
        atomicStore(&state.free_count, 0);
    }
    if id.x < RC_MAX_PROBES {
        records[id.x] = ProbeRecord(0u, 0u, 0u, 0u);
    }
}

// Each screen probe marks the eight probes that the interpolation will read (§2.3.2).
@if(PASS_UPDATE)
@compute @workgroup_size(64, 1, 1)
fn mark(@builtin(global_invocation_id) id: vec3<u32>) {
    if id.x >= arrayLength(&screen_probes) {
        return;
    }
    let probe = screen_probes[id.x];
    if probe.position.w <= 0.0 {
        return;
    }
    for (var level = 0u; level < RC_CLIPMAPS; level++) {
        let coord = rc_grid_position(params.clipmaps[level], probe.position.xyz);
        if rc_fade(coord) > 0.0 {
            let base = vec3<u32>(floor(coord - 0.5));
            for (var k = 0u; k < 8u; k++) {
                let o = vec3(k & 1u, (k >> 1u) & 1u, k >> 2u);
                atomicStore(&indirection[rc_texel_index(base + o, level)], RC_USED);
            }
            return;
        }
    }
}

// The probes of the previous frame survive if they are still in their clipmap and are
// marked, or were so less than RC_FRAMES_TO_KEEP frames ago (§2.3.3).
@if(PASS_UPDATE)
@compute @workgroup_size(64, 1, 1)
fn carry(@builtin(global_invocation_id) id: vec3<u32>) {
    let index = id.x;
    if index >= RC_MAX_PROBES {
        return;
    }
    var record = records[index];
    if !rc_valid(record) {
        return;
    }
    let level = rc_level(record);
    let previous = params.previous[level];
    let current = params.clipmaps[level];
    let position = rc_probe_center(previous, rc_coord(record));
    let coord = vec3<i32>(round(rc_grid_position(current, position) - 0.5));
    let frame = params.info.x;
    if all(coord >= vec3(0)) && all(coord < vec3(i32(RC_GRID))) {
        let texel = rc_texel_index(vec3<u32>(coord), level);
        let marked = atomicLoad(&indirection[texel]) == RC_USED;
        if marked || frame - record.last_used < RC_FRAMES_TO_KEEP {
            if marked {
                record.last_used = frame;
            }
            record.coord = rc_pack(vec3<u32>(coord), level);
            records[index] = record;
            atomicStore(&indirection[texel], index);
            return;
        }
    }
    let slot = atomicAdd(&state.free_count, 1);
    free_list[u32(slot)] = index;
    records[index] = ProbeRecord(0u, 0u, 0u, 0u);
}

// One thread per cell: the marked ones receive a new probe (from the free list or
// from the allocator), all compute priority and cost (§2.3.4).
@if(PASS_UPDATE)
@compute @workgroup_size(64, 1, 1)
fn allocate(@builtin(global_invocation_id) id: vec3<u32>) {
    let index = id.x + id.y * 65535u * 64u;
    if index >= TEXELS {
        return;
    }
    let value = atomicLoad(&indirection[index]);
    if value == RC_EMPTY {
        return;
    }
    let row = RC_GRID * RC_CLIPMAPS;
    let level = (index % row) / RC_GRID;
    let coord = vec3((index % row) % RC_GRID, (index / row) % RC_GRID, index / (row * RC_GRID));
    let frame = params.info.x;
    var probe = value;
    if value == RC_USED {
        let available = atomicSub(&state.free_count, 1);
        if available > 0 {
            probe = free_list[u32(available - 1)];
        } else {
            probe = atomicAdd(&state.allocator, 1u);
        }
        if probe >= RC_MAX_PROBES {
            // Atlas full: the probe is lost.
            atomicStore(&indirection[index], RC_EMPTY);
            return;
        }
        records[probe] = ProbeRecord(rc_pack(coord, level), 0u, frame, 0u);
        atomicStore(&indirection[index], probe);
    }
    var record = records[probe];
    var bucket = 0u;
    if record.last_traced != 0u {
        let age = f32(max(i32(record.last_used) - i32(record.last_traced), 1));
        let importance = age / f32(level + 1u);
        bucket = 15u - u32(clamp(i32(floor(log2(importance))), 0, 14));
    }
    record.bucket = bucket;
    records[probe] = record;
    atomicAdd(&state.histogram[bucket], 1u);
}

// One thread: the last bucket that fits in the budget and how much is left (§2.3.5).
// New probes (bucket 0) are always traced.
@if(PASS_UPDATE)
@compute @workgroup_size(1, 1, 1)
fn select_buckets() {
    var remaining = i32(params.info.y) - i32(atomicLoad(&state.histogram[0]));
    var selected = 0u;
    var last = 1 << 30u;
    for (var b = 1u; b < 16u; b++) {
        if remaining <= 0 {
            break;
        }
        let count = i32(atomicLoad(&state.histogram[b]));
        selected = b;
        if count <= remaining {
            remaining -= count;
        } else {
            last = remaining;
            break;
        }
    }
    state.selected_bucket = selected;
    atomicStore(&state.last_bucket_budget, last);
}

// One thread per probe: list of the probes to trace in this frame.
@if(PASS_UPDATE)
@compute @workgroup_size(64, 1, 1)
fn emit(@builtin(global_invocation_id) id: vec3<u32>) {
    let index = id.x;
    if index >= RC_MAX_PROBES {
        return;
    }
    let record = records[index];
    if !rc_valid(record) {
        return;
    }
    let selected = state.selected_bucket;
    let bucket = record.bucket;
    let take = bucket == 0u || bucket < selected
        || (bucket == selected && atomicSub(&state.last_bucket_budget, 1) > 0);
    if !take {
        return;
    }
    let slot = atomicAdd(&state.trace_count, 1u);
    if slot >= RC_MAX_TRACES {
        return;
    }
    let first = select(0u, 0x80000000u, record.last_traced == 0u);
    trace_list[slot] = index | first;
    records[index].last_traced = params.info.x;
}

// One thread: arguments of the indirect dispatch and counters brought back within the limits.
@if(PASS_UPDATE)
@compute @workgroup_size(1, 1, 1)
fn finalize() {
    state.dispatch_x = min(atomicLoad(&state.trace_count), RC_MAX_TRACES);
    state.dispatch_y = 1u;
    state.dispatch_z = 1u;
    if atomicLoad(&state.free_count) < 0 {
        atomicStore(&state.free_count, 0);
    }
    atomicStore(&state.allocator, min(atomicLoad(&state.allocator), RC_MAX_PROBES));
}

// ---- Tracing (§2.3.9): one group per probe, one thread per direction ---------


@if(PASS_TRACE)
@group(0) @binding(1) var<storage, read> trace_records: array<ProbeRecord>;
@if(PASS_TRACE)
@group(0) @binding(2) var<storage, read> traces: array<u32>;
@if(PASS_TRACE)
@group(0) @binding(3) var radiance_out: texture_storage_2d<rgba16float, write>;
@if(PASS_TRACE)
@group(0) @binding(4) var depth_out: texture_storage_2d<r32float, write>;

@if(PASS_TRACE)
@compute @workgroup_size(16, 16, 1)
fn trace(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_id) local: vec3<u32>) {
    let probe = traces[group.x] & 0x7FFFFFFFu;
    let record = trace_records[probe];
    let clipmap = params.clipmaps[rc_level(record)];
    let center = rc_probe_center(clipmap, rc_coord(record));
    // The centre of the texel, without jitter.
    let dir = rc_square_to_sphere((vec2<f32>(local.xy) + 0.5) / f32(RC_RES));
    // Irradiance field: the probes are read directly, so from their centre.
    let t_min = select(rc_probe_t_min(clipmap.w), 0.0, (params.info.z & RC_FLAG_IRRADIANCE) != 0u);
    // A texel of a probe stands for a wide part of the sky: read as such (see `sky_light`).
    var radiance = sky_light(dir, 0.4);
    var distance = 1e30;
    var hardware = false;
    // 1 while the ray reaches the sky: who reads the probe knows how much of the
    // sky is open in that direction.
    var sky = 1.0;
    // info.z bit 2: probes traced with the TLAS (F7).
    @if(HARDWARE_RT)
    {
        hardware = (params.info.z & 4u) != 0u;
        if hardware {
            let hit = hw_trace(center, dir, t_min, params.values.y);
            if hit.hit {
                radiance = light_of_hit(hw_sample(hit), dir, 0.4);
                distance = hit.t;
                sky = 0.0;
            }
        }
    }
    if !hardware {
        let hit = trace_global_sdf(center, dir, t_min, params.values.y);
        if hit.hit {
            radiance = light_of_hit(sample_global_hit(hit.clipmap, center + dir * hit.t, hit.normal), dir, 0.4);
            distance = hit.t;
            sky = 0.0;
        }
    }
    radiance = storable(vec4(radiance, 0.0)).rgb;
    // The same intensity limit as the gather rays.
    let peak = max(max(radiance.r, radiance.g), radiance.b);
    radiance *= min(1.0, params.sky.w * params.values.x / max(peak, 1e-6));
    let texel = vec2<i32>(rc_atlas_origin(probe, RC_RES) + local.xy);
    textureStore(radiance_out, texel, vec4(radiance, sky));
    textureStore(depth_out, texel, vec4(distance, 0.0, 0.0, 0.0));
}

// ---- Spatial filter and temporal accumulation (§2.3.10) ---------------------

@if(PASS_FILTER)
@group(0) @binding(1) var<storage, read> filter_indirection: array<u32>;
@if(PASS_FILTER)
@group(0) @binding(2) var<storage, read> filter_records: array<ProbeRecord>;
@if(PASS_FILTER)
@group(0) @binding(3) var<storage, read> filter_traces: array<u32>;
@if(PASS_FILTER)
@group(0) @binding(4) var traced_radiance: texture_2d<f32>;
@if(PASS_FILTER)
@group(0) @binding(5) var traced_depth: texture_2d<f32>;
@if(PASS_FILTER)
@group(0) @binding(6) var final_history: texture_2d<f32>;
@if(PASS_FILTER)
@group(0) @binding(7) var filtered_out: texture_storage_2d<rgba16float, write>;

// Distance of the hit of a probe in a direction (closest texel).
@if(PASS_FILTER)
fn probe_depth(probe: u32, dir: vec3<f32>) -> f32 {
    let texel = min(vec2<u32>(rc_sphere_to_square(dir) * f32(RC_RES)), vec2(RC_RES - 1u));
    return textureLoad(traced_depth, vec2<i32>(rc_atlas_origin(probe, RC_RES) + texel), 0).r;
}

// Does the probe see the point `point`?
@if(PASS_FILTER)
fn probe_sees(probe: u32, center: vec3<f32>, point: vec3<f32>) -> bool {
    let offset = point - center;
    let distance = length(offset);
    return probe_depth(probe, offset / max(distance, 1e-6)) >= distance;
}

@if(PASS_FILTER)
@compute @workgroup_size(16, 16, 1)
fn filter_probe(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_id) local: vec3<u32>) {
    let entry = filter_traces[group.x];
    let probe = entry & 0x7FFFFFFFu;
    let record = filter_records[probe];
    let level = rc_level(record);
    let coord = rc_coord(record);
    let clipmap = params.clipmaps[level];
    let center = rc_probe_center(clipmap, coord);
    let dir = rc_square_to_sphere((vec2<f32>(local.xy) + 0.5) / f32(RC_RES));
    let texel = vec2<i32>(rc_atlas_origin(probe, RC_RES) + local.xy);
    let own_depth = textureLoad(traced_depth, texel, 0).r;
    // Radiance and, in alpha, the open sky: filtered together.
    var sum = textureLoad(traced_radiance, texel, 0);
    var total = 1.0;
    // Start of the rays for the visibility test between probes: 2 · TMin.
    let start = 2.0 * rc_probe_t_min(clipmap.w);
    for (var k = 0u; k < 6u; k++) {
        var offset = vec3(0);
        offset[k / 2u] = select(-1, 1, (k & 1u) == 1u);
        let n = vec3<i32>(coord) + offset;
        if any(n < vec3(0)) || any(n >= vec3(i32(RC_GRID))) {
            continue;
        }
        let value = filter_indirection[rc_texel_index(vec3<u32>(n), level)];
        if value >= RC_USED {
            continue;
        }
        let neighbor = value & 0xFFFFu;
        if filter_records[neighbor].last_traced == 0u {
            continue;
        }
        let neighbor_center = rc_probe_center(clipmap, vec3<u32>(n));
        let neighbor_texel = vec2<i32>(rc_atlas_origin(neighbor, RC_RES) + local.xy);
        // Angle weight: the distance of the neighbour is limited to ours (contact shadows).
        let neighbor_depth = min(textureLoad(traced_depth, neighbor_texel, 0).r, own_depth);
        let hit = neighbor_center + dir * min(neighbor_depth, 1e4);
        let angle = acos(clamp(dot(normalize(hit - center), dir), -1.0, 1.0));
        var weight = 1.0 - saturate(angle / params.values.w);
        // Occlusion: each of the two must see the start of the other's ray.
        if !probe_sees(probe, center, neighbor_center + dir * start)
            || !probe_sees(neighbor, neighbor_center, center + dir * start) {
            weight = 0.0;
        }
        sum += textureLoad(traced_radiance, neighbor_texel, 0) * weight;
        total += weight;
    }
    let filtered = sum / total;
    // Accumulation: a new probe restarts from the traced value.
    let first = (entry >> 31u) != 0u || (params.info.z & RC_FLAG_RESET) != 0u;
    let history_texel = vec2<i32>(rc_atlas_origin(probe, RC_FINAL_RES) + 1u + local.xy);
    let history = textureLoad(final_history, history_texel, 0);
    let result = select(mix(history, filtered, params.values.z), filtered, first);
    let slot = group.x;
    let out = vec2(slot % RC_TEMP_PROBES_X, slot / RC_TEMP_PROBES_X) * RC_RES + local.xy;
    textureStore(filtered_out, vec2<i32>(out), storable(result));
}

// ---- Octahedral border and copy into the final atlas (§2.3.12) --------------

@if(PASS_BORDER)
@group(0) @binding(1) var<storage, read> border_traces: array<u32>;
@if(PASS_BORDER)
@group(0) @binding(2) var filtered: texture_2d<f32>;
@if(PASS_BORDER)
@group(0) @binding(3) var final_out: texture_storage_2d<rgba16float, write>;

// Border texel → mirrored inner texel (octahedral wrap).
@if(PASS_BORDER)
fn wrap(c_in: vec2<i32>) -> vec2<i32> {
    let r = i32(RC_RES);
    var c = c_in;
    if c.x < 0 || c.x >= r {
        c.x = select(2 * r - 1 - c.x, -1 - c.x, c.x < 0);
        c.y = r - 1 - c.y;
    }
    if c.y < 0 || c.y >= r {
        c.y = select(2 * r - 1 - c.y, -1 - c.y, c.y < 0);
        c.x = r - 1 - c.x;
    }
    return c;
}

@if(PASS_BORDER)
@compute @workgroup_size(64, 1, 1)
fn border(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_index) local: u32) {
    let slot = group.x;
    let probe = border_traces[slot] & 0x7FFFFFFFu;
    let source = vec2<i32>(vec2(slot % RC_TEMP_PROBES_X, slot / RC_TEMP_PROBES_X) * RC_RES);
    let destination = vec2<i32>(rc_atlas_origin(probe, RC_FINAL_RES));
    for (var i = local; i < RC_FINAL_RES * RC_FINAL_RES; i += 64u) {
        let c = vec2(i32(i % RC_FINAL_RES), i32(i / RC_FINAL_RES));
        let value = textureLoad(filtered, source + wrap(c - 1), 0);
        textureStore(final_out, destination + c, value);
    }
}

// ---- Irradiance per probe (§2.3.11, irradiance field instance) --------------
// SH L1 of the filtered radiance of each traced probe, plus the validity: a
// probe with more than a quarter of its rays hitting within 5% of a cell is
// inside the geometry and is not used (instead of relocating the probes).

@if(PASS_IRRADIANCE)
@group(0) @binding(1) var<storage, read> irr_traces: array<u32>;
@if(PASS_IRRADIANCE)
@group(0) @binding(2) var irr_filtered: texture_2d<f32>;
@if(PASS_IRRADIANCE)
@group(0) @binding(3) var irr_depth: texture_2d<f32>;
@if(PASS_IRRADIANCE)
@group(0) @binding(4) var<storage, read> irr_records: array<ProbeRecord>;
@if(PASS_IRRADIANCE)
@group(0) @binding(5) var<storage, read_write> irr_sh: array<vec4<f32>>;

@if(PASS_IRRADIANCE)
var<workgroup> irr_r: array<vec4<f32>, 256>;
@if(PASS_IRRADIANCE)
var<workgroup> irr_g: array<vec4<f32>, 256>;
@if(PASS_IRRADIANCE)
var<workgroup> irr_b: array<vec4<f32>, 256>;
@if(PASS_IRRADIANCE)
var<workgroup> irr_inside: array<u32, 256>;

@if(PASS_IRRADIANCE)
@compute @workgroup_size(16, 16, 1)
fn irradiance(
    @builtin(workgroup_id) group: vec3<u32>,
    @builtin(local_invocation_id) local: vec3<u32>,
    @builtin(local_invocation_index) thread: u32,
) {
    let slot = group.x;
    let probe = irr_traces[slot] & 0x7FFFFFFFu;
    let cell = params.clipmaps[rc_level(irr_records[probe])].w;
    let source = vec2(slot % RC_TEMP_PROBES_X, slot / RC_TEMP_PROBES_X) * RC_RES + local.xy;
    let radiance = textureLoad(irr_filtered, vec2<i32>(source), 0).rgb;
    let depth = textureLoad(irr_depth, vec2<i32>(rc_atlas_origin(probe, RC_RES) + local.xy), 0).r;
    let dir = rc_square_to_sphere((vec2<f32>(local.xy) + 0.5) / f32(RC_RES));
    // Equal-area map: each texel is worth 4π / 256 of solid angle.
    let basis = vec4(0.282095, 0.488603 * dir.y, 0.488603 * dir.z, 0.488603 * dir.x) * (4.0 * RC_PI / 256.0);
    irr_r[thread] = basis * radiance.r;
    irr_g[thread] = basis * radiance.g;
    irr_b[thread] = basis * radiance.b;
    irr_inside[thread] = select(0u, 1u, depth < 0.05 * cell);
    workgroupBarrier();
    for (var stride = 128u; stride > 0u; stride >>= 1u) {
        if thread < stride {
            irr_r[thread] += irr_r[thread + stride];
            irr_g[thread] += irr_g[thread + stride];
            irr_b[thread] += irr_b[thread + stride];
            irr_inside[thread] += irr_inside[thread + stride];
        }
        workgroupBarrier();
    }
    if thread == 0u {
        let base = probe * RC_SH_STRIDE;
        irr_sh[base] = irr_r[0];
        irr_sh[base + 1u] = irr_g[0];
        irr_sh[base + 2u] = irr_b[0];
        irr_sh[base + 3u] = vec4(select(1.0, 0.0, irr_inside[0] > 64u), 0.0, 0.0, 0.0);
    }
}
