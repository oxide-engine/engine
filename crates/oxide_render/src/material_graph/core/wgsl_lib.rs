//! Le funzioni WGSL di supporto dei nodi (rumore, triplanar, normali…). Nel
//! codice generato entra solo quello che il grafo usa, con le sue dipendenze.

/// Una funzione di supporto: nome, dipendenze, sorgente.
pub struct Helper {
    pub name: &'static str,
    pub deps: &'static [&'static str],
    pub source: &'static str,
}

pub fn find(name: &str) -> Option<&'static Helper> {
    HELPERS.iter().find(|h| h.name == name)
}

/// Il sorgente degli helper richiesti, dipendenze prima, senza doppioni.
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

pub const HELPERS: &[Helper] = &[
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
// Normal map a due o tre canali: Z si ricostruisce da XY.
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
// Fusione "whiteout" di due normali in spazio tangente.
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

fn oxmat_triplanar(t: texture_2d<f32>, s: sampler, position: vec3<f32>, normal: vec3<f32>, sharpness: f32) -> vec4<f32> {
    let w = oxmat_triplanar_weights(normal, sharpness);
    let x = textureSample(t, s, vec2<f32>(position.y, -position.z));
    let y = textureSample(t, s, vec2<f32>(position.x, -position.z));
    let z = textureSample(t, s, vec2<f32>(position.y, -position.x));
    return x * w.x + y * w.y + z * w.z;
}"#,
    },
    Helper {
        name: "triplanar_normal",
        deps: &["triplanar", "unpack_normal"],
        source: r#"
// Triplanar normal map (whiteout blending per axis), in world space. Same
// projections as `oxmat_triplanar`: X of the map goes with U, Y against V.
fn oxmat_triplanar_normal(t: texture_2d<f32>, s: sampler, position: vec3<f32>, normal: vec3<f32>, sharpness: f32, strength: f32) -> vec3<f32> {
    let w = oxmat_triplanar_weights(normal, sharpness);
    var nx = oxmat_unpack_normal(textureSample(t, s, vec2<f32>(position.y, -position.z)), strength);
    var ny = oxmat_unpack_normal(textureSample(t, s, vec2<f32>(position.x, -position.z)), strength);
    var nz = oxmat_unpack_normal(textureSample(t, s, vec2<f32>(position.y, -position.x)), strength);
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
// UV del fotogramma `frame` in un atlante `columns` x `rows` (da sinistra a
// destra, dall'alto in basso).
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
// Normale in spazio tangente da un'altezza, con le derivate a schermo
// (gradiente di superficie di Mikkelsen).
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
// Parallasse semplice (un solo passo): sposta le UV lungo la vista.
fn oxmat_parallax(in: OxIn, uv: vec2<f32>, height: f32, scale: f32) -> vec2<f32> {
    let view_ts = in.view_dir * oxmat_tbn(in);
    let offset = view_ts.xy / max(view_ts.z, 0.25) * ((height - 0.5) * scale);
    return uv + vec2<f32>(offset.x, -offset.y);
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
// Rumore a valori, 0..1.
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

// Rumore a gradiente (tipo Perlin), 0..1.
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
// Voronoi: x = distanza dal punto più vicino, y = valore casuale della cella.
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
// Somma di ottave di rumore a gradiente, 0..1.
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
];
