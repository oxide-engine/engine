// Radiance cache (cap. 06 §2): tipi, costanti e funzioni comuni all'update e
// al lookup. Nessun binding qui.

// Clipmap di probe attorno alla camera e griglia per clipmap.
const RC_CLIPMAPS: u32 = 4u;
const RC_GRID: u32 = 48u;
// Risoluzione dei raggi di un probe (16×16) e del probe finale con il bordo.
const RC_RES: u32 = 16u;
const RC_FINAL_RES: u32 = 18u;
// Atlas dei probe: 128 per riga, al massimo 8192 probe.
const RC_ATLAS_PROBES_X: u32 = 128u;
const RC_MAX_PROBES: u32 = 8192u;
// Atlas temporaneo del filtro: 32 probe per riga, al massimo 1024 tracciati per frame.
const RC_TEMP_PROBES_X: u32 = 32u;
const RC_MAX_TRACES: u32 = 1024u;
// Valori dell'indirezione.
const RC_EMPTY: u32 = 0xFFFFFFFFu;
const RC_USED: u32 = 0xFFFFFFFEu;
// Frame per cui un probe non più marcato resta in vita (opaco: 8).
const RC_FRAMES_TO_KEEP: u32 = 8u;
const RC_SQRT3: f32 = 1.7320508;
const RC_PI: f32 = 3.14159265;

struct CacheParams {
    // xyz: angolo della clipmap; w: lato della cella.
    clipmaps: array<vec4<f32>, 4>,
    // Le stesse del frame precedente (per spostare i probe sopravvissuti).
    previous: array<vec4<f32>, 4>,
    // x: frame (da 1); y: budget di probe tracciati; z: flag (1 = reset, 2 = attiva);
    // w: numero di screen probe.
    info: vec4<u32>,
    // x: pre-esposizione; y: distanza massima dei raggi; z: peso del frame nuovo;
    // w: angolo massimo del filtro spaziale (radianti).
    values: vec4<f32>,
    // Radianza del cielo (lineare).
    // w: radianza massima di un raggio (non pre-esposta).
    sky: vec4<f32>,
};

struct ProbeRecord {
    // bit 0..7 x, 8..15 y, 16..23 z, 24..26 clipmap, 31 valido.
    coord: u32,
    // Bucket di priorità (0 = mai tracciato).
    bucket: u32,
    last_used: u32,
    // 0 = mai tracciato.
    last_traced: u32,
};

const RC_FLAG_RESET: u32 = 1u;
const RC_FLAG_ENABLED: u32 = 2u;
// Istanza a irradiance field (qualità Low): TMin 0 e SH di irradianza per probe.
const RC_FLAG_IRRADIANCE: u32 = 8u;
// vec4 per probe nel buffer delle SH: r, g, b (L00, L1-1, L10, L11), validità.
const RC_SH_STRIDE: u32 = 4u;

fn rc_pack(coord: vec3<u32>, level: u32) -> u32 {
    return coord.x | (coord.y << 8u) | (coord.z << 16u) | (level << 24u) | 0x80000000u;
}

fn rc_valid(record: ProbeRecord) -> bool {
    return (record.coord >> 31u) != 0u;
}

fn rc_coord(record: ProbeRecord) -> vec3<u32> {
    return vec3(record.coord & 0xFFu, (record.coord >> 8u) & 0xFFu, (record.coord >> 16u) & 0xFFu);
}

fn rc_level(record: ProbeRecord) -> u32 {
    return (record.coord >> 24u) & 7u;
}

// Le clipmap stanno affiancate lungo X nel volume di indirezione.
fn rc_texel_index(coord: vec3<u32>, level: u32) -> u32 {
    return (coord.z * RC_GRID + coord.y) * (RC_GRID * RC_CLIPMAPS) + level * RC_GRID + coord.x;
}

// Coordinate continue nella clipmap: il probe k ha il centro in k + 0,5.
fn rc_grid_position(clipmap: vec4<f32>, p: vec3<f32>) -> vec3<f32> {
    return (p - clipmap.xyz) / clipmap.w;
}

// Dissolvenza al bordo della clipmap, con una banda di una cella (§2.3.2).
fn rc_fade(coord: vec3<f32>) -> f32 {
    let low = saturate(coord - 0.5);
    let high = saturate(f32(RC_GRID) - 0.5 - coord);
    return min(min(min(low.x, low.y), low.z), min(min(high.x, high.y), high.z));
}

fn rc_probe_center(clipmap: vec4<f32>, coord: vec3<u32>) -> vec3<f32> {
    return clipmap.xyz + (vec3<f32>(coord) + 0.5) * clipmap.w;
}

// Primo raggio utile di un probe: la luce più vicina è del consumatore.
fn rc_probe_t_min(cell: f32) -> f32 {
    return RC_SQRT3 * cell;
}

// Angolo dell'atlas di un probe (in texel).
fn rc_atlas_origin(probe: u32, res: u32) -> vec2<u32> {
    return vec2(probe % RC_ATLAS_PROBES_X, probe / RC_ATLAS_PROBES_X) * res;
}

fn rc_sign(v: f32) -> f32 {
    return select(1.0, -1.0, v < 0.0);
}

// Mappa ottaedrica equi-area dal quadrato [0, 1]² alla sfera (§2.3.9).
fn rc_square_to_sphere(uv: vec2<f32>) -> vec3<f32> {
    let p = uv * 2.0 - 1.0;
    let d = 1.0 - (abs(p.x) + abs(p.y));
    let r = 1.0 - abs(d);
    let phi = select(0.0, ((abs(p.y) - abs(p.x)) / r + 1.0) * RC_PI / 4.0, r > 0.0);
    let s = r * sqrt(max(2.0 - r * r, 0.0));
    return normalize(vec3(s * rc_sign(p.x) * abs(cos(phi)), s * rc_sign(p.y) * abs(sin(phi)), rc_sign(d) * (1.0 - r * r)));
}

// L'inversa: direzione → [0, 1]².
fn rc_sphere_to_square(dir: vec3<f32>) -> vec2<f32> {
    let a = abs(dir);
    let r = sqrt(max(1.0 - a.z, 0.0));
    var phi = atan2(min(a.x, a.y), max(max(a.x, a.y), 1e-12)) * 2.0 / RC_PI;
    if a.x < a.y {
        phi = 1.0 - phi;
    }
    var uv = vec2(r - phi * r, phi * r);
    if dir.z < 0.0 {
        uv = 1.0 - uv.yx;
    }
    uv = vec2(uv.x * rc_sign(dir.x), uv.y * rc_sign(dir.y));
    return uv * 0.5 + 0.5;
}
