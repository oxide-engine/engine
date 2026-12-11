// Back-to-front order of the particles of one emitter for one view: a
// counting sort on a 12-bit key of the log of the depth (`vfx/render.rs`).
//
// 1. `clear`: zeroes the histogram.
// 2. `keys`: the key of every living particle (dead ones get none), counted
//    in the histogram.
// 3. `scan`: one workgroup turns the histogram into offsets and writes the
//    number of instances of the indirect draw.
// 4. `scatter`: every living particle takes the next place of its key.
//
// Particles with the same key (within about 0.3 % of each other's depth) keep
// no particular order.

import bevy_render::view::View;

/// `Particle` of the generated shaders (`effect_model::codegen`).
struct Particle {
    position: vec3<f32>,
    age: f32,
    velocity: vec3<f32>,
    lifetime: f32,
    rotation: f32,
    spin: f32,
    extra: f32,
    seed: f32,
}

const KEYS: u32 = 4096u;
/// Keys cover 2^-3 m (12 cm) to 2^13 m (8 km) of depth: 16 octaves.
const LOG_NEAR: f32 = -3.0;
const OCTAVES: f32 = 16.0;
const NO_KEY: u32 = 0xffffffffu;
/// `args` is the indirect draw: vertices (6), instances, first vertex, first
/// instance.
const ARGS_INSTANCES: u32 = 1u;

@group(0) @binding(0) var<uniform> view: View;

@group(1) @binding(0) var<storage, read> particles: array<Particle>;
@group(1) @binding(1) var<storage, read_write> keys: array<u32>;
@group(1) @binding(2) var<storage, read_write> order: array<u32>;
@group(1) @binding(3) var<storage, read_write> args: array<atomic<u32>>;
@group(1) @binding(4) var<storage, read_write> histogram: array<atomic<u32>>;

@compute @workgroup_size(256)
fn clear(@builtin(global_invocation_id) id: vec3<u32>) {
    if id.x < KEYS {
        atomicStore(&histogram[id.x], 0u);
    }
}

@compute @workgroup_size(256)
fn keys_of(@builtin(global_invocation_id) id: vec3<u32>) {
    let index = id.x;
    if index >= arrayLength(&particles) {
        return;
    }
    let p = particles[index];
    if p.age >= p.lifetime {
        keys[index] = NO_KEY;
        return;
    }
    // Distance along the view: far particles get the small keys, drawn first.
    let depth = max(-(view.view_from_world * vec4(p.position, 1.0)).z, 1e-6);
    let near = clamp((log2(depth) - LOG_NEAR) / OCTAVES, 0.0, 1.0);
    let key = (KEYS - 1u) - u32(near * f32(KEYS - 1u));
    keys[index] = key;
    atomicAdd(&histogram[key], 1u);
}

var<workgroup> partial: array<u32, 256>;

@compute @workgroup_size(256)
fn scan(@builtin(local_invocation_index) local: u32) {
    let per = KEYS / 256u;
    let start = local * per;
    var sum = 0u;
    for (var i = 0u; i < per; i++) {
        sum += atomicLoad(&histogram[start + i]);
    }
    partial[local] = sum;
    workgroupBarrier();
    // Inclusive scan of the 256 sums (Hillis-Steele).
    for (var step = 1u; step < 256u; step *= 2u) {
        var value = partial[local];
        if local >= step {
            value += partial[local - step];
        }
        workgroupBarrier();
        partial[local] = value;
        workgroupBarrier();
    }
    var running = partial[local] - sum;
    for (var i = 0u; i < per; i++) {
        let count = atomicLoad(&histogram[start + i]);
        atomicStore(&histogram[start + i], running);
        running += count;
    }
    if local == 255u {
        atomicStore(&args[ARGS_INSTANCES], partial[255]);
    }
}

@compute @workgroup_size(256)
fn scatter(@builtin(global_invocation_id) id: vec3<u32>) {
    let index = id.x;
    if index >= arrayLength(&keys) {
        return;
    }
    let key = keys[index];
    if key == NO_KEY {
        return;
    }
    order[atomicAdd(&histogram[key], 1u)] = index;
}
