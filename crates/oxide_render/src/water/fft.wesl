// Ocean waves by FFT (see `water/fft.rs`).
//
// Each cascade is a square tile of `size²` samples (size ≤ 256) repeating
// every `lengths[c]` metres. Per frame:
// 1. `spectrum`: the spectrum at time t, h(k, t) = h0(k) e^{-iωt} +
//    conj(h0(-k)) e^{iωt}, and the seven other fields made from it, packed as
//    four complex numbers into two layers of `work` (both outputs of an
//    inverse FFT of X + iY are real: X in the real part, Y in the imaginary):
//      layer 2c:     (height) + i (sideways x)  |  (sideways y) + i (slope x)
//      layer 2c + 1: (slope y) + i (dDx/dx)     |  (dDy/dy) + i (dDx/dy)
// 2. `rows` and `columns`: the inverse FFT along x then y, in workgroup
//    memory, ping-ponging between `work` and `work_b`.
// 3. `assemble`: the displacement (x, y, z, turbulence) and the normals
//    texture (slopes and the stretch of the sideways motion), from the
//    transformed fields. The turbulence is the Jacobian of the sideways
//    motion with a memory (as gasgiant's FFT-Ocean): it drops at once to the
//    Jacobian where the water folds over and climbs back slowly, so the foam
//    of a breaking crest trails behind it. The surface shader sums it over
//    the cascades into foam.
// 4. `keep_foam`: the turbulence goes into `history` for the next frame.
//
// The sample (x, y) of the spectrum is the wave number 2π (x - size/2,
// y - size/2) / length: frequencies centred, so the result is multiplied by
// (-1)^(x+y) after the transform.

const TAU: f32 = 6.283185307;
const GRAVITY: f32 = 9.81;
const MAX_SIZE: u32 = 256u;

struct FftParams {
    // Samples per side, its log2, cascades, free.
    size: vec4<u32>,
    // Side of each cascade's tile, metres.
    lengths: vec4<f32>,
    // Time (s), depth of the water for the dispersion (m), choppiness, scale.
    wave: vec4<f32>,
    // Turbulence: free, free, how fast it climbs back to the Jacobian (per
    // second), seconds since the last frame.
    foam: vec4<f32>,
}

@group(0) @binding(0) var<uniform> params: FftParams;

fn size() -> u32 { return params.size.x; }
fn log2_size() -> u32 { return params.size.y; }

fn mul(a: vec2<f32>, b: vec2<f32>) -> vec2<f32> {
    return vec2<f32>(a.x * b.x - a.y * b.y, a.x * b.y + a.y * b.x);
}

fn conj(a: vec2<f32>) -> vec2<f32> {
    return vec2<f32>(a.x, -a.y);
}

// i·a
fn times_i(a: vec2<f32>) -> vec2<f32> {
    return vec2<f32>(-a.y, a.x);
}

// ---------------------------------------------------------------------------
// 1. Spectrum at time t

@if(SPECTRUM)
@group(0) @binding(1) var h0: texture_2d_array<f32>;
@if(SPECTRUM)
@group(0) @binding(2) var spectrum_out: texture_storage_2d_array<rgba32float, write>;

@if(SPECTRUM)
@compute @workgroup_size(8, 8, 1)
fn spectrum(@builtin(global_invocation_id) id: vec3<u32>) {
    let n = size();
    if id.x >= n || id.y >= n {
        return;
    }
    let cascade = id.z;
    let m = vec2<f32>(f32(id.x) - f32(n / 2u), f32(id.y) - f32(n / 2u));
    let k = m * (TAU / params.lengths[cascade]);
    let length = max(length(k), 1e-6);
    let omega = sqrt(GRAVITY * length * tanh(min(length * params.wave.y, 20.0)));
    let phase = omega * params.wave.x;
    let rotation = vec2<f32>(cos(phase), -sin(phase));
    let amplitudes = textureLoad(h0, vec2<i32>(id.xy), i32(cascade), 0);
    // h0(k) e^{-iωt} + conj(h0(-k)) e^{iωt}; the texture holds conj(h0(-k)) already.
    let h = (mul(amplitudes.xy, rotation) + mul(amplitudes.zw, conj(rotation))) * params.wave.w;
    let lambda = params.wave.z;
    let dir = k / length;
    // Fields (see the top): their spectra.
    let height = h;
    let side_x = times_i(h) * (lambda * dir.x);
    let side_y = times_i(h) * (lambda * dir.y);
    let slope_x = times_i(h) * k.x;
    let slope_y = times_i(h) * k.y;
    let dxdx = -h * (lambda * dir.x * k.x);
    let dydy = -h * (lambda * dir.y * k.y);
    let dxdy = -h * (lambda * dir.x * k.y);
    let a = height + times_i(side_x);
    let b = side_y + times_i(slope_x);
    let c = slope_y + times_i(dxdx);
    let d = dydy + times_i(dxdy);
    textureStore(spectrum_out, vec2<i32>(id.xy), i32(2u * cascade), vec4<f32>(a, b));
    textureStore(spectrum_out, vec2<i32>(id.xy), i32(2u * cascade + 1u), vec4<f32>(c, d));
}

// ---------------------------------------------------------------------------
// 2. Inverse FFT along a row or a column (radix 2, in workgroup memory)

@if(FFT)
@group(0) @binding(1) var fft_in: texture_2d_array<f32>;
@if(FFT)
@group(0) @binding(2) var fft_out: texture_storage_2d_array<rgba32float, write>;

@if(FFT)
var<workgroup> line: array<array<vec4<f32>, MAX_SIZE>, 2>;

fn reverse_bits(value: u32, bits: u32) -> u32 {
    return reverseBits(value) >> (32u - bits);
}

// Transforms the line held in `line[0]` (loaded in bit-reversed order);
// returns which of the two buffers holds the result.
@if(FFT)
fn transform(thread: u32) -> u32 {
    let n = size();
    var source = 0u;
    for (var stage = 0u; stage < log2_size(); stage++) {
        let half = 1u << stage;
        let span = half * 2u;
        if thread < n {
            let j = thread % span;
            let even = thread - j + (j % half);
            let odd = even + half;
            // Inverse transform: e^{+2πi j / span}.
            let angle = TAU * f32(j) / f32(span);
            let w = vec2<f32>(cos(angle), sin(angle));
            let e = line[source][even];
            let o = line[source][odd];
            let result = vec4<f32>(e.xy + mul(w, o.xy), e.zw + mul(w, o.zw));
            line[1u - source][thread] = result;
        }
        workgroupBarrier();
        source = 1u - source;
    }
    return source;
}

@if(FFT && ROWS)
@compute @workgroup_size(256, 1, 1)
fn rows(@builtin(local_invocation_id) local: vec3<u32>, @builtin(workgroup_id) group: vec3<u32>) {
    let thread = local.x;
    let row = group.y;
    let layer = group.z;
    let n = size();
    if thread < n {
        line[0][thread] = textureLoad(fft_in, vec2<i32>(i32(reverse_bits(thread, log2_size())), i32(row)), i32(layer), 0);
    }
    workgroupBarrier();
    let at = transform(thread);
    if thread < n {
        textureStore(fft_out, vec2<i32>(i32(thread), i32(row)), i32(layer), line[at][thread]);
    }
}

@if(FFT && !ROWS)
@compute @workgroup_size(256, 1, 1)
fn columns(@builtin(local_invocation_id) local: vec3<u32>, @builtin(workgroup_id) group: vec3<u32>) {
    let thread = local.x;
    let column = group.y;
    let layer = group.z;
    let n = size();
    if thread < n {
        line[0][thread] = textureLoad(fft_in, vec2<i32>(i32(column), i32(reverse_bits(thread, log2_size()))), i32(layer), 0);
    }
    workgroupBarrier();
    let at = transform(thread);
    if thread < n {
        textureStore(fft_out, vec2<i32>(i32(column), i32(thread)), i32(layer), line[at][thread]);
    }
}

// ---------------------------------------------------------------------------
// 3. Displacement, normals and foam

@if(ASSEMBLE)
@group(0) @binding(1) var fields: texture_2d_array<f32>;
@if(ASSEMBLE)
@group(0) @binding(2) var history: texture_2d_array<f32>;
@if(ASSEMBLE)
@group(0) @binding(3) var displacement: texture_storage_2d_array<rgba16float, write>;
@if(ASSEMBLE)
@group(0) @binding(4) var normals: texture_storage_2d_array<rgba16float, write>;

@if(ASSEMBLE)
@compute @workgroup_size(8, 8, 1)
fn assemble(@builtin(global_invocation_id) id: vec3<u32>) {
    let n = size();
    if id.x >= n || id.y >= n {
        return;
    }
    let cascade = i32(id.z);
    let at = vec2<i32>(id.xy);
    let sign = select(1.0, -1.0, ((id.x + id.y) & 1u) == 1u);
    let first = textureLoad(fields, at, 2 * cascade, 0) * sign;
    let second = textureLoad(fields, at, 2 * cascade + 1, 0) * sign;
    // first: (height, side x, side y, slope x); second: (slope y, dDx/dx, dDy/dy, dDx/dy)
    let jacobian = (1.0 + second.y) * (1.0 + second.z) - second.w * second.w;
    // The history holds 10 - turbulence: a fresh (zeroed) texture reads as
    // 10, above any Jacobian, so the first frame takes the Jacobian itself.
    let before = 10.0 - textureLoad(history, at, cascade, 0).r;
    let turbulence = min(jacobian, before + params.foam.w * params.foam.z / max(jacobian, 0.5));
    textureStore(displacement, at, cascade, vec4<f32>(first.y, first.z, first.x, turbulence));
    textureStore(normals, at, cascade, vec4<f32>(first.w, second.x, second.y, second.z));
}

// ---------------------------------------------------------------------------
// 4. Turbulence for the next frame

@if(KEEP_FOAM)
@group(0) @binding(1) var assembled: texture_2d_array<f32>;
@if(KEEP_FOAM)
@group(0) @binding(2) var history_out: texture_storage_2d_array<r32float, write>;

@if(KEEP_FOAM)
@compute @workgroup_size(8, 8, 1)
fn keep_foam(@builtin(global_invocation_id) id: vec3<u32>) {
    if id.x >= size() || id.y >= size() {
        return;
    }
    let turbulence = textureLoad(assembled, vec2<i32>(id.xy), i32(id.z), 0).a;
    textureStore(history_out, vec2<i32>(id.xy), i32(id.z), vec4<f32>(10.0 - turbulence, 0.0, 0.0, 0.0));
}
