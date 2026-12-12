//! Gaussian splats: projection, GPU sort and drawing.
//!
//! Per view, every frame:
//! 1. `project`, one dispatch per cloud: deformations, culling, 2D covariance
//!    (EWA), colour with spherical harmonics and optional Patina light. Each
//!    visible splat appends itself to the view's list and counts its depth key
//!    (16 bits, logarithmic in depth) in a histogram.
//! 2. `scan`: one workgroup turns the histogram into offsets and writes the
//!    indirect arguments.
//! 3. `scatter`: each splat takes the next slot of its key: the list is now
//!    back to front (splats with the same key, within 0.03 % of depth, keep
//!    no order).
//! 4. `splat_vertex` / `splat_fragment`: one instanced quad per visible splat,
//!    premultiplied "over" blending, depth test against the scene.

import bevy_render::view::View;
import package::patina::shaders::radiance_cache_lookup::{radiance_cache_level, sample_radiance_cache};

/// `GpuSplat` in `core.rs`.
struct Splat {
    position: vec3<f32>,
    rotation: u32,
    color: vec2<u32>,
    scale: vec2<u32>,
}

/// `GpuCloud` in `render.rs`.
struct Cloud {
    world_from_local: mat4x4<f32>,
    local_from_world: mat4x4<f32>,
    /// xyz centre of the bounds (local), w time in seconds.
    center: vec4<f32>,
    /// rgb tint × intensity, a opacity.
    tint: vec4<f32>,
    /// x size, y lighting, z dissolve.
    shape: vec4<f32>,
    /// x noise (m), y frequency, z speed, w explode (m).
    deform: vec4<f32>,
    /// x twist (rad/m).
    twist: vec4<f32>,
    /// x SH degree used, y SH words per splat in the buffer.
    info: vec4<u32>,
}

/// A visible splat for this view.
struct Projected {
    /// xy centre (NDC), z depth (NDC), w opacity.
    center: vec4<f32>,
    /// f16: first and second axis of the ellipse (NDC), scaled to the cut-off.
    axes: vec2<u32>,
    /// f16: r g | b, cut-off in standard deviations.
    color: vec2<u32>,
}

struct Immediates {
    cloud: u32,
    count: u32,
    groups_x: u32,
    _pad: u32,
}

const KEYS: u32 = 65536u;
const STATE_VISIBLE: u32 = 0u;
/// Indirect arguments: draw (`args[0..4]`), scatter dispatch (`args[4..7]`).
const ARGS_DRAW: u32 = 0u;
const ARGS_DISPATCH: u32 = 4u;
const SCATTER_GROUPS_X: u32 = 32768u;

@group(0) @binding(0) var<uniform> view: View;

@group(1) @binding(0) var<storage, read> splats: array<Splat>;
@group(1) @binding(1) var<storage, read> sh: array<u32>;

@group(2) @binding(0) var<storage, read> clouds: array<Cloud>;
@group(2) @binding(1) var<storage, read_write> projected: array<Projected>;
@group(2) @binding(2) var<storage, read_write> keys: array<u32>;
@group(2) @binding(3) var<storage, read_write> sorted: array<u32>;
@group(2) @binding(4) var<storage, read_write> histogram: array<atomic<u32>>;
@group(2) @binding(5) var<storage, read_write> state: array<atomic<u32>>;
// Only the scan binds the arguments: the scatter is dispatched with them.
@group(3) @binding(0) var<storage, read_write> args: array<u32>;

var<immediate> immediates: Immediates;

// ---------------------------------------------------------------------------
// Helpers.

fn hash(v: u32) -> u32 {
    let s = v * 747796405u + 2891336453u;
    let word = ((s >> ((s >> 28u) + 4u)) ^ s) * 277803737u;
    return (word >> 22u) ^ word;
}

/// `unpack_rotation` in `core.rs`: smallest three, x y z w.
fn unpack_rotation(packed: u32) -> vec4<f32> {
    let largest = packed >> 30u;
    var q = array<f32, 4>(0.0, 0.0, 0.0, 0.0);
    var shift = 20u;
    var sum = 0.0;
    for (var c = 0u; c < 4u; c++) {
        if c == largest {
            continue;
        }
        let unit = f32((packed >> shift) & 1023u) / 1023.0;
        shift -= 10u;
        let v = (unit * 2.0 - 1.0) * 0.70710678;
        q[c] = v;
        sum += v * v;
    }
    q[largest] = sqrt(max(1.0 - sum, 0.0));
    return vec4(q[0], q[1], q[2], q[3]);
}

fn quat_to_mat3(q: vec4<f32>) -> mat3x3<f32> {
    let x = q.x;
    let y = q.y;
    let z = q.z;
    let w = q.w;
    return mat3x3<f32>(
        vec3(1.0 - 2.0 * (y * y + z * z), 2.0 * (x * y + w * z), 2.0 * (x * z - w * y)),
        vec3(2.0 * (x * y - w * z), 1.0 - 2.0 * (x * x + z * z), 2.0 * (y * z + w * x)),
        vec3(2.0 * (x * z + w * y), 2.0 * (y * z - w * x), 1.0 - 2.0 * (x * x + y * y)),
    );
}

fn f16_at(word: u32, index: u32) -> f32 {
    let pair = unpack2x16float(sh[word + (index >> 1u)]);
    return select(pair.x, pair.y, (index & 1u) == 1u);
}

/// Coefficient `c` (band 1 onwards, 0-based) of the splat whose SH words start at `base`.
fn sh_coefficient(base: u32, c: u32) -> vec3<f32> {
    let i = c * 3u;
    return vec3(f16_at(base, i), f16_at(base, i + 1u), f16_at(base, i + 2u));
}

/// The view-dependent part of the colour (bands 1–3), as in the reference 3DGS.
fn sh_color(base: u32, degree: u32, d: vec3<f32>) -> vec3<f32> {
    var result = vec3(0.0);
    if degree == 0u {
        return result;
    }
    let x = d.x;
    let y = d.y;
    let z = d.z;
    let c1 = 0.4886025;
    result += -c1 * y * sh_coefficient(base, 0u) + c1 * z * sh_coefficient(base, 1u) - c1 * x * sh_coefficient(base, 2u);
    if degree == 1u {
        return result;
    }
    let xx = x * x;
    let yy = y * y;
    let zz = z * z;
    result += 1.0925484 * x * y * sh_coefficient(base, 3u)
        - 1.0925484 * y * z * sh_coefficient(base, 4u)
        + 0.3153916 * (2.0 * zz - xx - yy) * sh_coefficient(base, 5u)
        - 1.0925484 * x * z * sh_coefficient(base, 6u)
        + 0.5462742 * (xx - yy) * sh_coefficient(base, 7u);
    if degree == 2u {
        return result;
    }
    result += -0.5900436 * y * (3.0 * xx - yy) * sh_coefficient(base, 8u)
        + 2.8906114 * x * y * z * sh_coefficient(base, 9u)
        - 0.4570458 * y * (4.0 * zz - xx - yy) * sh_coefficient(base, 10u)
        + 0.3731763 * z * (2.0 * zz - 3.0 * xx - 3.0 * yy) * sh_coefficient(base, 11u)
        - 0.4570458 * x * (4.0 * zz - xx - yy) * sh_coefficient(base, 12u)
        + 1.4453057 * z * (xx - yy) * sh_coefficient(base, 13u)
        - 0.5900436 * x * (xx - 3.0 * yy) * sh_coefficient(base, 14u);
    return result;
}

/// A smooth displacement field (sums of sines), about −1..1 per axis.
fn noise_offset(p: vec3<f32>, frequency: f32, t: f32) -> vec3<f32> {
    let q = p * frequency * 6.2831853;
    return vec3(
        sin(q.y * 1.7 + t) + sin(q.z * 2.3 - t * 0.8 + 1.3),
        sin(q.z * 1.9 + t * 1.1 + 2.1) + sin(q.x * 1.3 - t * 0.7 + 0.4),
        sin(q.x * 2.1 + t * 0.9 + 4.2) + sin(q.y * 1.1 - t * 1.2 + 3.3),
    ) * 0.5;
}

fn row(m: mat3x3<f32>, i: u32) -> vec3<f32> {
    return vec3(m[0][i], m[1][i], m[2][i]);
}

// ---------------------------------------------------------------------------
// 1. Projection.

@compute @workgroup_size(256)
fn project(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_index) local: u32) {
    let index = (group.y * immediates.groups_x + group.x) * 256u + local;
    if index >= immediates.count {
        return;
    }
    let cloud = clouds[immediates.cloud];
    let s = splats[index];

    let dissolve = cloud.shape.z;
    if dissolve > 0.0 && f32(hash(index) >> 8u) / 16777216.0 < dissolve {
        return;
    }
    let color_opacity = vec4(unpack2x16float(s.color.x), unpack2x16float(s.color.y));
    let alpha = min(color_opacity.w * cloud.tint.a, 0.99);
    if alpha < 1.0 / 255.0 {
        return;
    }

    // Deformations, in local space.
    let center = cloud.center.xyz;
    var p = s.position;
    let explode = cloud.deform.w;
    if explode != 0.0 {
        let outward = p - center;
        let len = length(outward);
        if len > 1e-5 {
            p += outward / len * explode;
        }
    }
    var twist = mat3x3<f32>(vec3(1.0, 0.0, 0.0), vec3(0.0, 1.0, 0.0), vec3(0.0, 0.0, 1.0));
    if cloud.twist.x != 0.0 {
        // Around Z, the up axis.
        let angle = cloud.twist.x * (p.z - center.z);
        let c = cos(angle);
        let sn = sin(angle);
        twist = mat3x3<f32>(vec3(c, sn, 0.0), vec3(-sn, c, 0.0), vec3(0.0, 0.0, 1.0));
        p = center + twist * (p - center);
    }
    if cloud.deform.x != 0.0 {
        p += noise_offset(p, cloud.deform.y, cloud.center.w * cloud.deform.z) * cloud.deform.x;
    }

    let world = (cloud.world_from_local * vec4(p, 1.0)).xyz;
    let clip = view.clip_from_world * vec4(world, 1.0);
    if clip.w <= 0.0 {
        return;
    }
    let ndc = clip.xyz / clip.w;
    if ndc.z <= 0.0 || ndc.z > 1.0 || any(abs(ndc.xy) > vec2(3.0)) {
        return;
    }

    // Covariance: Σ = (V A R S)(V A R S)ᵀ, projected with the Jacobian.
    let scale = vec3(unpack2x16float(s.scale.x), unpack2x16float(s.scale.y).x) * cloud.shape.x;
    let rotation = quat_to_mat3(unpack_rotation(s.rotation));
    let model = mat3x3<f32>(cloud.world_from_local[0].xyz, cloud.world_from_local[1].xyz, cloud.world_from_local[2].xyz);
    let view3 = mat3x3<f32>(view.view_from_world[0].xyz, view.view_from_world[1].xyz, view.view_from_world[2].xyz);
    let rs = mat3x3<f32>(rotation[0] * scale.x, rotation[1] * scale.y, rotation[2] * scale.z);
    let vars = view3 * model * twist * rs;

    let t = (view.view_from_world * vec4(world, 1.0)).xyz;
    let size = view.viewport.zw;
    let fx = view.clip_from_view[0][0] * size.x * 0.5;
    let fy = view.clip_from_view[1][1] * size.y * 0.5;
    var jacobian: mat3x3<f32>;
    if view.clip_from_view[3][3] == 1.0 {
        jacobian = mat3x3<f32>(vec3(fx, 0.0, 0.0), vec3(0.0, fy, 0.0), vec3(0.0));
    } else {
        let d = -t.z;
        // Clamped as in the reference, so splats at the border do not explode.
        // The x scale is negative in mirrored views (`axes.rs`).
        let lim = 1.3 / vec2(abs(view.clip_from_view[0][0]), view.clip_from_view[1][1]);
        let txy = clamp(t.xy / d, -lim, lim) * d;
        jacobian = mat3x3<f32>(vec3(fx / d, 0.0, 0.0), vec3(0.0, fy / d, 0.0), vec3(fx * txy.x / (d * d), fy * txy.y / (d * d), 0.0));
    }
    let m = jacobian * vars;
    let r0 = row(m, 0u);
    let r1 = row(m, 1u);
    // Low-pass filter of 0.3 px², as the reference.
    let a = dot(r0, r0) + 0.3;
    let b = dot(r0, r1);
    let c = dot(r1, r1) + 0.3;
    let mid = 0.5 * (a + c);
    let radius = sqrt(max(0.25 * (a - c) * (a - c) + b * b, 0.0));
    let l1 = mid + radius;
    let l2 = max(mid - radius, 0.01);
    var v1 = select(vec2(0.0, 1.0), vec2(1.0, 0.0), a >= c);
    if abs(b) > 1e-6 {
        v1 = normalize(vec2(b, l1 - a));
    }
    let v2 = vec2(-v1.y, v1.x);
    // Cut where alpha · gaussian falls below 1/255, at most 3σ.
    let cutoff = min(sqrt(2.0 * log(alpha * 255.0)), 3.0);
    let axis1 = v1 * min(sqrt(l1) * cutoff, 2048.0) / (0.5 * size);
    let axis2 = v2 * min(sqrt(l2) * cutoff, 2048.0) / (0.5 * size);
    let extent = abs(axis1) + abs(axis2);
    if any(abs(ndc.xy) - extent > vec2(1.0)) {
        return;
    }

    // Colour: base + spherical harmonics, in local directions.
    var color = color_opacity.rgb;
    let degree = cloud.info.x;
    if degree > 0u {
        let direction = normalize((cloud.local_from_world * vec4(world - view.world_position, 0.0)).xyz);
        color += sh_color(index * cloud.info.y, degree, direction);
    }
    color = max(color, vec3(0.0)) * cloud.tint.rgb;

    // Patina: the radiance arriving along the splat's thinnest axis, turned
    // towards the camera.
    let lighting = cloud.shape.y;
    if lighting > 0.0 {
        let world_axes = model * twist * rotation;
        var normal = world_axes[0];
        if scale.y < scale.x && scale.y <= scale.z {
            normal = world_axes[1];
        } else if scale.z < scale.x && scale.z < scale.y {
            normal = world_axes[2];
        }
        normal = normalize(normal);
        if dot(normal, view.world_position - world) < 0.0 {
            normal = -normal;
        }
        let level = radiance_cache_level(world);
        if level >= 0 {
            let radiance = sample_radiance_cache(level, world + normal * 0.02, normal);
            color = mix(color, color * radiance.rgb, lighting * radiance.w);
        }
    }

    let slot = atomicAdd(&state[STATE_VISIBLE], 1u);
    projected[slot] = Projected(
        vec4(ndc, alpha),
        vec2(pack2x16float(axis1), pack2x16float(axis2)),
        vec2(pack2x16float(color.rg), pack2x16float(vec2(color.b, cutoff))),
    );
    // Logarithmic in depth: reverse Z puts near/d in ndc.z, so log2 is
    // uniform in log(d). 30 octaves from the near plane, nearer = larger.
    let depth_key = (log2(max(ndc.z, 1e-9)) + 30.0) / 30.0;
    let key = u32(clamp(depth_key, 0.0, 1.0) * f32(KEYS - 1u));
    keys[slot] = key;
    atomicAdd(&histogram[key], 1u);
}

// ---------------------------------------------------------------------------
// 2. Offsets.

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
    // Inclusive scan of the partial sums (Hillis–Steele).
    for (var offset = 1u; offset < 256u; offset <<= 1u) {
        var add = 0u;
        if local >= offset {
            add = partial[local - offset];
        }
        workgroupBarrier();
        partial[local] += add;
        workgroupBarrier();
    }
    var running = partial[local] - sum;
    for (var i = 0u; i < per; i++) {
        let count = atomicLoad(&histogram[start + i]);
        atomicStore(&histogram[start + i], running);
        running += count;
    }
    if local == 0u {
        let visible = atomicLoad(&state[STATE_VISIBLE]);
        args[ARGS_DRAW] = 4u;
        args[ARGS_DRAW + 1u] = visible;
        args[ARGS_DRAW + 2u] = 0u;
        args[ARGS_DRAW + 3u] = 0u;
        let groups = (visible + 255u) / 256u;
        let x = min(groups, SCATTER_GROUPS_X);
        args[ARGS_DISPATCH] = x;
        args[ARGS_DISPATCH + 1u] = select(0u, (groups + x - 1u) / max(x, 1u), x > 0u);
        args[ARGS_DISPATCH + 2u] = 1u;
    }
}

// ---------------------------------------------------------------------------
// 3. Scatter.

@compute @workgroup_size(256)
fn scatter(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_index) local: u32) {
    let index = (group.y * SCATTER_GROUPS_X + group.x) * 256u + local;
    if index >= atomicLoad(&state[STATE_VISIBLE]) {
        return;
    }
    let slot = atomicAdd(&histogram[keys[index]], 1u);
    sorted[slot] = index;
}

// ---------------------------------------------------------------------------
// 4. Drawing.

@group(1) @binding(2) var<storage, read> drawn: array<Projected>;
@group(1) @binding(3) var<storage, read> order: array<u32>;

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    /// Position in the quad, −1..1 on each axis.
    @location(0) corner: vec2<f32>,
    /// rgb colour, a opacity.
    @location(1) color: vec4<f32>,
    @location(2) @interpolate(flat) cutoff: f32,
}

@vertex
fn splat_vertex(@builtin(vertex_index) vertex: u32, @builtin(instance_index) instance: u32) -> VertexOutput {
    let p = drawn[order[instance]];
    let corner = vec2(f32(vertex & 1u), f32(vertex >> 1u)) * 2.0 - 1.0;
    let axis1 = unpack2x16float(p.axes.x);
    let axis2 = unpack2x16float(p.axes.y);
    let rg = unpack2x16float(p.color.x);
    let b_cut = unpack2x16float(p.color.y);
    var out: VertexOutput;
    out.position = vec4(p.center.xy + corner.x * axis1 + corner.y * axis2, p.center.z, 1.0);
    out.corner = corner;
    out.color = vec4(rg, b_cut.x, p.center.w);
    out.cutoff = b_cut.y;
    return out;
}

@fragment
fn splat_fragment(in: VertexOutput) -> @location(0) vec4<f32> {
    let r = dot(in.corner, in.corner) * in.cutoff * in.cutoff;
    let alpha = in.color.a * exp(-0.5 * r);
    if alpha < 1.0 / 255.0 {
        discard;
    }
    return vec4(in.color.rgb * alpha, alpha);
}
