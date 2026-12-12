//! Materiali a grafo in Facet: il modulo WESL della passata dei materiali per
//! uno shader generato dal grafo (vedi `docs/material-graph.md`, «Facet»).
//!
//! Il modulo è `facet.wesl` più le funzioni del grafo (`oxmat_surface`, nel
//! gruppo 1 ai binding 110–122) e un fragment, `graph_fragment`, che riempie
//! `OxIn` dagli attributi ricostruiti dal visibility buffer e scrive il
//! G-buffer come `material_fragment`.
//!
//! **Derivate.** I nodi del grafo campionano le texture con `textureSample`
//! e alcuni usano `dpdx`/`dpdy`: servono le derivate a schermo, che fra i
//! pixel di un quad 2×2 valgono solo se tutti e quattro valutano la stessa
//! superficie. Nel visibility buffer i pixel di un quad possono essere di
//! triangoli diversi (o di nessuno), quindi ogni quad valuta il grafo una volta
//! per triangolo di questo materiale che contiene: tutti e quattro i pixel
//! ricostruiscono quel triangolo nel proprio punto (fuori dal triangolo i
//! valori si estrapolano sul suo piano) e ciascuno tiene il risultato del suo.
//! È ciò che fa il raster con i pixel di aiuto, con lo stesso costo: un quad
//! con tre triangoli si ombreggia tre volte. Il ciclo è uniforme nel quad
//! (tutti leggono gli stessi quattro pixel), quindi le derivate dentro restano
//! definite.
//!
//! **Masked.** La maschera decide quali pixel entrano nel visibility buffer,
//! quindi si valuta nel raster: i cluster dei grafi Masked non passano dal
//! raster comune ma da quello del loro grafo (`graph_raster_vertex`,
//! `graph_raster_fragment`, `graph_shadow_fragment`), sempre hardware e con le
//! derivate vere del raster, raggruppati per materiale da `shaders/bins.wesl`.
//! Il fragment chiama `oxmat_opacity` (solo i nodi che portano a Opacity
//! Mask) e scarta sotto la soglia del grafo. La passata dei materiali è poi
//! quella degli opachi.
//!
//! **World Position Offset.** Lo spostamento è codice del grafo come la
//! maschera: i cluster dei grafi con WPO passano dallo stesso raster per
//! materiale, che sposta i vertici (`oxmat_facet_offset`, anche nelle ombre).
//! La passata dei materiali ricostruisce il triangolo con gli stessi vertici
//! spostati, così attributi e profondità combaciano col visibility buffer. Il
//! culling allarga i limiti dei cluster di Max WPO Displacement del
//! materiale (nei bit 16–30 dei `flags` dell'istanza, in centimetri): ciò che
//! si sposta più in là può sparire ai bordi della vista.
//!
//! In Facet entrano i materiali opachi e Masked ([`compatible`]), con o senza
//! World Position Offset; i trasparenti no: non hanno un pixel solo.

use crate::material_graph::core::codegen::Compiled;
use crate::material_graph::core::graph::BlendMode;

const FACET: &str = include_str!("shaders/facet.wesl");

/// Il gruppo dei binding del grafo nella passata dei materiali.
const GROUP: &str = "@group(1)";

const FRAGMENT: &str = r#"
// ---------------------------------------------------------------------------
// Materiale a grafo (generato da Oxide Engine: non modificare a mano)

/// Bit di `immediates.b` nella passata dei materiali a grafo.
const OXMAT_FACET_UNLIT: u32 = 1u;
const OXMAT_FACET_FOG: u32 = 2u;

/// Il pixel `vis` del visibility buffer è di questo materiale (`immediates.a`).
fn oxmat_facet_mine(vis: u64) -> bool {
    if u32(vis >> 32u) == 0u {
        return false;
    }
    let item = visible[u32(vis & 0xfffffffflu) >> 7u];
    return instances[item.x]._pad0 == immediates.a;
}

/// Il World Position Offset del grafo sul vertice `corner` del cluster `c`
/// (pagina `page`) di `instance`, che il vento ha già portato in `world`.
/// Stesso calcolo nel raster e nella passata dei materiali: i vertici
/// combaciano. Senza WPO nel grafo è zero (e il compilatore lo toglie).
fn oxmat_facet_offset(instance: Instance, page: u32, c: u32, corner: u32, local: vec3<f32>, world: vec3<f32>) -> vec3<f32> {
    if !OXMAT_FACET_WPO {
        return vec3(0.0);
    }
    let m = instance.world_from_local;
    let n = normalize((m * vec4(decode_normal(page, c, corner), 0.0)).xyz);
    // Facet has no tangents per vertex: any one, at right angles to the normal.
    let side = select(vec3(1.0, 0.0, 0.0), vec3(0.0, 0.0, 1.0), abs(n.x) > 0.9);
    let tangent = normalize(cross(side, n));
    let uv = decode_uv(page, c, corner);
    var color = vec4(1.0);
    if pages[c + 23u] != 0u {
        color = decode_color(page, c, corner);
    }
    let clip = view.clip_from_world * vec4(world, 1.0);
    var o: OxIn;
    o.world_position = world;
    o.world_normal = n;
    o.world_tangent = vec4(tangent, 1.0);
    o.uv0 = uv;
    o.uv1 = uv;
    o.vertex_color = color;
    o.frag_coord = vec4(0.0, 0.0, clip.z / clip.w, clip.w);
    o.screen_uv = clip.xy / clip.w * vec2(0.5, -0.5) + 0.5;
    o.camera_position = view.world_position;
    o.view_dir = normalize(view.world_position - world);
    o.view_from_world = oxmat_view_from_world();
    o.pixel_depth = -(view.view_from_world * vec4(world, 1.0)).z;
    o.scene_depth = o.pixel_depth;
    o.world_from_local = m;
    o.object_position = m[3].xyz;
    o.local_position = local;
    o.time = wind_time();
    return oxmat_wpo(o);
}

/// Il G-buffer del grafo sul triangolo `packed` (elemento visibile e
/// triangolo) nel punto dello schermo `position`.
fn oxmat_facet_shade(packed: u32, position: vec4<f32>) -> GBuffer {
    let item = visible[packed >> 7u];
    let page = item.y;
    let c = cluster_base(page, item.z);
    let instance = instances[item.x];
    let grid = meshes[instance.mesh].grid;
    let tri = triangle_indices(page, c, packed & 127u);
    let time = wind_time();
    let m = instance.world_from_local;
    let l0 = decode_position(page, c, tri.x, grid);
    let l1 = decode_position(page, c, tri.y, grid);
    let l2 = decode_position(page, c, tri.z, grid);
    let w0 = place(instance, l0, time);
    let w1 = place(instance, l1, time);
    let w2 = place(instance, l2, time);
    let p0 = w0 + oxmat_facet_offset(instance, page, c, tri.x, l0, w0);
    let p1 = w1 + oxmat_facet_offset(instance, page, c, tri.y, l1, w1);
    let p2 = w2 + oxmat_facet_offset(instance, page, c, tri.z, l2, w2);

    let size = view.viewport.zw;
    let ndc = vec2(position.x / size.x * 2.0 - 1.0, 1.0 - position.y / size.y * 2.0);
    let b = barycentrics(ndc, p0, p1, p2);
    let uv0 = decode_uv(page, c, tri.x);
    let uv1 = decode_uv(page, c, tri.y);
    let uv2 = decode_uv(page, c, tri.z);
    let uv = uv0 * b.x + uv1 * b.y + uv2 * b.z;
    let local = l0 * b.x + l1 * b.y + l2 * b.z;
    let world = p0 * b.x + p1 * b.y + p2 * b.z;

    // Normal as in `material_fragment`: towards the camera on the back, up for
    // the leaves in the wind.
    let n_local = decode_normal(page, c, tri.x) * b.x + decode_normal(page, c, tri.y) * b.y
        + decode_normal(page, c, tri.z) * b.z;
    var n = normalize((m * vec4(n_local, 0.0)).xyz);
    if dot(cross(p1 - p0, p2 - p0), view.world_position - world) < 0.0 {
        n = -n;
    }
    if (instance.flags & 0xffffu) != 0u {
        n.z = abs(n.z);
    }
    // Facet has no tangents per vertex: the one of the triangle, from the UVs,
    // with the sign that makes `cross(n, t) * w` go against V (as Bevy's
    // tangents: the green of a normal map points to the top of the picture).
    var tangent = vec4(0.0);
    let e1 = p1 - p0;
    let e2 = p2 - p0;
    let duv1 = uv1 - uv0;
    let duv2 = uv2 - uv0;
    let r = duv1.x * duv2.y - duv2.x * duv1.y;
    if abs(r) > 1e-12 {
        let t = (e1 * duv2.y - e2 * duv1.y) / r;
        let bt = (e2 * duv1.x - e1 * duv2.x) / r;
        let ortho = t - n * dot(n, t);
        if dot(ortho, ortho) > 1e-20 {
            tangent = vec4(normalize(ortho), select(-1.0, 1.0, dot(cross(n, ortho), bt) <= 0.0));
        }
    }
    var color = vec4(1.0);
    if pages[c + 23u] != 0u {
        color = decode_color(page, c, tri.x) * b.x + decode_color(page, c, tri.y) * b.y
            + decode_color(page, c, tri.z) * b.z;
    }

    let clip = view.clip_from_world * vec4(world, 1.0);
    var o: OxIn;
    o.world_position = world;
    o.world_normal = n;
    o.world_tangent = tangent;
    o.uv0 = uv;
    o.uv1 = uv;
    o.vertex_color = color;
    o.frag_coord = vec4(position.xy, clip.z / clip.w, clip.w);
    o.screen_uv = (position.xy - view.viewport.xy) / view.viewport.zw;
    o.camera_position = view.world_position;
    if view.clip_from_view[3].w == 1.0 {
        o.view_dir = normalize(view.world_from_view[2].xyz);
    } else {
        o.view_dir = normalize(view.world_position - world);
    }
    o.view_from_world = oxmat_view_from_world();
    o.pixel_depth = -(view.view_from_world * vec4(world, 1.0)).z;
    o.scene_depth = o.pixel_depth;
    o.world_from_local = m;
    o.object_position = m[3].xyz;
    o.local_position = local;
    o.time = time;
    let surface = oxmat_surface(o);

    // Come il wrapper del grafo per Bevy: Base Color fino a 1, la luce propria
    // va in Emissive; senza luce si vedono tutti e due.
    let base_color = saturate(surface.base_color);
    let roughness = clamp(surface.roughness, 0.045, 1.0);
    var emissive = surface.emissive;
    var flags = DEFERRED_MESH_FLAGS_SHADOW_RECEIVER_BIT;
    if (immediates.b & OXMAT_FACET_FOG) != 0u {
        flags |= DEFERRED_FLAGS_FOG_ENABLED_BIT;
    }
    var color_word = pack_unorm4x8_(vec4(pow(base_color, vec3(1.0 / 2.2)), roughness));
    if (immediates.b & OXMAT_FACET_UNLIT) != 0u {
        flags |= DEFERRED_FLAGS_UNLIT_BIT;
        color_word = pack_unorm4x8_(vec4(0.0, 0.0, 0.0, roughness));
        emissive = base_color + surface.emissive;
    }
    let normal = normalize(surface.normal);
    let props = pack_unorm4x8_(vec4(saturate(surface.specular), saturate(surface.metallic), saturate(surface.ambient_occlusion), 0.0));
    let deferred = vec4(
        color_word,
        vec3_to_rgb9e5_(max(emissive, vec3(0.0))),
        props,
        pack_24bit_normal_and_flags(octahedral_encode(normal), flags),
    );
    let unjittered = view.unjittered_clip_from_world * vec4(world, 1.0);
    let previous = previous_clip(item.x, instance, local);
    let motion_vector = (unjittered.xy / unjittered.w - previous.xy / previous.w) * vec2(0.5, -0.5);
    return GBuffer(deferred, 1u, vec4(normal * 0.5 + 0.5, 1.0), motion_vector);
}

// ---------------------------------------------------------------------------
// Raster dei materiali Masked e con World Position Offset: un'istanza per
// cluster del gruppo `immediates.a` (vedi `bins.wesl`); il grafo sposta i
// vertici e sceglie i pixel che scrivono.

struct OxFacetRaster {
    @builtin(position) position: vec4<f32>,
    @location(0) @interpolate(flat) packed_ids: u32,
    @location(1) @interpolate(flat) instance: u32,
    @location(2) world: vec3<f32>,
    @location(3) local: vec3<f32>,
    @location(4) normal: vec3<f32>,
    @location(5) uv: vec2<f32>,
    @location(6) color: vec4<f32>,
}

@vertex
fn graph_raster_vertex(@builtin(instance_index) instance_index: u32, @builtin(vertex_index) vertex: u32) -> OxFacetRaster {
    var out: OxFacetRaster;
    let index = binned[bins[BIN_OFFSETS + immediates.a] + instance_index];
    let item = visible[index];
    let page = item.y;
    let c = cluster_base(page, item.z);
    let triangle = vertex / 3u;
    if triangle >= ((pages[c] >> 8u) & 255u) {
        out.position = vec4(bitcast<f32>(0x7fc00000u));
        return out;
    }
    let corner = triangle_indices(page, c, triangle)[vertex % 3u];
    let instance = instances[item.x];
    let local = decode_position(page, c, corner, meshes[instance.mesh].grid);
    let bent = place(instance, local, wind_time());
    let world = bent + oxmat_facet_offset(instance, page, c, corner, local, bent);
    out.position = view.clip_from_world * vec4(world, 1.0);
    out.packed_ids = (index << 7u) | triangle;
    out.instance = item.x;
    out.world = world;
    out.local = local;
    out.normal = (instance.world_from_local * vec4(decode_normal(page, c, corner), 0.0)).xyz;
    out.uv = decode_uv(page, c, corner);
    out.color = decode_color(page, c, corner);
    return out;
}

/// `OxIn` in the raster, from the interpolated attributes; the tangent comes
/// from the screen derivatives of position and UVs. The cameras mirror the
/// picture (`axes.rs`): there `front_facing` says the opposite.
fn oxmat_facet_raster_inputs(in: OxFacetRaster, front: bool) -> OxIn {
    let dp1 = dpdx(in.world);
    let dp2 = dpdy(in.world);
    let duv1 = dpdx(in.uv);
    let duv2 = dpdy(in.uv);
    let instance = instances[in.instance];
    let m = instance.world_from_local;
    var n = normalize(in.normal);
    let mirrored = view.clip_from_view[0][0] < 0.0;
    if front == mirrored {
        n = -n;
    }
    if (instance.flags & 0xffffu) != 0u {
        n.z = abs(n.z);
    }
    var tangent = vec4(0.0);
    let dp2perp = cross(dp2, n);
    let side = select(-1.0, 1.0, dot(dp1, dp2perp) >= 0.0);
    let t = side * (cross(n, dp1) * duv2.x + dp2perp * duv1.x);
    let bt = side * (cross(n, dp1) * duv2.y + dp2perp * duv1.y);
    let ortho = t - n * dot(n, t);
    if dot(ortho, ortho) > 1e-20 {
        tangent = vec4(normalize(ortho), select(-1.0, 1.0, dot(cross(n, ortho), bt) <= 0.0));
    }
    var o: OxIn;
    o.world_position = in.world;
    o.world_normal = n;
    o.world_tangent = tangent;
    o.uv0 = in.uv;
    o.uv1 = in.uv;
    o.vertex_color = in.color;
    o.frag_coord = in.position;
    o.screen_uv = (in.position.xy - view.viewport.xy) / view.viewport.zw;
    o.camera_position = view.world_position;
    if view.clip_from_view[3].w == 1.0 {
        o.view_dir = normalize(view.world_from_view[2].xyz);
    } else {
        o.view_dir = normalize(view.world_position - in.world);
    }
    o.view_from_world = oxmat_view_from_world();
    o.pixel_depth = -(view.view_from_world * vec4(in.world, 1.0)).z;
    o.scene_depth = o.pixel_depth;
    o.world_from_local = m;
    o.object_position = m[3].xyz;
    o.local_position = in.local;
    o.time = wind_time();
    return o;
}

@fragment
fn graph_raster_fragment(in: OxFacetRaster, @builtin(front_facing) front: bool) {
    // Gli opachi (soglia 0) qui ci sono solo per lo spostamento: niente maschera.
    if OXMAT_FACET_CUTOFF > 0.0 && oxmat_opacity(oxmat_facet_raster_inputs(in, front)) < OXMAT_FACET_CUTOFF {
        discard;
    }
    write_pixel(vec2<u32>(in.position.xy), in.position.z, in.packed_ids);
}

/// Ombre: solo la maschera, la profondità la scrive la pipeline.
@fragment
fn graph_shadow_fragment(in: OxFacetRaster, @builtin(front_facing) front: bool) {
    if OXMAT_FACET_CUTOFF > 0.0 && oxmat_opacity(oxmat_facet_raster_inputs(in, front)) < OXMAT_FACET_CUTOFF {
        discard;
    }
}

/// La passata di un materiale a grafo: un triangolo a schermo intero alla
/// profondità del materiale, come `material_fragment`, ma il quad valuta il
/// grafo una volta per triangolo (vedi `facet/graph.rs`).
@fragment
fn graph_fragment(in: MaterialVertexOutput) -> GBuffer {
    let pixel = vec2<u32>(in.position.xy);
    let own = u32(textureLoad(visbuffer_read, pixel).r & 0xfffffffflu);
    let last = textureDimensions(visbuffer_read) - vec2(1u);
    let quad = pixel & vec2(~1u);
    var seen = array<u32, 4>(0xffffffffu, 0xffffffffu, 0xffffffffu, 0xffffffffu);
    var out: GBuffer;
    for (var k = 0u; k < 4u; k++) {
        let vis = textureLoad(visbuffer_read, min(quad + vec2(k & 1u, k >> 1u), last)).r;
        let packed = u32(vis & 0xfffffffflu);
        let repeated = packed == seen[0] || packed == seen[1] || packed == seen[2];
        if oxmat_facet_mine(vis) && !repeated {
            seen[k] = packed;
            let g = oxmat_facet_shade(packed, in.position);
            if packed == own {
                out = g;
            }
        }
    }
    return out;
}
"#;

/// Il grafo può disegnarsi in Facet: opaco o Masked, con o senza World
/// Position Offset.
pub fn compatible(compiled: &Compiled) -> bool {
    matches!(compiled.settings.blend, BlendMode::Opaque | BlendMode::Masked)
}

/// Il grafo è Masked (la maschera si valuta nel raster).
pub fn masked(compiled: &Compiled) -> bool {
    compiled.settings.blend == BlendMode::Masked
}

/// Il grafo ha bisogno del suo raster: la maschera o lo spostamento.
pub fn own_raster(compiled: &Compiled) -> bool {
    masked(compiled) || compiled.uses_wpo
}

/// Di quanto il culling allarga i limiti dei cluster, in metri.
pub fn wpo_margin(compiled: &Compiled) -> f32 {
    if compiled.uses_wpo { compiled.settings.max_wpo_displacement.max(0.0) } else { 0.0 }
}

/// La soglia di Opacity Mask che finisce nel modulo (0 per gli opachi: nessun
/// pixel scartato). Il WESL del grafo non la contiene, quindi distingue i
/// moduli con lo stesso grafo.
pub fn cutoff(compiled: &Compiled) -> f32 {
    if masked(compiled) { compiled.settings.opacity_mask_threshold } else { 0.0 }
}

/// Il modulo WESL di Facet per il grafo: passata dei materiali e raster.
pub fn module(compiled: &Compiled) -> String {
    let body = compiled.body.replace("@group(OXMAT_GROUP)", GROUP);
    let mut out = String::with_capacity(FACET.len() + body.len() + FRAGMENT.len() + 128);
    out.push_str(FACET);
    out.push('\n');
    out.push_str(&body);
    out.push_str(&format!("\n/// Soglia di Opacity Mask del grafo.\nconst OXMAT_FACET_CUTOFF: f32 = {:?};\n", cutoff(compiled)));
    out.push_str(&format!("/// Il grafo sposta i vertici.\nconst OXMAT_FACET_WPO: bool = {};\n", compiled.uses_wpo));
    out.push_str(crate::material_graph::core::wesl::VIEW_FROM_WORLD);
    out.push_str(FRAGMENT);
    out
}

#[cfg(test)]
mod tests {
    use crate::material_graph::core::codegen::NoFunctions;
    use crate::material_graph::core::{self, CompileOptions, examples};

    fn compile(graph: core::graph::MaterialGraph) -> core::codegen::Compiled {
        core::compile(&graph, &NoFunctions, &CompileOptions::default()).expect("l'esempio compila")
    }

    #[test]
    fn modulo_con_il_grafo_e_il_fragment() {
        let compiled = compile(examples::stone());
        assert!(super::compatible(&compiled));
        let module = super::module(&compiled);
        assert!(module.contains("fn graph_fragment"));
        assert!(module.contains("fn oxmat_surface"));
        assert!(!module.contains("OXMAT_GROUP"));
        // Il grafo sta nel gruppo 1, accanto ai binding del materiale standard
        // (0–6) e del test alpha (30–32) senza sovrapporsi.
        assert!(module.contains("@group(1) @binding(110) var<uniform> oxmat"));
        assert!(module.contains("const OXMAT_FACET_CUTOFF: f32 = 0.0;"));
        assert!(module.contains("const OXMAT_FACET_WPO: bool = false;") && !super::own_raster(&compiled));
    }

    #[test]
    fn maschera_nel_raster() {
        let mut compiled = compile(examples::foliage());
        compiled.uses_wpo = false;
        assert!(super::compatible(&compiled) && super::masked(&compiled));
        let module = super::module(&compiled);
        assert!(module.contains("const OXMAT_FACET_CUTOFF: f32 = 0.4;"));
        for entry in ["fn graph_raster_vertex", "fn graph_raster_fragment", "fn graph_shadow_fragment", "fn oxmat_opacity"] {
            assert!(module.contains(entry), "{entry}");
        }
    }

    #[test]
    fn spostamento_nel_raster() {
        let compiled = compile(examples::foliage());
        assert!(compiled.uses_wpo && super::compatible(&compiled) && super::own_raster(&compiled));
        assert!(super::wpo_margin(&compiled) > 0.0);
        let module = super::module(&compiled);
        assert!(module.contains("const OXMAT_FACET_WPO: bool = true;"));
        assert!(module.contains("fn oxmat_facet_offset") && module.contains("fn oxmat_wpo"));
    }

    #[test]
    fn fuori_da_facet_le_trasparenze() {
        let compiled = compile(examples::water());
        assert!(!super::compatible(&compiled), "{:?}", compiled.settings.blend);
    }
}
