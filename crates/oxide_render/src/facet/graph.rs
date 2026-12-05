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
//! In Facet entrano i materiali opachi senza World Position Offset
//! ([`compatible`]): la maschera andrebbe valutata nel raster e lo spostamento
//! non rispetta i limiti dei cluster usati dal culling.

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
    let p0 = place(instance, l0, time);
    let p1 = place(instance, l1, time);
    let p2 = place(instance, l2, time);

    let size = view.viewport.zw;
    let ndc = vec2(position.x / size.x * 2.0 - 1.0, 1.0 - position.y / size.y * 2.0);
    let b = barycentrics(ndc, p0, p1, p2);
    let uv0 = decode_uv(page, c, tri.x);
    let uv1 = decode_uv(page, c, tri.y);
    let uv2 = decode_uv(page, c, tri.z);
    let uv = uv0 * b.x + uv1 * b.y + uv2 * b.z;
    let local = l0 * b.x + l1 * b.y + l2 * b.z;
    let world = p0 * b.x + p1 * b.y + p2 * b.z;

    // Normale come `material_fragment`: girata verso la camera sul retro, in
    // su per le foglie al vento.
    let n_local = decode_normal(page, c, tri.x) * b.x + decode_normal(page, c, tri.y) * b.y
        + decode_normal(page, c, tri.z) * b.z;
    var n = normalize((m * vec4(n_local, 0.0)).xyz);
    if dot(cross(p1 - p0, p2 - p0), view.world_position - world) < 0.0 {
        n = -n;
    }
    if (instance.flags & 0xffffu) != 0u {
        n.y = abs(n.y);
    }
    // Facet non ha tangenti per vertice: quella del triangolo, dalle UV, con il
    // segno che fa di `cross(n, t) * w` la direzione di V (come mikktspace).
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
            tangent = vec4(normalize(ortho), select(-1.0, 1.0, dot(cross(n, ortho), bt) >= 0.0));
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
    o.view_from_world = view.view_from_world;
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

/// Il grafo può disegnarsi in Facet: opaco e senza World Position Offset.
pub fn compatible(compiled: &Compiled) -> bool {
    compiled.settings.blend == BlendMode::Opaque && !compiled.uses_wpo
}

/// Il modulo WESL della passata dei materiali di Facet per il grafo.
pub fn module(compiled: &Compiled) -> String {
    let body = compiled.body.replace("@group(OXMAT_GROUP)", GROUP);
    let mut out = String::with_capacity(FACET.len() + body.len() + FRAGMENT.len() + 64);
    out.push_str(FACET);
    out.push('\n');
    out.push_str(&body);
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
    }

    #[test]
    fn fuori_da_facet_maschere_trasparenze_e_spostamento() {
        for graph in [examples::water(), examples::foliage()] {
            let compiled = compile(graph);
            assert!(!super::compatible(&compiled), "{:?} wpo={}", compiled.settings.blend, compiled.uses_wpo);
        }
    }
}
