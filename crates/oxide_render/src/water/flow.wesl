// Shallow-water Flow solver on the GPU (`water/flow_gpu.rs`, `docs/water.md`).
//
// Each texel of `state` (`rgba32float`) stores:
//   x = surface height (bed + depth, m)
//   y = water depth (m)
//   z = velocity x (m/s)
//   w = velocity y (m/s)
// `bed` (`r32float`) stores bed height (m).
// `foam` (`r16float`) stores surface foam (0–1).
//
// One substep runs two compute dispatches ping-ponging `state_a <-> state_b`:
// 1. `step_velocity`: semi-Lagrangian velocity advection, surface-slope gravity
//    acceleration (clamped at dry banks), Manning bed friction, modifiers
//    (Source/Force/Obstacle), and border conditions.
// 2. `step_depth`: upwind flux integration with outflow limiting (depth never
//    goes negative), Source/Drain/Level modifiers, foam generation/advection/decay.

const GRAVITY: f32 = 9.81;
const DRY: f32 = 0.001;
const MAX_MODIFIERS: u32 = 16u;

struct FlowParams {
    // width, height, modifier_count, borders packed (back|front<<2|left<<4|right<<6)
    dims: vec4<u32>,
    // origin x, origin y, cell size (m), dt (s)
    grid: vec4<f32>,
    // roughness (Manning), max_speed (m/s), foam_rate, foam_decay (s)
    settings: vec4<f32>,
}

// Modifier packed as two vec4s:
//   a: center.x, center.y, radius (or half.x for Obstacle), kind (0=Source,1=Drain,2=Level,3=Force,4=Obstacle)
//   b: vx/ax/rate, vy/ay/level, rate/head/seconds, angle/half.y
struct GpuModifier {
    a: vec4<f32>,
    b: vec4<f32>,
}

@group(0) @binding(0) var<uniform> params: FlowParams;
@group(0) @binding(1) var<uniform> modifiers: array<GpuModifier, 16>;
@group(0) @binding(2) var bed_tex: texture_2d<f32>;
@group(0) @binding(3) var state_in: texture_2d<f32>;
@group(0) @binding(4) var foam_in: texture_2d<f32>;
@group(0) @binding(5) var state_out: texture_storage_2d<rgba32float, write>;
@group(0) @binding(6) var foam_out: texture_storage_2d<r16float, write>;

fn load_state(p: vec2<i32>) -> vec4<f32> {
    let top = vec2<i32>(i32(params.dims.x) - 1, i32(params.dims.y) - 1);
    return textureLoad(state_in, clamp(p, vec2<i32>(0), top), 0);
}

fn load_bed(p: vec2<i32>) -> f32 {
    let top = vec2<i32>(i32(params.dims.x) - 1, i32(params.dims.y) - 1);
    return textureLoad(bed_tex, clamp(p, vec2<i32>(0), top), 0).r;
}

fn load_foam(p: vec2<i32>) -> f32 {
    let top = vec2<i32>(i32(params.dims.x) - 1, i32(params.dims.y) - 1);
    return textureLoad(foam_in, clamp(p, vec2<i32>(0), top), 0).r;
}

fn sample_vel(pos: vec2<f32>) -> vec2<f32> {
    let top = vec2<f32>(f32(params.dims.x - 1u), f32(params.dims.y - 1u));
    let p = clamp(pos, vec2<f32>(0.0), top);
    let b = vec2<i32>(floor(p));
    let f = p - floor(p);
    let a00 = load_state(b).zw;
    let a10 = load_state(b + vec2<i32>(1, 0)).zw;
    let a01 = load_state(b + vec2<i32>(0, 1)).zw;
    let a11 = load_state(b + vec2<i32>(1, 1)).zw;
    return mix(mix(a00, a10, f.x), mix(a01, a11, f.x), f.y);
}

fn sample_foam_linear(pos: vec2<f32>) -> f32 {
    let top = vec2<f32>(f32(params.dims.x - 1u), f32(params.dims.y - 1u));
    let p = clamp(pos, vec2<f32>(0.0), top);
    let b = vec2<i32>(floor(p));
    let f = p - floor(p);
    let a00 = load_foam(b);
    let a10 = load_foam(b + vec2<i32>(1, 0));
    let a01 = load_foam(b + vec2<i32>(0, 1));
    let a11 = load_foam(b + vec2<i32>(1, 1));
    return mix(mix(a00, a10, f.x), mix(a01, a11, f.x), f.y);
}

fn border_kind(side: u32) -> u32 {
    return (params.dims.w >> (side * 2u)) & 3u;
}

// ---------------------------------------------------------------------------
// Pass 1: Semi-Lagrangian velocity advection, pressure gradient, friction.

@if(VELOCITY)
@compute @workgroup_size(8, 8, 1)
fn step_velocity(@builtin(global_invocation_id) id: vec3<u32>) {
    if id.x >= params.dims.x || id.y >= params.dims.y {
        return;
    }
    let p = vec2<i32>(id.xy);
    let s = load_state(p);
    let bed = load_bed(p);
    let depth = s.y;
    let cell = params.grid.z;
    let dt = params.grid.w;
    let foam_here = load_foam(p);

    if depth <= DRY {
        textureStore(state_out, p, vec4<f32>(bed, 0.0, 0.0, 0.0));
        textureStore(foam_out, p, vec4<f32>(foam_here * exp(-dt / max(params.settings.w, 0.2)), 0.0, 0.0, 0.0));
        return;
    }

    // 1. Semi-Lagrangian advection of velocity.
    let back = vec2<f32>(f32(id.x), f32(id.y)) - s.zw * (dt / cell);
    var v = sample_vel(back);

    // 2. Surface slope acceleration (no climbing dry banks).
    let sx_p = load_state(p + vec2<i32>(1, 0));
    let sx_n = load_state(p - vec2<i32>(1, 0));
    let sy_p = load_state(p + vec2<i32>(0, 1));
    let sy_n = load_state(p - vec2<i32>(0, 1));
    let h = s.x;
    let hx_p = select(h, sx_p.x, sx_p.y > DRY || sx_p.x < h);
    let hx_n = select(h, sx_n.x, sx_n.y > DRY || sx_n.x < h);
    let hy_p = select(h, sy_p.x, sy_p.y > DRY || sy_p.x < h);
    let hy_n = select(h, sy_n.x, sy_n.y > DRY || sy_n.x < h);
    let grad = vec2<f32>(hx_p - hx_n, hy_p - hy_n) / (2.0 * cell);
    v -= GRAVITY * grad * dt;

    // 3. Modifiers (Force, Obstacle push).
    let world = params.grid.xy + vec2<f32>(f32(id.x), f32(id.y)) * cell;
    let count = min(params.dims.z, MAX_MODIFIERS);
    for (var i = 0u; i < count; i++) {
        let m = modifiers[i];
        let kind = u32(m.a.w + 0.5);
        if kind == 3u {
            // Force
            let d = length(world - m.a.xy);
            if d < m.a.z {
                let w = 1.0 - d / max(m.a.z, 1e-4);
                v += m.b.xy * w * dt;
            }
        } else if kind == 4u {
            // Obstacle pushing water away from its footprint
            let d = world - m.a.xy;
            let dist = length(d);
            if dist < m.a.z && dist > 1e-4 {
                let w = 1.0 - dist / max(m.a.z, 1e-4);
                v += (normalize(d) * m.b.z * 3.0 + m.b.xy * 0.5) * w * dt;
            }
        }
    }

    // 4. Manning bed friction & speed clamp.
    let speed = length(v);
    let n = params.settings.x;
    if speed > 1e-4 && n > 0.0 {
        let drag = GRAVITY * n * n * speed / pow(max(depth, 0.05), 1.3333333);
        v *= 1.0 / (1.0 + drag * dt);
    }
    let max_spd = params.settings.y;
    let spd2 = length(v);
    if spd2 > max_spd {
        v *= max_spd / spd2;
    }

    // 5. Closed borders zero normal velocity.
    if id.x == 0u && border_kind(0u) == 0u && v.x < 0.0 { v.x = 0.0; }
    if id.x + 1u == params.dims.x && border_kind(1u) == 0u && v.x > 0.0 { v.x = 0.0; }
    if id.y == 0u && border_kind(2u) == 0u && v.y < 0.0 { v.y = 0.0; }
    if id.y + 1u == params.dims.y && border_kind(3u) == 0u && v.y > 0.0 { v.y = 0.0; }

    textureStore(state_out, p, vec4<f32>(bed + depth, depth, v.x, v.y));
    textureStore(foam_out, p, vec4<f32>(foam_here, 0.0, 0.0, 0.0));
}

// ---------------------------------------------------------------------------
// Pass 2: Upwind depth flux integration, Source/Drain/Level modifiers, foam.

@if(DEPTH)
@compute @workgroup_size(8, 8, 1)
fn step_depth(@builtin(global_invocation_id) id: vec3<u32>) {
    if id.x >= params.dims.x || id.y >= params.dims.y {
        return;
    }
    let p = vec2<i32>(id.xy);
    let s = load_state(p);
    let bed = load_bed(p);
    let cell = params.grid.z;
    let dt = params.grid.w;

    let sx_p = load_state(p + vec2<i32>(1, 0));
    let sx_n = load_state(p - vec2<i32>(1, 0));
    let sy_p = load_state(p + vec2<i32>(0, 1));
    let sy_n = load_state(p - vec2<i32>(0, 1));

    // Face velocities (average of neighbours) & upwind depths.
    var u_r = 0.5 * (s.z + sx_p.z);
    var u_l = 0.5 * (s.z + sx_n.z);
    var v_u = 0.5 * (s.w + sy_p.w);
    var v_d = 0.5 * (s.w + sy_n.w);
    if id.x == 0u && border_kind(0u) == 0u { u_l = 0.0; }
    if id.x + 1u == params.dims.x && border_kind(1u) == 0u { u_r = 0.0; }
    if id.y == 0u && border_kind(2u) == 0u { v_d = 0.0; }
    if id.y + 1u == params.dims.y && border_kind(3u) == 0u { v_u = 0.0; }

    let f_r = u_r * select(sx_p.y, s.y, u_r >= 0.0);
    let f_l = u_l * select(s.y, sx_n.y, u_l >= 0.0);
    let f_u = v_u * select(sy_p.y, s.y, v_u >= 0.0);
    let f_d = v_d * select(s.y, sy_n.y, v_d >= 0.0);

    var depth = max(s.y - ((f_r - f_l) + (f_u - f_d)) * (dt / cell), 0.0);
    var vel = s.zw;

    // Open borders drain outgoing flow cleanly.
    if (id.x == 0u && border_kind(0u) == 1u)
        || (id.x + 1u == params.dims.x && border_kind(1u) == 1u)
        || (id.y == 0u && border_kind(2u) == 1u)
        || (id.y + 1u == params.dims.y && border_kind(3u) == 1u)
    {
        depth *= max(0.0, 1.0 - 2.5 * dt);
    }

    // Modifiers: Source (0), Drain (1), Level (2).
    let world = params.grid.xy + vec2<f32>(f32(id.x), f32(id.y)) * cell;
    let count = min(params.dims.z, MAX_MODIFIERS);
    for (var i = 0u; i < count; i++) {
        let m = modifiers[i];
        let kind = u32(m.a.w + 0.5);
        let d = length(world - m.a.xy);
        if d >= m.a.z {
            continue;
        }
        let area = 3.14159 * max(m.a.z * m.a.z, cell * cell);
        if kind == 0u {
            // Source
            let add = (m.b.z / area) * dt;
            depth += add;
            vel = mix(vel, m.b.xy, saturate(add / max(depth, 0.05)));
        } else if kind == 1u {
            // Drain
            depth = max(depth - (m.b.z / area) * dt, 0.0);
        } else if kind == 2u {
            // Level
            let target_d = max(m.b.y - bed, 0.0);
            let k = saturate(dt / max(m.b.z, 0.1));
            depth = mix(depth, target_d, k);
        }
    }

    if depth <= DRY {
        depth = 0.0;
        vel = vec2<f32>(0.0);
    }

    // Breaking surf, advancing swash tip, and rock/wall slam detection
    // (ported from Zicore/swash `surf.wgsl`, MIT).
    let flux_div = ((f_r - f_l) + (f_u - f_d)) / cell;
    let rise = max(-flux_div, 0.0);
    let celerity = sqrt(GRAVITY * max(depth, 0.03));
    let h_here = bed + depth;
    let hx_p = select(h_here, sx_p.x, sx_p.y > DRY);
    let hx_n = select(h_here, sx_n.x, sx_n.y > DRY);
    let hy_p = select(h_here, sy_p.x, sy_p.y > DRY);
    let hy_n = select(h_here, sy_n.x, sy_n.y > DRY);
    let steep = length(vec2<f32>(hx_p - hx_n, hy_p - hy_n) / (2.0 * cell));
    let breaking = smoothstep(0.10, 0.36, rise / celerity) * smoothstep(0.10, 0.34, steep);

    let speed = length(vel);
    let dry_adj = (sx_p.y <= DRY) || (sx_n.y <= DRY) || (sy_p.y <= DRY) || (sy_n.y <= DRY);
    let swash_tip = select(0.0, smoothstep(0.35, 1.4, speed), dry_adj && depth > DRY);

    // Rock / wall slam: fast flow impacting a higher solid obstacle.
    var slam = 0.0;
    if sx_p.y <= DRY && sx_p.x > h_here && vel.x > 0.3 { slam = max(slam, smoothstep(0.3, 1.8, vel.x)); }
    if sx_n.y <= DRY && sx_n.x > h_here && vel.x < -0.3 { slam = max(slam, smoothstep(0.3, 1.8, -vel.x)); }
    if sy_p.y <= DRY && sy_p.x > h_here && vel.y > 0.3 { slam = max(slam, smoothstep(0.3, 1.8, vel.y)); }
    if sy_n.y <= DRY && sy_n.x > h_here && vel.y < -0.3 { slam = max(slam, smoothstep(0.3, 1.8, -vel.y)); }

    // Foam: upstream advection, faster drainage on dry/thin sand than floating
    // water, plus shedding from breaking rollers, swash tips, and rock slams.
    let back = vec2<f32>(f32(id.x), f32(id.y)) - vel * (dt / cell);
    let decay_s = select(params.settings.w, min(params.settings.w, 2.2), depth < 0.02);
    var foam = sample_foam_linear(back) * exp(-dt / max(decay_s, 0.2));
    let div = abs((u_r - u_l) + (v_u - v_d)) / cell;
    let churn = (
        saturate((speed - 1.8) * 0.22)
        + saturate(div * 0.14)
        + breaking * 2.2
        + swash_tip * 1.4
        + slam * 1.8
    ) * params.settings.z * dt;
    foam = saturate(foam + churn);

    textureStore(state_out, p, vec4<f32>(bed + depth, depth, vel.x, vel.y));
    textureStore(foam_out, p, vec4<f32>(foam, 0.0, 0.0, 0.0));
}
