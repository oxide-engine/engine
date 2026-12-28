// Compresses the pages drawn on the GPU: BC7 for the colour, BC5 for the pairs of values.
// The blocks go to a buffer, laid out as the drawn texture is, and are copied from there to
// the atlas (`compress.rs`): no shader can write a compressed texture.

@group(0) @binding(0) var color_page: texture_2d<f32>;
@group(0) @binding(1) var normal_page: texture_2d<f32>;
@group(0) @binding(2) var surface_page: texture_2d<f32>;
@group(0) @binding(3) var<storage, read_write> blocks: array<vec4<u32>>;

// Blocks per side of the drawn texture (`SCRATCH_BLOCKS` in `compress.rs`).
const SIDE: u32 = 272u;

// ---------------------------------------------------------------------------
// BC7, mode 6: two colours with alpha, of seven bits and a shared low bit, and sixteen
// steps between them. It is the mode that serves smooth and noisy pictures best with a
// single search.

struct Ends {
    a: vec4<f32>,
    b: vec4<f32>,
}

// The nearest colour that an end can have, from 0 to 255, and its low bit.
struct End {
    bits: vec4<u32>,
    low: u32,
    value: vec4<f32>,
}

fn nearest_end(color: vec4<f32>) -> End {
    var best: End;
    var least = 1e20;
    for (var low = 0u; low < 2u; low++) {
        let bits = clamp(round((color - f32(low)) * 0.5), vec4<f32>(0.0), vec4<f32>(127.0));
        let value = bits * 2.0 + f32(low);
        let off = value - color;
        let error = dot(off, off);
        if error < least {
            least = error;
            best = End(vec4<u32>(bits), low, value);
        }
    }
    return best;
}

fn bc7(texels: ptr<function, array<vec4<f32>, 16>>) -> vec4<u32> {
    var middle = vec4<f32>(0.0);
    var low = vec4<f32>(255.0);
    var high = vec4<f32>(0.0);
    for (var i = 0u; i < 16u; i++) {
        let texel = (*texels)[i];
        middle += texel;
        low = min(low, texel);
        high = max(high, texel);
    }
    middle /= 16.0;
    // The line along which the colours change most.
    var xx = mat4x4<f32>();
    for (var i = 0u; i < 16u; i++) {
        let off = (*texels)[i] - middle;
        xx[0] += off * off.x;
        xx[1] += off * off.y;
        xx[2] += off * off.z;
        xx[3] += off * off.w;
    }
    var axis = high - low;
    for (var i = 0u; i < 4u; i++) {
        let next = xx * axis;
        let length = max(max(abs(next.x), abs(next.y)), max(abs(next.z), abs(next.w)));
        if length < 1e-6 {
            break;
        }
        axis = next / length;
    }
    let square = dot(axis, axis);
    var ends = Ends(middle, middle);
    if square > 1e-12 {
        axis /= sqrt(square);
        var least = 1e9;
        var most = -1e9;
        for (var i = 0u; i < 16u; i++) {
            let at = dot((*texels)[i] - middle, axis);
            least = min(least, at);
            most = max(most, at);
        }
        ends.a = clamp(middle + axis * least, vec4<f32>(0.0), vec4<f32>(255.0));
        ends.b = clamp(middle + axis * most, vec4<f32>(0.0), vec4<f32>(255.0));
    }

    // With the steps chosen, the two colours that leave the least error.
    var a2 = 0.0;
    var ab = 0.0;
    var b2 = 0.0;
    var at = vec4<f32>(0.0);
    var bt = vec4<f32>(0.0);
    let across = ends.b - ends.a;
    let span = dot(across, across);
    if span > 1.0 {
        for (var i = 0u; i < 16u; i++) {
            let t = round(saturate(dot((*texels)[i] - ends.a, across) / span) * 15.0) / 15.0;
            let s = 1.0 - t;
            a2 += s * s;
            ab += s * t;
            b2 += t * t;
            at += (*texels)[i] * s;
            bt += (*texels)[i] * t;
        }
        let det = a2 * b2 - ab * ab;
        if abs(det) > 1e-4 {
            ends.a = clamp((at * b2 - bt * ab) / det, vec4<f32>(0.0), vec4<f32>(255.0));
            ends.b = clamp((bt * a2 - at * ab) / det, vec4<f32>(0.0), vec4<f32>(255.0));
        }
    }

    var first = nearest_end(ends.a);
    var second = nearest_end(ends.b);
    let line = second.value - first.value;
    let length = max(dot(line, line), 1e-6);
    var steps = array<u32, 16>();
    for (var i = 0u; i < 16u; i++) {
        steps[i] = u32(round(saturate(dot((*texels)[i] - first.value, line) / length) * 15.0));
    }
    // The first step is written without its high bit, which has to be 0.
    if steps[0] > 7u {
        let other = first;
        first = second;
        second = other;
        for (var i = 0u; i < 16u; i++) {
            steps[i] = 15u - steps[i];
        }
    }

    // 7 bits of mode, 8 values of 7 bits, 2 low bits, 63 bits of steps.
    let r = vec2<u32>(first.bits.r, second.bits.r);
    let g = vec2<u32>(first.bits.g, second.bits.g);
    let b = vec2<u32>(first.bits.b, second.bits.b);
    let a = vec2<u32>(first.bits.a, second.bits.a);
    var out = vec4<u32>(0u);
    out.x = 64u | (r.x << 7u) | (r.y << 14u) | (g.x << 21u) | (g.y << 28u);
    out.y = (g.y >> 4u) | (b.x << 3u) | (b.y << 10u) | (a.x << 17u) | (a.y << 24u) | (first.low << 31u);
    out.z = second.low | (steps[0] << 1u);
    for (var i = 1u; i < 8u; i++) {
        out.z |= steps[i] << (i * 4u);
    }
    for (var i = 8u; i < 16u; i++) {
        out.w |= steps[i] << (i * 4u - 32u);
    }
    return out;
}

// ---------------------------------------------------------------------------
// BC5: two values, each with its own two ends and eight steps.

fn bc4(values: ptr<function, array<f32, 16>>) -> vec2<u32> {
    var low = 255.0;
    var high = 0.0;
    for (var i = 0u; i < 16u; i++) {
        low = min(low, (*values)[i]);
        high = max(high, (*values)[i]);
    }
    let top = u32(round(high));
    let bottom = u32(round(low));
    var out = vec2<u32>(top | (bottom << 8u), 0u);
    if top == bottom {
        return out;
    }
    let span = f32(top) - f32(bottom);
    for (var i = 0u; i < 16u; i++) {
        let k = u32(round(saturate((f32(top) - (*values)[i]) / span) * 7.0));
        // The ends come first, then the steps between them.
        var step = k + 1u;
        if k == 0u {
            step = 0u;
        } else if k == 7u {
            step = 1u;
        }
        let at = 16u + i * 3u;
        if at < 32u {
            out.x |= step << at;
            if at > 29u {
                out.y |= step >> (32u - at);
            }
        } else {
            out.y |= step << (at - 32u);
        }
    }
    return out;
}

fn bc5(page: texture_2d<f32>, corner: vec2<u32>) -> vec4<u32> {
    var x = array<f32, 16>();
    var y = array<f32, 16>();
    for (var i = 0u; i < 16u; i++) {
        let texel = textureLoad(page, corner + vec2<u32>(i & 3u, i >> 2u), 0).rg * 255.0;
        x[i] = texel.x;
        y[i] = texel.y;
    }
    return vec4<u32>(bc4(&x), bc4(&y));
}

@compute @workgroup_size(8, 8)
fn compress(@builtin(global_invocation_id) id: vec3<u32>) {
    if id.x >= SIDE || id.y >= SIDE {
        return;
    }
    let corner = id.xy * 4u;
    var texels = array<vec4<f32>, 16>();
    for (var i = 0u; i < 16u; i++) {
        texels[i] = textureLoad(color_page, corner + vec2<u32>(i & 3u, i >> 2u), 0) * 255.0;
    }
    let at = id.y * SIDE + id.x;
    let part = SIDE * SIDE;
    blocks[at] = bc7(&texels);
    blocks[at + part] = bc5(normal_page, corner);
    blocks[at + part * 2u] = bc5(surface_page, corner);
}
