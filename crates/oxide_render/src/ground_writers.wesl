// What is drawn over the layers of the terrain in the pages of its virtual texture
// (`ground_writers.rs`): decals, roads, meshes. A module of its own for the ones made of
// textures; the ones with a graph material have the functions of the graph in place of what
// comes after `textures`.

struct WriterGround {
    world_from_local: mat4x4<f32>,
    local_from_world: mat4x4<f32>,
}

// A page that is being drawn.
struct WriterPage {
    // The corner of its cell in the textures that are drawn, in texels.
    corner: vec2<f32>,
    // The texel in that corner, counted from the origin of the terrain.
    first: vec2<i32>,
    // Metres per texel, and texels per side of the textures.
    texel: f32,
    side: f32,
    // How far who looks at it is.
    distance: f32,
    unused: f32,
}

struct Writer {
    // Metres in which it fades at its border, and how ragged the border is (0 to 1).
    falloff: f32,
    ragged: f32,
    opacity: f32,
    // The place in the depth: what is drawn later is always in front, and of a mesh what is
    // higher.
    rank: f32,
    step: f32,
    low: f32,
    height: f32,
    unused: f32,
}

@group(0) @binding(0) var<uniform> writer_ground: WriterGround;
@group(0) @binding(1) var<storage, read> writer_pages: array<WriterPage>;
var<immediate> writer: Writer;

struct WriterVertex {
    // In the space of the terrain.
    @location(0) position: vec3<f32>,
    // Metres from the border.
    @location(1) edge: f32,
    @location(2) uv: vec2<f32>,
    @location(3) normal: vec3<f32>,
    @location(4) tangent: vec4<f32>,
    @location(5) color: vec4<f32>,
    @builtin(instance_index) page: u32,
}

struct WriterPixel {
    @builtin(position) at: vec4<f32>,
    @location(0) position: vec3<f32>,
    @location(1) edge: f32,
    @location(2) uv: vec2<f32>,
    @location(3) normal: vec3<f32>,
    @location(4) tangent: vec4<f32>,
    @location(5) color: vec4<f32>,
    @location(6) @interpolate(flat) page: u32,
}

@vertex
fn writer_vertex(in: WriterVertex) -> WriterPixel {
    let page = writer_pages[in.page];
    let texel = page.corner + (in.position.xy / page.texel - vec2<f32>(page.first));
    let up = saturate((in.position.z - writer.low) / writer.height);
    var out: WriterPixel;
    out.at = vec4<f32>(texel.x / page.side * 2.0 - 1.0, 1.0 - texel.y / page.side * 2.0, writer.rank + up * writer.step, 1.0);
    out.position = in.position;
    out.edge = in.edge;
    out.uv = in.uv;
    out.normal = in.normal;
    out.tangent = in.tangent;
    out.color = in.color;
    out.page = in.page;
    return out;
}

// The alpha is how much of the ground it covers.
struct WriterTexel {
    @location(0) color: vec4<f32>,
    // X and Y, in the space of the terrain.
    @location(1) normal: vec4<f32>,
    // Roughness and occlusion.
    @location(2) surface: vec4<f32>,
}

fn writer_hash(p: vec2<i32>) -> f32 {
    var n = bitcast<u32>(p.x) * 374761393u + bitcast<u32>(p.y) * 668265263u;
    n = (n ^ (n >> 13u)) * 1274126177u;
    return f32((n ^ (n >> 16u)) & 0xffffu) / 65535.0;
}

fn writer_noise(p: vec2<f32>) -> f32 {
    let i = vec2<i32>(floor(p));
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    let low = mix(writer_hash(i), writer_hash(i + vec2<i32>(1, 0)), u.x);
    let high = mix(writer_hash(i + vec2<i32>(0, 1)), writer_hash(i + vec2<i32>(1, 1)), u.x);
    return mix(low, high, u.y);
}

// How much of the ground is covered at a point near the border.
fn writer_cover(in: WriterPixel) -> f32 {
    let lumps = writer_noise(in.position.xy * 1.3) * 0.5 + writer_noise(in.position.xy * 4.1 + 7.7) * 0.3
        + writer_noise(in.position.xy * 13.0 + 3.1) * 0.2;
    let edge = in.edge - lumps * writer.ragged * writer.falloff;
    let falloff = max(writer.falloff * (1.0 - 0.6 * writer.ragged), 1e-4);
    return smoothstep(0.0, falloff, edge) * writer.opacity;
}

fn writer_texel(color: vec3<f32>, normal: vec3<f32>, roughness: f32, occlusion: f32, opacity: f32) -> WriterTexel {
    var up = normalize(normal);
    up = select(up, -up, up.z < 0.0);
    return WriterTexel(
        vec4<f32>(saturate(color), opacity),
        vec4<f32>(up.xy * 0.5 + 0.5, 0.0, opacity),
        vec4<f32>(clamp(roughness, 0.045, 1.0), saturate(occlusion), 0.0, opacity),
    );
}

fn writer_basis(in: WriterPixel) -> mat3x3<f32> {
    let n = normalize(in.normal);
    let t = normalize(in.tangent.xyz - n * dot(n, in.tangent.xyz));
    return mat3x3<f32>(t, cross(n, t) * in.tangent.w, n);
}
//<textures

// `GpuMaterial` in `ground_writers.rs`.
struct WriterMaterial {
    color: vec4<f32>,
    roughness: f32,
    metallic: f32,
    normal_strength: f32,
    // 1: the surface texture has occlusion in red and metallic in blue, 0: only roughness.
    packed: f32,
}

@group(1) @binding(0) var<uniform> writer_material: WriterMaterial;
@group(1) @binding(1) var writer_color: texture_2d<f32>;
@group(1) @binding(2) var writer_normal: texture_2d<f32>;
@group(1) @binding(3) var writer_surface: texture_2d<f32>;
@group(1) @binding(4) var writer_sampler: sampler;

struct WriterLook {
    color: vec4<f32>,
    normal: vec3<f32>,
    // Occlusion, roughness, metallic.
    surface: vec3<f32>,
}

fn writer_look(in: WriterPixel) -> WriterLook {
    var out: WriterLook;
    out.color = textureSample(writer_color, writer_sampler, in.uv) * writer_material.color * in.color;
    let packed_normal = textureSample(writer_normal, writer_sampler, in.uv);
    let xy = (packed_normal.rg * 2.0 - 1.0) * writer_material.normal_strength;
    out.normal = writer_basis(in) * vec3<f32>(xy, sqrt(max(1.0 - dot(xy, xy), 0.01)));
    let surface = textureSample(writer_surface, writer_sampler, in.uv).rgb;
    out.surface = vec3<f32>(
        mix(1.0, surface.r, writer_material.packed),
        surface.g * writer_material.roughness,
        mix(1.0, surface.b, writer_material.packed) * writer_material.metallic,
    );
    out.color.a *= writer_cover(in);
    return out;
}

@fragment
fn writer_fragment(in: WriterPixel) -> WriterTexel {
    let look = writer_look(in);
    return writer_texel(look.color.rgb, look.normal, look.surface.y, look.surface.x, look.color.a);
}

// The metallic, added after `writer_fragment` took away what was there.
@fragment
fn writer_metallic(in: WriterPixel) -> @location(0) vec4<f32> {
    let look = writer_look(in);
    return vec4<f32>(0.0, 0.0, 0.0, saturate(look.surface.z) * look.color.a);
}
