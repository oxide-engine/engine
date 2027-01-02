// The shadow that characters leave in the light from all around: how much of it reaches each
// pixel past the bodies near it.
//
// A mesh with a skin is not in Patina's scene, which stands still: the rays of the gather go
// through it. Each character is a few capsules on its bones (`body_shadows.rs`), and the share of
// the light that one of them hides from a surface has a closed form: no rays, no history, and no
// noise when a leg moves. The composite multiplies the indirect light by the result.
//
// The formulas are those of `core/capsules.rs`, which has their tests. They are adapted from code
// under the MIT license: see `NOTICE.md` of this crate.

import bevy_render::view::View;

struct BodyShadowParams {
    // x: bodies; y: 1 = the gather has traced its screen probes; z: 1 = `light_in` is of the
    // frame before.
    counts: vec4<u32>,
    // x: what a body keeps of its shadow on its own skin and clothes.
    values: vec4<f32>,
};

// As the gather writes it.
struct Probe {
    // xyz: position; w: linear depth (≤ 0: invalid probe).
    position: vec4<f32>,
    // xyz: normal, zero on a leaf; w: pixel of the probe (x + y · 65536).
    normal: vec4<f32>,
};

struct Body {
    // One capsule around all the others; w: its radius.
    a: vec4<f32>,
    // w: the radius with which its axis hides, from afar, as much as all of them.
    b: vec4<f32>,
    // Its capsules, from `first` up to `end`.
    first: u32,
    end: u32,
    // How far from the axis the one capsule begins to stand for the others.
    start: f32,
    // Metres from the body where its shadow ends.
    reach: f32,
    // How much of its shadow there is.
    strength: f32,
    unused_a: f32,
    unused_b: f32,
    unused_c: f32,
};

struct Capsule {
    // w: radius.
    a: vec4<f32>,
    b: vec4<f32>,
};

const MOST_BODIES: u32 = 64u;

struct Bodies {
    bodies: array<Body, MOST_BODIES>,
    capsules: array<Capsule>,
};

@group(0) @binding(0) var<uniform> view: View;
@group(0) @binding(1) var<uniform> params: BodyShadowParams;
@group(0) @binding(2) var depth_buffer: texture_depth_2d;
@group(0) @binding(3) var gbuffer: texture_2d<u32>;
// Per screen probe, where its light mostly comes from (xyz, see `lean_of`) and its linear
// depth (w, ≤ 0: no probe).
@group(0) @binding(4) var light_in: texture_2d<f32>;
@group(0) @binding(5) var motion_vectors: texture_2d<f32>;
@group(0) @binding(6) var<storage, read> probes: array<Probe>;
@group(0) @binding(7) var<storage, read> probe_sh: array<vec4<f32>>;
@group(0) @binding(8) var light_out: texture_storage_2d<rgba16float, write>;
@group(0) @binding(9) var<storage, read> shadow: Bodies;
@group(0) @binding(10) var open_out: texture_storage_2d<r32float, write>;

const PI: f32 = 3.14159265;
const TILE: u32 = 16u;
// vec4 per probe in `probe_sh`.
const SH_STRIDE: u32 = 4u;
// How much a frame counts in the light of a probe: its few rays change at every frame.
const NEW_LIGHT: f32 = 0.1;
const NO_BITS: u32 = 0xFFFFFFFFu;

fn octahedral_decode_unorm(v: vec2<f32>) -> vec3<f32> {
    let f = v * 2.0 - 1.0;
    var n = vec3(f.xy, 1.0 - abs(f.x) - abs(f.y));
    let t = saturate(-n.z);
    let w = select(vec2(t), vec2(-t), n.xy >= vec2(0.0));
    n = vec3(n.xy + w, n.z);
    return normalize(n);
}

// `uv`: 0..1 on the screen.
fn world_position(uv: vec2<f32>, depth: f32) -> vec3<f32> {
    let w = view.world_from_clip * vec4(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, depth, 1.0);
    return w.xyz / w.w;
}

// Where the light of a probe mostly comes from: its radiance is taken as `1 + lean · direction`
// times its mean. `sum` and `moment` are the light of the rays and the same with their
// directions; they went over the hemisphere of `normal`, or all around where it is zero.
fn lean_of(sum: f32, moment: vec3<f32>, normal: vec3<f32>) -> vec3<f32> {
    if sum <= 1e-9 {
        return vec3(0.0);
    }
    let mean = moment / sum;
    var lean = 3.0 * mean;
    if dot(normal, normal) >= 0.5 {
        // An even light over the hemisphere alone gives a mean direction too, half the normal:
        // what is more or less than that is the lean along it.
        let up = dot(mean, normal);
        let held = clamp(up, 1.0 / 3.0, 5.0 / 9.0);
        let along = (held - 0.5) / (1.0 / 3.0 - 0.5 * held);
        lean = normal * along + (mean - normal * up) * 3.0 * (1.0 + 0.5 * along);
    }
    return lean / max(length(lean), 1.0);
}

// The light of the screen probes, averaged over some frames: each probe looks for itself where
// its surface was.
@compute @workgroup_size(8, 8, 1)
fn light(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(light_out);
    if any(id.xy >= size) {
        return;
    }
    let index = id.y * size.x + id.x;
    let probe = probes[index];
    let depth = probe.position.w;
    if depth <= 0.0 {
        textureStore(light_out, vec2<i32>(id.xy), vec4(0.0, 0.0, 0.0, -1.0));
        return;
    }
    // The luminance, as L00, L1-1, L10, L11 (y, z, x).
    let sh = probe_sh[index * SH_STRIDE] * 0.2126 + probe_sh[index * SH_STRIDE + 1u] * 0.7152 + probe_sh[index * SH_STRIDE + 2u] * 0.0722;
    var lean = lean_of(sh.x / 0.282095, sh.wyz / 0.488603, probe.normal.xyz);
    if params.counts.z == 1u {
        let packed = bitcast<u32>(probe.normal.w);
        let pixel = vec2(packed & 0xFFFFu, packed >> 16u);
        let screen = vec2<f32>(textureDimensions(depth_buffer));
        let before = vec2<f32>(pixel) + 0.5 - textureLoad(motion_vectors, vec2<i32>(pixel), 0).xy * screen;
        if all(before >= vec2(0.0)) && all(before < screen) {
            let old = textureLoad(light_in, vec2<i32>(before) / i32(TILE), 0);
            if old.w > 0.0 && abs(old.w - depth) < 0.1 * depth {
                lean = mix(old.xyz, lean, NEW_LIGHT);
            }
        }
    }
    textureStore(light_out, vec2<i32>(id.xy), vec4(lean, depth));
}

// The same at a pixel, from the four probes around it that are at its depth.
fn lean_at(pixel: vec2<u32>, linear_depth: f32) -> vec3<f32> {
    if params.counts.y == 0u {
        return vec3(0.0);
    }
    let size = vec2<i32>(textureDimensions(light_in));
    let f = (vec2<f32>(pixel) + 0.5) / f32(TILE) - 0.5;
    let base = vec2<i32>(floor(f));
    let part = f - floor(f);
    var lean = vec3(0.0);
    var total = 0.0;
    for (var k = 0; k < 4; k++) {
        let o = vec2(k & 1, k >> 1u);
        let probe = textureLoad(light_in, clamp(base + o, vec2(0), size - 1), 0);
        if probe.w <= 0.0 {
            continue;
        }
        let bilinear = select(1.0 - part.x, part.x, o.x == 1) * select(1.0 - part.y, part.y, o.y == 1) + 1e-3;
        let apart = (probe.w - linear_depth) / linear_depth;
        let weight = bilinear * (exp2(-300.0 * apart * apart) + 1e-4);
        lean += probe.xyz * weight;
        total += weight;
    }
    return lean / max(total, 1e-9);
}

// Metres from the axis between `a` and `b`.
fn axis_distance(a: vec3<f32>, b: vec3<f32>, p: vec3<f32>) -> f32 {
    let axis = b - a;
    let square = dot(axis, axis);
    return distance(p, a + axis * select(0.0, saturate(dot(p - a, axis) / max(square, 1e-8)), square > 1e-8));
}

struct Hidden {
    // The share of an even light from the hemisphere of the normal, weighted by the cosine.
    share: f32,
    // Where the capsule stands.
    toward: vec3<f32>,
    // 1 where the surface is the skin or the clothes of this limb: right in front of it, or inside.
    own: f32,
};

// What one capsule hides from a surface: exact for a long thin limb, and its round end counts as
// the ball nearest to the surface.
fn hides(a: vec3<f32>, b: vec3<f32>, r: f32, p: vec3<f32>, n: vec3<f32>) -> Hidden {
    let axis = b - a;
    let d = a - p;
    let size = length(axis);
    let u = select(vec3(0.0), axis / max(size, 1e-4), size > 1e-4);
    let along = dot(d, u);
    let nearest = d + u * clamp(-along, 0.0, size);
    let l = max(length(nearest), 1e-4);
    let to_nearest = nearest / l;
    let facing = dot(n, to_nearest);
    let off = 4.0 * l / r;
    let own = max(saturate(-4.0 * facing) * saturate(6.0 - off), saturate(4.0 - off));
    let ball = Hidden(max(facing, 0.0) * min(r * r / (l * l), 1.0), to_nearest, own);
    if size <= 1e-4 {
        return ball;
    }
    let across = d - along * u;
    let h = max(length(across), r);
    let above = dot(n, across);
    let rise = dot(n, u);
    var low = along - 0.5 * r;
    var high = along + size + 0.5 * r;
    // Only what is above the horizon of the surface.
    if rise > 1e-4 {
        low = max(low, -above / rise);
    } else if rise < -1e-4 {
        high = min(high, -above / rise);
    } else if above <= 0.0 {
        return ball;
    }
    if high <= low {
        return ball;
    }
    let h2 = h * h;
    let ql = h2 + low * low;
    let qh = h2 + high * high;
    let slab = (above * ((high / qh - low / ql) + (atan(high / h) - atan(low / h)) / h) / h2 + rise * (1.0 / ql - 1.0 / qh)) * r * h / PI;
    // Between its nearest point, that hides the most, and the middle of what is seen of it.
    let middle = across + u * (0.5 * (low + high));
    let between = to_nearest + middle / max(length(middle), 1e-4);
    let toward = select(to_nearest, between / max(length(between), 1e-4), length(between) > 1e-4);
    return Hidden(saturate(max(slab, ball.share)), toward, own);
}

// The share of the light that goes with it, when the light leans.
fn share_of_light(hidden: Hidden, n: vec3<f32>, lean: vec3<f32>) -> f32 {
    return saturate(hidden.share * max(1.0 + dot(lean, hidden.toward), 0.0) / (1.0 + dot(lean, n) * 2.0 / 3.0));
}

// How much of the light gets past one body.
fn open_past(body: Body, p: vec3<f32>, n: vec3<f32>, lean: vec3<f32>) -> f32 {
    let away = axis_distance(body.a.xyz, body.b.xyz, p);
    let x = saturate((away - body.a.w) / body.reach);
    let strength = body.strength * (1.0 - x * x) * (1.0 - x * x);
    if strength <= 0.0 {
        return 1.0;
    }
    // From afar one capsule hides as much as all the limbs.
    let far = saturate((away - body.start) * 2.0 / body.start);
    var open = 1.0;
    if far < 1.0 {
        var own = 0.0;
        for (var i = body.first; i < body.end; i++) {
            let capsule = shadow.capsules[i];
            let hidden = hides(capsule.a.xyz, capsule.b.xyz, capsule.a.w, p, n);
            open *= 1.0 - strength * share_of_light(hidden, n, lean);
            own = max(own, hidden.own);
        }
        // A capsule around loose clothes reaches past the limb: in full, an arm would leave a
        // black stain on its own coat.
        open = mix(open, 1.0, own * (1.0 - params.values.x));
    }
    if far > 0.0 {
        let hidden = hides(body.a.xyz, body.b.xyz, body.b.w, p, n);
        open = mix(open, 1.0 - strength * share_of_light(hidden, n, lean), far);
    }
    return open;
}

// The depths of a tile of 8×8 pixels and the bodies whose shadow gets to it: a tile far from
// everybody costs the reading of its depth.
var<workgroup> nearest_depth: atomic<u32>;
// (Of all the bits turned over, so that the largest is that of the farthest.)
var<workgroup> farthest_depth: atomic<u32>;
var<workgroup> reached: array<atomic<u32>, 2>;

@compute @workgroup_size(8, 8, 1)
fn shade(
    @builtin(global_invocation_id) id: vec3<u32>,
    @builtin(workgroup_id) tile: vec3<u32>,
    @builtin(local_invocation_index) thread: u32,
) {
    let size_u = textureDimensions(depth_buffer);
    let size = vec2<f32>(size_u);
    let inside = all(id.xy < size_u);
    var depth = 0.0;
    if inside {
        depth = textureLoad(depth_buffer, vec2<i32>(id.xy), 0);
    }
    if depth > 0.0 {
        // (Of two positive numbers the larger has the larger bits.)
        atomicMax(&nearest_depth, bitcast<u32>(depth));
        atomicMax(&farthest_depth, NO_BITS - bitcast<u32>(depth));
    }
    workgroupBarrier();
    // A thread for each body: there are as many as there can be.
    let nearest = atomicLoad(&nearest_depth);
    if thread < min(params.counts.x, MOST_BODIES) && nearest != 0u {
        // The ball around what the tile shows.
        let depths = vec2(bitcast<f32>(nearest), bitcast<f32>(NO_BITS - atomicLoad(&farthest_depth)));
        var corners: array<vec3<f32>, 8>;
        var center = vec3(0.0);
        for (var k = 0u; k < 8u; k++) {
            let at = min(vec2<f32>((tile.xy + vec2(k & 1u, (k >> 1u) & 1u)) * 8u), size);
            corners[k] = world_position(at / size, select(depths.x, depths.y, k >= 4u));
            center += corners[k] / 8.0;
        }
        var radius = 0.0;
        for (var k = 0u; k < 8u; k++) {
            radius = max(radius, distance(center, corners[k]));
        }
        let body = shadow.bodies[thread];
        if axis_distance(body.a.xyz, body.b.xyz, center) < body.a.w + body.reach + radius {
            atomicOr(&reached[thread / 32u], 1u << (thread % 32u));
        }
    }
    workgroupBarrier();
    if !inside {
        return;
    }
    let bodies = vec2(atomicLoad(&reached[0]), atomicLoad(&reached[1]));
    var open = 1.0;
    if depth > 0.0 && any(bodies != vec2(0u)) {
        let p = world_position((vec2<f32>(id.xy) + 0.5) / size, depth);
        let packed = textureLoad(gbuffer, vec2<i32>(id.xy), 0).w;
        let n = octahedral_decode_unorm(vec2(f32(packed & 0xFFFu), f32((packed >> 12u) & 0xFFFu)) / 4095.0);
        let lean = lean_at(id.xy, view.clip_from_view[3][2] / depth);
        for (var word = 0u; word < 2u; word++) {
            var bits = bodies[word];
            while bits != 0u {
                let body = word * 32u + firstTrailingBit(bits);
                bits &= bits - 1u;
                open *= open_past(shadow.bodies[body], p, n, lean);
            }
        }
    }
    textureStore(open_out, vec2<i32>(id.xy), vec4(open, 0.0, 0.0, 0.0));
}
