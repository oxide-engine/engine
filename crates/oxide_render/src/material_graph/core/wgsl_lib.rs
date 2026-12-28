//! The WGSL support functions of the nodes (noise, triplanar, normals…). Only what the
//! graph uses enters the generated code, with its dependencies.

/// A support function: name, dependencies, source.
pub struct Helper {
    pub name: &'static str,
    pub deps: &'static [&'static str],
    pub source: &'static str,
}

pub fn find(name: &str) -> Option<&'static Helper> {
    HELPERS.iter().find(|h| h.name == name)
}

/// The source of the required helpers, dependencies first, without duplicates.
pub fn collect(names: impl IntoIterator<Item = &'static str>) -> String {
    fn visit(name: &'static str, done: &mut Vec<&'static str>, out: &mut String) {
        if done.contains(&name) {
            return;
        }
        done.push(name);
        let Some(helper) = find(name) else { return };
        for dep in helper.deps {
            visit(dep, done, out);
        }
        out.push_str(helper.source.trim_matches('\n'));
        out.push_str("\n\n");
    }
    let mut out = String::new();
    let mut done = Vec::new();
    for name in names {
        visit(name, &mut done, &mut out);
    }
    out
}

/// The weather (`crate::weather_shader`) in a material: the bindings are the ones
/// `material_graph::runtime` and `facet::material` fill.
/// The virtual texture of the ground for who has none: the terrain itself, whose layers
/// would read what they are writing, and the checks without a game. The modules of the
/// renderer put [`GROUND_READ`] in its place.
pub const GROUND: &str = r#"
struct oxmat_Ground {
    base_color: vec3<f32>,
    metallic: f32,
    // In the world.
    normal: vec3<f32>,
    roughness: f32,
    occlusion: f32,
    // Metres of the point above the ground.
    above: f32,
    // 0 where there is no ground to read, 1 where there is.
    mask: f32,
}
fn oxmat_ground_read(position: vec3<f32>, mip_bias: f32) -> oxmat_Ground {
    return oxmat_Ground(vec3<f32>(0.0), 0.0, vec3<f32>(0.0, 0.0, 1.0), 1.0, 1.0, 0.0, 0.0);
}"#;

/// What takes the place of `oxmat_ground_read` where the pages can be read
/// (`ground_pages.wesl`).
const GROUND_READ: &str = r#"fn oxmat_ground_read(position: vec3<f32>, mip_bias: f32) -> oxmat_Ground {
    var out = oxmat_Ground(vec3<f32>(0.0), 0.0, vec3<f32>(0.0, 0.0, 1.0), 1.0, 1.0, 0.0, 0.0);
    let across = length(dpdx(position));
    let down = length(dpdy(position));
    if ground.page_levels == 0u || ground.levels < 0.5 {
        return out;
    }
    // As fine as the pixel is on the surface, not on the ground under it: up a wall the
    // ground is always under the same point.
    let pixel = max(min(across, down), max(across, down) / 8.0) * exp2(mip_bias);
    let p = (ground.local_from_world * vec4<f32>(position, 1.0)).xyz;
    let place = ground_place(p.xy, pixel, ground.eye.xy, ground.size, ground.finest, ground.levels);
    let look = ground_surface_at(p.xy, vec2<f32>(pixel, 0.0), vec2<f32>(0.0, pixel));
    out.base_color = look.color;
    out.metallic = look.metallic;
    // Normals go with the inverse transpose.
    out.normal = normalize((vec4<f32>(look.normal, 0.0) * ground.local_from_world).xyz);
    out.roughness = look.roughness;
    out.occlusion = look.occlusion;
    out.above = (p.z - ground_height_at(place)) * length(ground.world_from_local[2].xyz);
    out.mask = look.weight * place.inside;
    return out;
}"#;

/// The imports of [`GROUND_READ`].
pub const GROUND_IMPORTS: &str = "import oxide_render::ground::ground_place;\nimport oxide_render::ground_pages::{ground, ground_surface_at, ground_height_at};\n";

/// The body of a graph that reads the real pages of the ground.
pub fn with_ground(body: &str) -> String {
    let stub = &GROUND[GROUND.find("fn oxmat_ground_read").expect("in the text")..];
    body.replacen(stub, GROUND_READ, 1)
}

/// What the graphs whose textures are virtual read them with (`virtual_texture.wesl`).
const TILES_READ: &str = r#"
@group(OXMAT_GROUP) @binding(119) var<uniform> oxmat_virtual: array<vec4<u32>, 2>;
fn oxmat_sample(slot: u32, clamped: bool, t: texture_2d<f32>, s: sampler, uv: vec2<f32>, bias: f32) -> vec4<f32> {
    let index = oxmat_virtual[slot >> 2u][slot & 3u];
    if index == 0u {
        return textureSampleBias(t, s, uv, bias);
    }
    let sharper = exp2(bias);
    return vt_sample(index, vec2<bool>(clamped), t, s, uv, dpdx(uv) * sharper, dpdy(uv) * sharper);
}
"#;

/// The imports of [`with_tiles`].
pub const TILES_IMPORTS: &str =
    "import oxide_render::virtual_texture::virtual_texture::{vt_asking, vt_asks, vt_sample, vt_view, vt_view_color};\n";

/// The helpers that read a texture they are given.
const TILED_HELPERS: [&str; 2] = ["oxmat_triplanar", "oxmat_triplanar_normal"];

/// How the code of a graph reads the texture of a slot, in the ways that work on tiles too.
fn tiled_reads(slot: usize) -> [String; 4] {
    let helper = |name: &str| format!("{name}(oxmat_tex{slot}, ");
    [
        format!("textureSampleBias(oxmat_tex{slot}, oxmat_sampler_repeat, "),
        format!("textureSampleBias(oxmat_tex{slot}, oxmat_sampler_clamp, "),
        helper(TILED_HELPERS[0]),
        helper(TILED_HELPERS[1]),
    ]
}

/// Whether the texture of a slot can be a virtual one: all the graph does with it is
/// sampling it in the fragment. Otherwise it is loaded whole.
pub fn reads_tiles(body: &str, slot: usize) -> bool {
    let name = format!("oxmat_tex{slot}");
    let uses = body.match_indices(&name).filter(|(at, _)| !body[at + name.len()..].starts_with(|c: char| c.is_ascii_digit())).count();
    let tiled: usize = tiled_reads(slot).iter().map(|read| body.matches(read.as_str()).count()).sum();
    // One is the declaration.
    tiled > 0 && uses == tiled + 1
}

/// The body of a graph that can read virtual textures, with their numbers in the binding 119.
pub fn with_tiles(body: &str) -> String {
    let mut out = body.to_owned();
    for slot in 0..super::codegen::MAX_TEXTURES {
        let [repeat, clamp, triplanar, normal] = tiled_reads(slot);
        out = out.replace(&repeat, &format!("oxmat_sample({slot}u, false, oxmat_tex{slot}, oxmat_sampler_repeat, "));
        out = out.replace(&clamp, &format!("oxmat_sample({slot}u, true, oxmat_tex{slot}, oxmat_sampler_clamp, "));
        out = out.replace(&triplanar, &format!("{}({slot}u, oxmat_tex{slot}, ", TILED_HELPERS[0]));
        out = out.replace(&normal, &format!("{}({slot}u, oxmat_tex{slot}, ", TILED_HELPERS[1]));
    }
    for helper in TILED_HELPERS {
        out = out.replace(&format!("fn {helper}(t: "), &format!("fn {helper}(slot: u32, t: "));
    }
    out = out.replace("textureSampleBias(t, s, ", "oxmat_sample(slot, false, t, s, ");
    out + TILES_READ
}

const WEATHER: &str = concat!(
    include_str!("../../weather/types.wgsl"),
    "\n@group(OXMAT_GROUP) @binding(123) var<uniform> oxw_data: OxwData;\n",
    "@group(OXMAT_GROUP) @binding(124) var oxw_map_depth: texture_2d<f32>;\n",
    "@group(OXMAT_GROUP) @binding(125) var<uniform> oxw_map: OxwMap;\n\n",
    include_str!("../../weather/functions.wgsl"),
);

pub const HELPERS: &[Helper] = &[
    Helper { name: "weather", deps: &[], source: WEATHER },
    Helper { name: "ground", deps: &[], source: GROUND },
    Helper {
        name: "mat3",
        deps: &[],
        source: r#"
fn oxmat_mat3(m: mat4x4<f32>) -> mat3x3<f32> {
    return mat3x3<f32>(m[0].xyz, m[1].xyz, m[2].xyz);
}"#,
    },
    // Tangent basis in the fragment: the tangent of the vertex when there is
    // one, otherwise from the derivatives of position and UVs. T goes with U
    // and B against V, as Bevy's tangents do. The two axes of the screen are a
    // left-handed pair in a mirrored view (`axes.rs`): `side` takes it into account.
    Helper {
        name: "tbn_fs",
        deps: &[],
        source: r#"
fn oxmat_tbn(in: OxIn) -> mat3x3<f32> {
    let n = in.world_normal;
    let dp1 = dpdx(in.world_position);
    let dp2 = dpdy(in.world_position);
    let duv1 = dpdx(in.uv0);
    let duv2 = dpdy(in.uv0);
    let dp2perp = cross(dp2, n);
    let dp1perp = cross(n, dp1);
    let t_d = dp2perp * duv1.x + dp1perp * duv2.x;
    let b_d = dp2perp * duv1.y + dp1perp * duv2.y;
    let side = select(-1.0, 1.0, dot(dp1, dp2perp) >= 0.0);
    let inv = side * inverseSqrt(max(max(dot(t_d, t_d), dot(b_d, b_d)), 1e-20));
    let t_v = normalize(in.world_tangent.xyz - n * dot(n, in.world_tangent.xyz) + vec3<f32>(1e-12, 0.0, 0.0));
    let b_v = cross(n, t_v) * in.world_tangent.w;
    let has_tangent = dot(in.world_tangent.xyz, in.world_tangent.xyz) > 1e-8;
    let t = select(t_d * inv, t_v, has_tangent);
    let b = select(-b_d * inv, b_v, has_tangent);
    return mat3x3<f32>(t, b, n);
}"#,
    },
    // There are no derivatives in the vertex stage: the tangent of the vertex,
    // or one along the ground with B pointing up (`right = up × forward`).
    Helper {
        name: "tbn_vs",
        deps: &[],
        source: r#"
fn oxmat_tbn(in: OxIn) -> mat3x3<f32> {
    let n = in.world_normal;
    let has_tangent = dot(in.world_tangent.xyz, in.world_tangent.xyz) > 1e-8;
    let up = select(vec3<f32>(0.0, 0.0, 1.0), vec3<f32>(1.0, 0.0, 0.0), abs(n.z) > 0.99);
    let raw = select(cross(n, up), in.world_tangent.xyz, has_tangent);
    let t = normalize(raw - n * dot(n, raw) + vec3<f32>(1e-12, 0.0, 0.0));
    let w = select(-1.0, in.world_tangent.w, has_tangent);
    return mat3x3<f32>(t, cross(n, t) * w, n);
}"#,
    },
    Helper {
        name: "unpack_normal",
        deps: &[],
        source: r#"
// Two- or three-channel normal map: Z is rebuilt from XY.
fn oxmat_unpack_normal(texel: vec4<f32>, strength: f32) -> vec3<f32> {
    let xy = (texel.xy * 2.0 - vec2<f32>(1.0)) * strength;
    let z = sqrt(max(1.0 - saturate(dot(xy, xy)), 1e-4));
    return normalize(vec3<f32>(xy, z));
}"#,
    },
    Helper {
        name: "blend_normals",
        deps: &[],
        source: r#"
// "Whiteout" blend of two tangent-space normals.
fn oxmat_blend_normals(a: vec3<f32>, b: vec3<f32>) -> vec3<f32> {
    return normalize(vec3<f32>(a.xy + b.xy, a.z * b.z));
}"#,
    },
    Helper {
        name: "triplanar",
        deps: &[],
        source: r#"
// On the walls the picture stands upright (V goes down, against Z); on the
// ground its top is towards +X and its right towards +Y.
fn oxmat_triplanar_weights(normal: vec3<f32>, sharpness: f32) -> vec3<f32> {
    let w = pow(abs(normal), vec3<f32>(max(sharpness, 0.01)));
    return w / max(w.x + w.y + w.z, 1e-5);
}

fn oxmat_triplanar(t: texture_2d<f32>, s: sampler, position: vec3<f32>, normal: vec3<f32>, sharpness: f32, bias: f32) -> vec4<f32> {
    let w = oxmat_triplanar_weights(normal, sharpness);
    let x = textureSampleBias(t, s, vec2<f32>(position.y, -position.z), bias);
    let y = textureSampleBias(t, s, vec2<f32>(position.x, -position.z), bias);
    let z = textureSampleBias(t, s, vec2<f32>(position.y, -position.x), bias);
    return x * w.x + y * w.y + z * w.z;
}"#,
    },
    Helper {
        name: "triplanar_normal",
        deps: &["triplanar", "unpack_normal"],
        source: r#"
// Triplanar normal map (whiteout blending per axis), in world space. Same
// projections as `oxmat_triplanar`: X of the map goes with U, Y against V.
fn oxmat_triplanar_normal(t: texture_2d<f32>, s: sampler, position: vec3<f32>, normal: vec3<f32>, sharpness: f32, strength: f32, bias: f32) -> vec3<f32> {
    let w = oxmat_triplanar_weights(normal, sharpness);
    var nx = oxmat_unpack_normal(textureSampleBias(t, s, vec2<f32>(position.y, -position.z), bias), strength);
    var ny = oxmat_unpack_normal(textureSampleBias(t, s, vec2<f32>(position.x, -position.z), bias), strength);
    var nz = oxmat_unpack_normal(textureSampleBias(t, s, vec2<f32>(position.y, -position.x), bias), strength);
    nx = vec3<f32>(nx.xy + normal.yz, abs(nx.z) * normal.x);
    ny = vec3<f32>(ny.xy + normal.xz, abs(ny.z) * normal.y);
    nz = vec3<f32>(nz.xy + normal.yx, abs(nz.z) * normal.z);
    return normalize(nx.zxy * w.x + ny.xzy * w.y + nz.yxz * w.z);
}"#,
    },
    Helper {
        name: "rotate_uv",
        deps: &[],
        source: r#"
fn oxmat_rotate_uv(uv: vec2<f32>, center: vec2<f32>, angle: f32) -> vec2<f32> {
    let c = cos(angle);
    let s = sin(angle);
    let d = uv - center;
    return vec2<f32>(d.x * c - d.y * s, d.x * s + d.y * c) + center;
}"#,
    },
    Helper {
        name: "flipbook",
        deps: &[],
        source: r#"
// UVs of frame `frame` in a `columns` x `rows` atlas (left to right, top to
// bottom).
fn oxmat_flipbook(uv: vec2<f32>, columns: f32, rows: f32, frame: f32) -> vec2<f32> {
    let c = max(floor(columns), 1.0);
    let r = max(floor(rows), 1.0);
    let total = c * r;
    let index = frame - total * floor(frame / total);
    let cell = vec2<f32>(index - c * floor(index / c), floor(index / c));
    return (fract(uv) + cell) / vec2<f32>(c, r);
}"#,
    },
    Helper {
        name: "fresnel",
        deps: &[],
        source: r#"
fn oxmat_fresnel(normal: vec3<f32>, view: vec3<f32>, exponent: f32, base: f32) -> f32 {
    let f = pow(1.0 - saturate(dot(normalize(normal), view)), max(exponent, 0.0));
    return base + (1.0 - base) * f;
}"#,
    },
    Helper {
        name: "height_normal",
        deps: &["tbn_fs"],
        source: r#"
// Tangent-space normal from a height, with screen-space derivatives
// (Mikkelsen's surface gradient).
fn oxmat_height_normal(in: OxIn, height: f32, strength: f32) -> vec3<f32> {
    let n = in.world_normal;
    let dpx = dpdx(in.world_position);
    let dpy = dpdy(in.world_position);
    let dhx = dpdx(height) * strength;
    let dhy = dpdy(height) * strength;
    let r1 = cross(dpy, n);
    let r2 = cross(n, dpx);
    let det = dot(dpx, r1);
    let gradient = sign(det) * (dhx * r1 + dhy * r2);
    let world = normalize(abs(det) * n - gradient);
    return normalize(world * oxmat_tbn(in));
}"#,
    },
    Helper {
        name: "parallax",
        deps: &["tbn_fs"],
        source: r#"
// Simple parallax (a single step): moves the UVs along the view.
fn oxmat_parallax(in: OxIn, uv: vec2<f32>, height: f32, scale: f32) -> vec2<f32> {
    let view_ts = in.view_dir * oxmat_tbn(in);
    let offset = view_ts.xy / max(view_ts.z, 0.25) * ((height - 0.5) * scale);
    return uv + vec2<f32>(offset.x, -offset.y);
}"#,
    },
    // The mip a texture would be read at with these UVs, for the reads that
    // cannot use derivatives (in a loop).
    Helper {
        name: "texture_lod",
        deps: &[],
        source: r#"
fn oxmat_texture_lod(t: texture_2d<f32>, uv: vec2<f32>) -> f32 {
    let size = vec2<f32>(textureDimensions(t));
    let dx = dpdx(uv) * size;
    let dy = dpdy(uv) * size;
    return max(0.5 * log2(max(max(dot(dx, dx), dot(dy, dy)), 1e-12)), 0.0);
}"#,
    },
    // How many metres one unit of UV covers on the surface, from the screen
    // derivatives (the square root of the area ratio: isotropic).
    Helper {
        name: "metres_per_uv",
        deps: &[],
        source: r#"
fn oxmat_metres_per_uv(in: OxIn, uv: vec2<f32>) -> f32 {
    let area = length(cross(dpdx(in.world_position), dpdy(in.world_position)));
    let duv1 = dpdx(uv);
    let duv2 = dpdy(uv);
    let uv_area = abs(duv1.x * duv2.y - duv1.y * duv2.x);
    return sqrt(area / max(uv_area, 1e-12));
}"#,
    },
    // A world direction in the space of the mesh: the inverse of the 3×3 of
    // `world_from_local` for rotation and scale (no shear), without inverting it.
    Helper {
        name: "local_direction",
        deps: &["mat3"],
        source: r#"
fn oxmat_local_direction(world_from_local: mat4x4<f32>, v: vec3<f32>) -> vec3<f32> {
    let m = oxmat_mat3(world_from_local);
    let squared = vec3<f32>(dot(m[0], m[0]), dot(m[1], m[1]), dot(m[2], m[2]));
    return (transpose(m) * v) / max(squared, vec3<f32>(1e-12));
}"#,
    },
    Helper {
        name: "hash",
        deps: &[],
        source: r#"
fn oxmat_hash1(p: vec3<f32>) -> f32 {
    var q = fract(p * 0.1031);
    q = q + vec3<f32>(dot(q, q.zyx + vec3<f32>(31.32)));
    return fract((q.x + q.y) * q.z);
}

fn oxmat_hash3(p: vec3<f32>) -> vec3<f32> {
    var q = fract(p * vec3<f32>(0.1031, 0.1030, 0.0973));
    q = q + vec3<f32>(dot(q, q.yxz + vec3<f32>(33.33)));
    return fract((q.xxy + q.yxx) * q.zyx);
}"#,
    },
    Helper {
        name: "noise_value",
        deps: &["hash"],
        source: r#"
// Value noise, 0..1.
fn oxmat_noise_value(p: vec3<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (vec3<f32>(3.0) - 2.0 * f);
    let a = mix(oxmat_hash1(i), oxmat_hash1(i + vec3<f32>(1.0, 0.0, 0.0)), u.x);
    let b = mix(oxmat_hash1(i + vec3<f32>(0.0, 1.0, 0.0)), oxmat_hash1(i + vec3<f32>(1.0, 1.0, 0.0)), u.x);
    let c = mix(oxmat_hash1(i + vec3<f32>(0.0, 0.0, 1.0)), oxmat_hash1(i + vec3<f32>(1.0, 0.0, 1.0)), u.x);
    let d = mix(oxmat_hash1(i + vec3<f32>(0.0, 1.0, 1.0)), oxmat_hash1(i + vec3<f32>(1.0, 1.0, 1.0)), u.x);
    return mix(mix(a, b, u.y), mix(c, d, u.y), u.z);
}"#,
    },
    Helper {
        name: "noise_gradient",
        deps: &["hash"],
        source: r#"
fn oxmat_gradient_corner(i: vec3<f32>, f: vec3<f32>, o: vec3<f32>) -> f32 {
    let g = oxmat_hash3(i + o) * 2.0 - vec3<f32>(1.0);
    return dot(g, f - o);
}

// Gradient noise (Perlin-style), 0..1.
fn oxmat_noise_gradient(p: vec3<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * f * (f * (f * 6.0 - vec3<f32>(15.0)) + vec3<f32>(10.0));
    let a = mix(oxmat_gradient_corner(i, f, vec3<f32>(0.0, 0.0, 0.0)), oxmat_gradient_corner(i, f, vec3<f32>(1.0, 0.0, 0.0)), u.x);
    let b = mix(oxmat_gradient_corner(i, f, vec3<f32>(0.0, 1.0, 0.0)), oxmat_gradient_corner(i, f, vec3<f32>(1.0, 1.0, 0.0)), u.x);
    let c = mix(oxmat_gradient_corner(i, f, vec3<f32>(0.0, 0.0, 1.0)), oxmat_gradient_corner(i, f, vec3<f32>(1.0, 0.0, 1.0)), u.x);
    let d = mix(oxmat_gradient_corner(i, f, vec3<f32>(0.0, 1.0, 1.0)), oxmat_gradient_corner(i, f, vec3<f32>(1.0, 1.0, 1.0)), u.x);
    return saturate(mix(mix(a, b, u.y), mix(c, d, u.y), u.z) * 0.7 + 0.5);
}"#,
    },
    Helper {
        name: "noise_voronoi",
        deps: &["hash"],
        source: r#"
// Voronoi: x = distance to the nearest point, y = random value of the cell.
fn oxmat_noise_voronoi(p: vec3<f32>) -> vec2<f32> {
    let i = floor(p);
    let f = fract(p);
    var best = 8.0;
    var cell = 0.0;
    for (var z: i32 = -1; z <= 1; z++) {
        for (var y: i32 = -1; y <= 1; y++) {
            for (var x: i32 = -1; x <= 1; x++) {
                let o = vec3<f32>(f32(x), f32(y), f32(z));
                let point = oxmat_hash3(i + o);
                let d = o + point - f;
                let dist = dot(d, d);
                if dist < best {
                    best = dist;
                    cell = oxmat_hash1(i + o + vec3<f32>(17.0, 3.0, 9.0));
                }
            }
        }
    }
    return vec2<f32>(sqrt(best), cell);
}"#,
    },
    Helper {
        name: "noise_fbm",
        deps: &["noise_gradient"],
        source: r#"
// Sum of octaves of gradient noise, 0..1.
fn oxmat_noise_fbm(p: vec3<f32>, octaves: i32, lacunarity: f32, gain: f32) -> f32 {
    var sum = 0.0;
    var amplitude = 0.5;
    var total = 0.0;
    var q = p;
    for (var i: i32 = 0; i < octaves; i++) {
        sum = sum + amplitude * oxmat_noise_gradient(q);
        total = total + amplitude;
        q = q * lacunarity + vec3<f32>(19.1, 7.3, 3.7);
        amplitude = amplitude * gain;
    }
    return sum / max(total, 1e-5);
}"#,
    },
    // ----- Procedural textures -------------------------------------------
    Helper {
        name: "procedural",
        deps: &["hash"],
        source: r#"
// The point of a procedural texture: scaled, and moved far by the seed.
fn oxmat_proc_domain(p: vec3<f32>, scale: f32, seed: f32) -> vec3<f32> {
    let offset = (oxmat_hash3(vec3<f32>(seed, seed * 1.37, seed * 2.11) + vec3<f32>(0.5)) - vec3<f32>(0.5)) * 512.0 * sign(abs(seed));
    return p * scale + offset;
}"#,
    },
    Helper {
        name: "simplex",
        deps: &[],
        source: r#"
fn oxmat_mod289_3(x: vec3<f32>) -> vec3<f32> {
    return x - floor(x * (1.0 / 289.0)) * 289.0;
}

fn oxmat_mod289_4(x: vec4<f32>) -> vec4<f32> {
    return x - floor(x * (1.0 / 289.0)) * 289.0;
}

fn oxmat_permute4(x: vec4<f32>) -> vec4<f32> {
    return oxmat_mod289_4(((x * 34.0) + vec4<f32>(1.0)) * x);
}

// Simplex noise (Ashima Arts / Stefan Gustavson, MIT), about -1..1.
fn oxmat_simplex3(v: vec3<f32>) -> f32 {
    let c = vec2<f32>(1.0 / 6.0, 1.0 / 3.0);
    let d = vec4<f32>(0.0, 0.5, 1.0, 2.0);
    var i = floor(v + vec3<f32>(dot(v, c.yyy)));
    let x0 = v - i + vec3<f32>(dot(i, c.xxx));
    let g = step(x0.yzx, x0.xyz);
    let l = vec3<f32>(1.0) - g;
    let i1 = min(g.xyz, l.zxy);
    let i2 = max(g.xyz, l.zxy);
    let x1 = x0 - i1 + c.xxx;
    let x2 = x0 - i2 + c.yyy;
    let x3 = x0 - d.yyy;
    i = oxmat_mod289_3(i);
    let p = oxmat_permute4(oxmat_permute4(oxmat_permute4(
        vec4<f32>(i.z) + vec4<f32>(0.0, i1.z, i2.z, 1.0))
        + vec4<f32>(i.y) + vec4<f32>(0.0, i1.y, i2.y, 1.0))
        + vec4<f32>(i.x) + vec4<f32>(0.0, i1.x, i2.x, 1.0));
    let ns = 0.142857142857 * d.wyz - d.xzx;
    let j = p - 49.0 * floor(p * ns.z * ns.z);
    let x_ = floor(j * ns.z);
    let y_ = floor(j - 7.0 * x_);
    let x = x_ * ns.x + vec4<f32>(ns.y);
    let y = y_ * ns.x + vec4<f32>(ns.y);
    let h = vec4<f32>(1.0) - abs(x) - abs(y);
    let b0 = vec4<f32>(x.xy, y.xy);
    let b1 = vec4<f32>(x.zw, y.zw);
    let s0 = floor(b0) * 2.0 + vec4<f32>(1.0);
    let s1 = floor(b1) * 2.0 + vec4<f32>(1.0);
    let sh = -step(h, vec4<f32>(0.0));
    let a0 = b0.xzyw + s0.xzyw * sh.xxyy;
    let a1 = b1.xzyw + s1.xzyw * sh.zzww;
    var p0 = vec3<f32>(a0.xy, h.x);
    var p1 = vec3<f32>(a0.zw, h.y);
    var p2 = vec3<f32>(a1.xy, h.z);
    var p3 = vec3<f32>(a1.zw, h.w);
    let norm = vec4<f32>(1.79284291400159) - 0.85373472095314 * vec4<f32>(dot(p0, p0), dot(p1, p1), dot(p2, p2), dot(p3, p3));
    p0 = p0 * norm.x;
    p1 = p1 * norm.y;
    p2 = p2 * norm.z;
    p3 = p3 * norm.w;
    var m = max(vec4<f32>(0.6) - vec4<f32>(dot(x0, x0), dot(x1, x1), dot(x2, x2), dot(x3, x3)), vec4<f32>(0.0));
    m = m * m;
    return 42.0 * dot(m * m, vec4<f32>(dot(p0, x0), dot(p1, x1), dot(p2, x2), dot(p3, x3)));
}"#,
    },
    Helper {
        name: "proc_noise",
        deps: &["procedural", "noise_value", "noise_gradient", "simplex"],
        source: r#"
// One octave, 0..1: 0 Perlin, 1 Simplex, 2 Value.
fn oxmat_proc_basis(p: vec3<f32>, kind: i32) -> f32 {
    if kind == 1 {
        return saturate(oxmat_simplex3(p) * 0.5 + 0.5);
    }
    if kind == 2 {
        return oxmat_noise_value(p);
    }
    return oxmat_noise_gradient(p);
}

// Octaves as in Blender: Detail 0 is one octave, the fraction fades in the next.
fn oxmat_proc_layers(p: vec3<f32>, kind: i32, detail: f32, roughness: f32, lacunarity: f32) -> f32 {
    let octaves = clamp(detail, 0.0, 8.0);
    let whole = i32(floor(octaves));
    let rest = octaves - f32(whole);
    var sum = 0.0;
    var total = 0.0;
    var amplitude = 1.0;
    var q = p;
    for (var i: i32 = 0; i < 10; i++) {
        if i > whole + 1 {
            break;
        }
        var weight = amplitude;
        if i == whole + 1 {
            weight = amplitude * rest;
        }
        sum = sum + weight * oxmat_proc_basis(q, kind);
        total = total + weight;
        amplitude = amplitude * clamp(roughness, 0.0, 1.0);
        q = q * lacunarity + vec3<f32>(19.1, 7.3, 3.7);
    }
    return sum / max(total, 1e-5);
}

fn oxmat_proc_noise(p: vec3<f32>, kind: i32, detail: f32, roughness: f32, lacunarity: f32, distortion: f32) -> f32 {
    var q = p;
    if distortion != 0.0 {
        let warp = vec3<f32>(
            oxmat_noise_gradient(p + vec3<f32>(13.5, 2.1, 7.7)),
            oxmat_noise_gradient(p + vec3<f32>(3.3, 17.9, 1.4)),
            oxmat_noise_gradient(p + vec3<f32>(9.2, 5.6, 23.8)),
        );
        q = p + (warp - vec3<f32>(0.5)) * 2.0 * distortion;
    }
    return oxmat_proc_layers(q, kind, detail, roughness, lacunarity);
}"#,
    },
    Helper {
        name: "proc_voronoi",
        deps: &["procedural", "noise_gradient"],
        source: r#"
// Voronoi: x = distance to the nearest point, y = to the second nearest,
// z = random value of the nearest cell.
fn oxmat_proc_voronoi(p: vec3<f32>, randomness: f32, distortion: f32) -> vec3<f32> {
    var q = p;
    if distortion != 0.0 {
        q = q + (vec3<f32>(oxmat_noise_gradient(p * 0.5), oxmat_noise_gradient(p * 0.5 + vec3<f32>(5.2)), oxmat_noise_gradient(p * 0.5 + vec3<f32>(11.7))) - vec3<f32>(0.5)) * 2.0 * distortion;
    }
    let i = floor(q);
    let f = fract(q);
    var first = 8.0;
    var second = 8.0;
    var cell = 0.0;
    for (var z: i32 = -1; z <= 1; z++) {
        for (var y: i32 = -1; y <= 1; y++) {
            for (var x: i32 = -1; x <= 1; x++) {
                let o = vec3<f32>(f32(x), f32(y), f32(z));
                let point = (oxmat_hash3(i + o) - vec3<f32>(0.5)) * clamp(randomness, 0.0, 1.0) + vec3<f32>(0.5);
                let dist = length(o + point - f);
                if dist < first {
                    second = first;
                    first = dist;
                    cell = oxmat_hash1(i + o + vec3<f32>(17.0, 3.0, 9.0));
                } else if dist < second {
                    second = dist;
                }
            }
        }
    }
    return vec3<f32>(first, second, cell);
}"#,
    },
    Helper {
        name: "proc_bricks",
        deps: &["procedural"],
        source: r#"
// Bricks one unit wide and `height` tall, every other row shifted by
// `offset`: x = 1 on a brick and 0 in the mortar, y = random value of the brick.
fn oxmat_proc_bricks(p: vec2<f32>, mortar: f32, smoothness: f32, offset: f32, height: f32, seed: f32) -> vec2<f32> {
    let h = max(height, 0.001);
    let row = floor(p.y / h);
    let shift = offset * (row - 2.0 * floor(row * 0.5));
    let x = p.x + shift;
    let column = floor(x);
    let local = vec2<f32>(fract(x), fract(p.y / h) * h);
    let edge = min(min(local.x, 1.0 - local.x), min(local.y, h - local.y));
    let mask = smoothstep(mortar * 0.5, mortar * 0.5 + max(smoothness, 0.0001), edge);
    return vec2<f32>(mask, oxmat_hash1(vec3<f32>(column, row, seed) + vec3<f32>(0.37)));
}"#,
    },
    Helper {
        name: "proc_checker",
        deps: &["procedural"],
        source: r#"
fn oxmat_proc_checker(p: vec3<f32>) -> f32 {
    let c = floor(p.x) + floor(p.y) + floor(p.z);
    return c - 2.0 * floor(c * 0.5);
}"#,
    },
    Helper {
        name: "proc_stripes",
        deps: &["procedural", "noise_gradient"],
        source: r#"
// Stripes across the direction at `angle` degrees: 1 in the middle of a stripe.
fn oxmat_proc_stripes(p: vec3<f32>, angle: f32, width: f32, softness: f32, distortion: f32) -> f32 {
    let a = radians(angle);
    var s = p.x * cos(a) + p.y * sin(a);
    if distortion != 0.0 {
        s = s + (oxmat_noise_gradient(p * 0.7) - 0.5) * 2.0 * distortion;
    }
    let from_middle = abs(fract(s) - 0.5) * 2.0;
    let soft = max(softness, 0.0001);
    return 1.0 - smoothstep(width - soft, width + soft, from_middle);
}"#,
    },
    Helper {
        name: "proc_grunge",
        deps: &["procedural", "proc_noise", "proc_voronoi"],
        source: r#"
// Dirt: stains from layered noise, specks from small cells, thin scratches.
fn oxmat_proc_grunge(p: vec3<f32>, coverage: f32, sharpness: f32, detail: f32, scratches: f32) -> f32 {
    let amount = clamp(coverage, 0.0, 1.0);
    let soft = mix(0.3, 0.02, clamp(sharpness, 0.0, 1.0));
    let stains_noise = oxmat_proc_layers(p, 0, detail, 0.55, 2.1) * 0.75 + oxmat_proc_layers(p * 3.7 + vec3<f32>(11.3, 5.1, 2.7), 1, detail * 0.5, 0.5, 2.0) * 0.25;
    let threshold = mix(0.75, 0.3, amount);
    let stains = smoothstep(threshold - soft, threshold + soft, stains_noise);
    let specks_cells = oxmat_proc_voronoi(p * 9.0, 1.0, 0.0);
    let specks = (1.0 - smoothstep(0.06, 0.06 + soft * 0.5, specks_cells.x)) * step(1.0 - amount * 0.5, specks_cells.z);
    let along = vec3<f32>(p.x * 0.35, p.y * 14.0, p.z);
    let ridge = 1.0 - abs(oxmat_noise_gradient(along) * 2.0 - 1.0);
    let scratch = smoothstep(0.93, 0.985, ridge) * step(0.55, oxmat_noise_gradient(p * 0.6 + vec3<f32>(4.1, 8.3, 0.7)));
    return saturate(max(max(stains, specks * 0.85), scratch * clamp(scratches, 0.0, 1.0)));
}"#,
    },
];
