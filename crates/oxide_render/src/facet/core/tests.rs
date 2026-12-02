//! Test di conformità della spec §9 eseguibili senza GPU.

use glam::Vec3;

use super::cut::{self, LodView};
use super::dag::{self, Dag, SourceMesh};
use super::hierarchy;
use super::testmesh;
use super::validate;

fn views(target: Vec3, scale: f32) -> Vec<LodView> {
    let mut views = Vec::new();
    for (k, distance) in [0.5f32, 1.5, 3.0, 8.0, 30.0, 200.0, 5000.0].into_iter().enumerate() {
        let angle = k as f32 * 1.3;
        let dir = Vec3::new(angle.cos(), 0.3 * (k as f32).sin(), angle.sin()).normalize();
        views.push(LodView::perspective(target + dir * distance * scale, 1.0, 900.0, 1.0, 0.01));
    }
    views
}

fn built(mesh: &SourceMesh) -> Dag {
    let mut mesh = mesh.clone();
    mesh.validate().unwrap();
    dag::build(&mesh)
}

#[test]
fn sfera_invarianti_e_livelli() {
    let mesh = testmesh::cube_sphere(48, Vec3::ZERO, 1.0, 0.05);
    let dag = built(&mesh);
    validate::check_invariants(&dag).unwrap();
    assert_eq!(dag.leaf_triangles(), mesh.triangle_count());
    assert!(dag.levels.len() >= 4, "livelli: {:?}", dag.levels);
    let roots = dag.roots().count();
    assert!(roots <= 4, "radici: {roots}, livelli {:?}", dag.levels);
    // Ogni livello dimezza circa i triangoli.
    for pair in dag.levels.windows(2) {
        assert!(pair[1].triangles < pair[0].triangles, "{:?}", dag.levels);
    }
}

#[test]
fn taglio_singolo_e_senza_crepe() {
    let mesh = testmesh::cube_sphere(48, Vec3::ZERO, 1.0, 0.05);
    let dag = built(&mesh);
    for view in views(Vec3::ZERO, 1.0) {
        validate::check_single_cut(&dag, &view).unwrap();
        let selection = cut::select_flat(&dag, &view);
        assert!(!selection.is_empty());
        let open = validate::open_edges(&dag, &mesh.positions, &selection);
        assert_eq!(open, 0, "crepe nel taglio da {:?}", view.position);
    }
}

#[test]
fn taglio_a_soglia_variabile_senza_crepe() {
    // Vista molto vicina alla superficie: il dettaglio cambia molto da un
    // lato all'altro della sfera, quindi il taglio mescola tutti i livelli.
    let mesh = testmesh::cube_sphere(64, Vec3::ZERO, 1.0, 0.05);
    let dag = built(&mesh);
    for pixels in [0.25f32, 1.0, 4.0, 16.0] {
        let view = LodView::perspective(Vec3::new(1.2, 0.1, 0.0), 1.2, 900.0, pixels, 0.01);
        let selection = cut::select_flat(&dag, &view);
        let levels: std::collections::BTreeSet<u32> =
            selection.iter().map(|&c| dag.clusters[c as usize].level).collect();
        assert_eq!(validate::open_edges(&dag, &mesh.positions, &selection), 0, "soglia {pixels}");
        validate::check_single_cut(&dag, &view).unwrap();
        if pixels >= 4.0 {
            assert!(levels.len() >= 2, "il taglio usa un solo livello: {levels:?}");
        }
    }
}

#[test]
fn gerarchia_uguale_alla_forza_bruta() {
    let mesh = testmesh::cube_sphere(48, Vec3::ZERO, 1.0, 0.05);
    let dag = built(&mesh);
    let hierarchy = hierarchy::build(&dag);
    let mut listed = hierarchy.clusters.clone();
    listed.sort_unstable();
    assert_eq!(listed, (0..dag.clusters.len() as u32).collect::<Vec<_>>(), "ogni cluster in una foglia");
    for view in views(Vec3::ZERO, 1.0) {
        assert_eq!(cut::select_hierarchy(&dag, &hierarchy, &view), cut::select_flat(&dag, &view));
    }
}

#[test]
fn isole_separate() {
    let mesh = testmesh::islands(36, 12);
    let dag = built(&mesh);
    validate::check_invariants(&dag).unwrap();
    let hierarchy = hierarchy::build(&dag);
    for view in views(Vec3::new(9.0, 0.0, 9.0), 10.0) {
        validate::check_single_cut(&dag, &view).unwrap();
        assert_eq!(cut::select_hierarchy(&dag, &hierarchy, &view), cut::select_flat(&dag, &view));
    }
    // Da lontano il taglio deve costare molto meno della mesh intera.
    let far = LodView::perspective(Vec3::new(9.0, 0.0, 2000.0), 1.0, 900.0, 1.0, 0.01);
    let far_triangles = cut::triangles(&dag, &cut::select_flat(&dag, &far));
    assert!(far_triangles * 20 < mesh.triangle_count(), "{far_triangles} triangoli da lontano");
}

#[test]
fn costruzione_deterministica() {
    let mesh = testmesh::islands(9, 16);
    let a = built(&mesh);
    let b = built(&mesh);
    assert_eq!(a.clusters, b.clusters);
    assert_eq!(a.groups, b.groups);
}

#[test]
fn mesh_minima() {
    let mesh = SourceMesh {
        positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
        normals: vec![],
        uvs: vec![],
        colors: vec![],
        indices: vec![0, 1, 2],
    };
    let dag = built(&mesh);
    assert_eq!(dag.clusters.len(), 1);
    assert!(dag.clusters[0].is_root());
    let hierarchy = hierarchy::build(&dag);
    let view = LodView::perspective(Vec3::Z * 3.0, 1.0, 900.0, 1.0, 0.01);
    assert_eq!(cut::select_hierarchy(&dag, &hierarchy, &view), vec![0]);
}

#[test]
fn ingresso_non_valido() {
    let mut mesh = SourceMesh { positions: vec![[0.0; 3]; 2], indices: vec![0, 1, 2], ..Default::default() };
    assert!(matches!(mesh.validate(), Err(dag::SourceError::IndexOutOfRange { .. })));
    let mut mesh = SourceMesh { positions: vec![[f32::NAN, 0.0, 0.0]; 3], indices: vec![0, 1, 2], ..Default::default() };
    mesh.validate().unwrap();
    assert_eq!(mesh.positions[0][0], 0.0);
}

#[test]
fn il_controllo_delle_crepe_le_vede() {
    let mesh = testmesh::cube_sphere(24, Vec3::ZERO, 1.0, 0.05);
    let dag = built(&mesh);
    let leaves: Vec<u32> = (0..dag.clusters.len() as u32).filter(|&c| dag.clusters[c as usize].level == 0).collect();
    assert_eq!(validate::open_edges(&dag, &mesh.positions, &leaves), 0);
    assert!(validate::open_edges(&dag, &mesh.positions, &leaves[1..]) > 0);
    // Un genitore al posto dei suoi figli, senza gli altri genitori del gruppo: buco.
    let group = &dag.groups[0];
    let mut mixed: Vec<u32> = leaves.iter().copied().filter(|c| !group.children.contains(c)).collect();
    mixed.push(group.parents[0]);
    if group.parents.len() > 1 {
        assert!(validate::open_edges(&dag, &mesh.positions, &mixed) > 0);
    }
}

#[test]
#[ignore = "stampa i numeri del DAG: cargo test -- --ignored --nocapture"]
fn stampa_statistiche() {
    for (name, mesh) in [
        ("sfera 128", testmesh::cube_sphere(128, Vec3::ZERO, 1.0, 0.05)),
        ("isole 100x16", testmesh::islands(100, 16)),
    ] {
        let t = std::time::Instant::now();
        let dag = built(&mesh);
        let h = hierarchy::build(&dag);
        println!(
            "{name}: {} triangoli, {} cluster, {} gruppi, {} radici, profondità {}, {:?}",
            mesh.triangle_count(),
            dag.clusters.len(),
            dag.groups.len(),
            dag.roots().count(),
            h.depth(),
            t.elapsed()
        );
        for (i, l) in dag.levels.iter().enumerate() {
            let errs: Vec<f32> = dag.groups.iter().filter(|g| g.level == i as u32).map(|g| g.error).collect();
            let max = errs.iter().copied().fold(0.0, f32::max);
            println!("  livello {i}: {l:?} errore max {max:.5}");
        }
        for d in [1.0f32, 3.0, 10.0, 100.0] {
            let v = LodView::perspective(Vec3::new(0.0, 0.0, d), 1.0, 900.0, 1.0, 0.01);
            let s = cut::select_flat(&dag, &v);
            println!("  distanza {d}: {} cluster, {} triangoli", s.len(), cut::triangles(&dag, &s));
        }
    }
}

// ---------------------------------------------------------------------------
// Formato a pagine e streaming.

use super::encode;
use super::format::{self, FacetFile, MeshData};
use super::residency;

struct Built {
    mesh: SourceMesh,
    dag: Dag,
    encoded: encode::Encoded,
}

fn encoded(mesh: SourceMesh) -> Built {
    let mut mesh = mesh;
    mesh.validate().unwrap();
    let dag = dag::build(&mesh);
    let h = hierarchy::build(&dag);
    let precision = encode::effective_precision(&mesh, encode::DEFAULT_POSITION_PRECISION);
    let encoded = encode::encode("Mesh0/Primitive0", &mesh, &dag, &h, precision);
    Built { mesh, dag, encoded }
}

fn page_data<'a>(mesh: &'a MeshData, streaming: &'a [u8], page: u32) -> &'a [u32] {
    let entry = &mesh.pages[page as usize];
    if entry.root == 1 {
        &mesh.root_page_data[page as usize]
    } else {
        bytemuck::cast_slice(&streaming[entry.offset as usize..(entry.offset + entry.bytes as u64) as usize])
    }
}

#[test]
fn codifica_e_decodifica() {
    let b = encoded(testmesh::cube_sphere(32, Vec3::new(3.0, -2.0, 1.0), 1.5, 0.05));
    let m = &b.encoded.mesh;
    let step = (-m.position_precision as f32).exp2();
    assert!(m.root_pages() >= 1);
    for (c, cluster) in b.dag.clusters.iter().enumerate() {
        let (page, local) = b.encoded.locations[c];
        let data = page_data(m, &b.encoded.streaming, page);
        let header = format::page_cluster(data, local);
        assert_eq!(header.triangle_count() as usize, cluster.triangle_count());
        assert_eq!(header.lod_error, cluster.lod_error);
        for (t, tri) in cluster.indices.chunks_exact(3).enumerate() {
            let local_tri = format::decode_triangle(data, &header, t as u32);
            for k in 0..3 {
                let v = format::decode_vertex(data, &header, local_tri[k], m.position_precision);
                let src = b.mesh.positions[tri[k] as usize];
                for axis in 0..3 {
                    assert!((v.position[axis] - src[axis]).abs() <= step * 0.51, "posizione");
                }
                let n = b.mesh.normals[tri[k] as usize];
                let dot = v.normal[0] * n[0] + v.normal[1] * n[1] + v.normal[2] * n[2];
                assert!(dot > 0.9999, "normale {dot}");
                let uv = b.mesh.uvs[tri[k] as usize];
                assert!((v.uv[0] - uv[0]).abs() < 1e-4 && (v.uv[1] - uv[1]).abs() < 1e-4, "uv");
            }
        }
    }
}

#[test]
fn colori_per_vertice() {
    let mut mesh = testmesh::cube_sphere(24, Vec3::ZERO, 1.0, 0.05);
    mesh.colors = mesh.positions.iter().map(|p| [p[0] * 0.5 + 0.5, p[1] * 0.5 + 0.5, 0.25, p[2] * 0.5 + 0.5]).collect();
    let b = encoded(mesh);
    let m = &b.encoded.mesh;
    for (c, cluster) in b.dag.clusters.iter().enumerate() {
        let (page, local) = b.encoded.locations[c];
        let data = page_data(m, &b.encoded.streaming, page);
        format::verify_page(data, format::page_cluster_count(data)).unwrap();
        let header = format::page_cluster(data, local);
        assert_ne!(header.color_offset, 0);
        for (t, tri) in cluster.indices.chunks_exact(3).enumerate() {
            let local_tri = format::decode_triangle(data, &header, t as u32);
            for k in 0..3 {
                let v = format::decode_vertex(data, &header, local_tri[k], m.position_precision);
                let src = b.mesh.colors[tri[k] as usize];
                for i in 0..4 {
                    assert!((v.color[i] - src[i].clamp(0.0, 1.0)).abs() <= 0.5 / 255.0 + 1e-6, "colore {i}");
                }
            }
        }
    }
    // Senza colori: nessuna parola in più e bianco in decodifica.
    let plain = encoded(testmesh::cube_sphere(8, Vec3::ZERO, 1.0, 0.0));
    let data = page_data(&plain.encoded.mesh, &plain.encoded.streaming, 0);
    let header = format::page_cluster(data, 0);
    assert_eq!(header.color_offset, 0);
    assert_eq!(format::decode_vertex(data, &header, 0, plain.encoded.mesh.position_precision).color, [1.0; 4]);
}

#[test]
fn normali_lisce() {
    let mesh = testmesh::cube_sphere(8, Vec3::ZERO, 1.0, 0.0);
    let normals = dag::smooth_normals(&mesh.positions, &mesh.indices);
    for (n, p) in normals.iter().zip(&mesh.positions) {
        let (n, p) = (Vec3::from_array(*n), Vec3::from_array(*p).normalize());
        assert!(n.dot(p) > 0.98, "la normale di una sfera punta fuori");
    }
}

#[test]
fn file_andata_e_ritorno() {
    let b = encoded(testmesh::islands(16, 12));
    let file = FacetFile { meshes: vec![b.encoded.mesh.clone()], streaming: b.encoded.streaming.clone() };
    let bytes = file.write_meta();
    let (meshes, streaming_bytes) = FacetFile::read_meta(&bytes).unwrap();
    assert_eq!(meshes, file.meshes);
    assert_eq!(streaming_bytes, file.streaming.len() as u64);
    assert!(FacetFile::read_meta(&bytes[..bytes.len() - 3]).is_err());
    assert!(FacetFile::read_meta(b"nope").is_err());
    // Stessi byte a ogni costruzione.
    let again = encoded(testmesh::islands(16, 12));
    let file2 = FacetFile { meshes: vec![again.encoded.mesh], streaming: again.encoded.streaming };
    assert_eq!(file2.write_meta(), bytes);
    assert_eq!(file2.streaming, file.streaming);
}

fn dag_ids(b: &Built, selection: &residency::Selection) -> Vec<u32> {
    let mut ids: Vec<u32> = selection
        .clusters
        .iter()
        .map(|loc| b.encoded.locations.iter().position(|l| l == loc).unwrap() as u32)
        .collect();
    ids.sort_unstable();
    ids
}

#[test]
fn tutto_residente_uguale_al_riferimento() {
    let b = encoded(testmesh::cube_sphere(48, Vec3::ZERO, 1.0, 0.05));
    let m = &b.encoded.mesh;
    let resident = vec![true; m.pages.len()];
    for view in views(Vec3::ZERO, 1.0) {
        let s = residency::select(m, |p| page_data(m, &b.encoded.streaming, p), &resident, &view);
        assert!(s.requested.is_empty());
        assert_eq!(dag_ids(&b, &s), cut::select_flat(&b.dag, &view));
    }
}

#[test]
fn residenza_parziale_senza_crepe() {
    let b = encoded(testmesh::cube_sphere(64, Vec3::ZERO, 1.0, 0.05));
    let m = &b.encoded.mesh;
    assert!(m.pages.len() > m.root_pages() + 4, "servono pagine di streaming: {}", m.pages.len());
    let mut seed = 0x1234_5678u32;
    let mut random = || {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        seed >> 8
    };
    for round in 0..40 {
        let mut resident: Vec<bool> = (0..m.pages.len()).map(|_| random() % 100 < (round * 5) as u32 % 100).collect();
        residency::close_over_dependencies(m, &mut resident);
        for view in views(Vec3::ZERO, 1.0).into_iter().chain([LodView::perspective(
            Vec3::new(1.2, 0.1, 0.0),
            1.2,
            900.0,
            1.0,
            0.01,
        )]) {
            let s = residency::select(m, |p| page_data(m, &b.encoded.streaming, p), &resident, &view);
            let ids = dag_ids(&b, &s);
            assert!(!ids.is_empty());
            let open = validate::open_edges(&b.dag, &b.mesh.positions, &ids);
            assert_eq!(open, 0, "giro {round}: crepe o sovrapposizioni con residenza parziale");
        }
    }
}

#[test]
fn solo_radici_e_convergenza() {
    let b = encoded(testmesh::cube_sphere(64, Vec3::ZERO, 1.0, 0.05));
    let m = &b.encoded.mesh;
    let view = LodView::perspective(Vec3::new(0.0, 0.0, 1.6), 1.0, 900.0, 1.0, 0.01);
    let mut resident = vec![false; m.pages.len()];
    residency::close_over_dependencies(m, &mut resident);
    // Streaming simulato senza limiti: si caricano le pagine richieste finché
    // non ne servono altre; il risultato deve essere quello tutto residente.
    for _ in 0..64 {
        let s = residency::select(m, |p| page_data(m, &b.encoded.streaming, p), &resident, &view);
        assert_eq!(validate::open_edges(&b.dag, &b.mesh.positions, &dag_ids(&b, &s)), 0);
        if s.requested.is_empty() {
            break;
        }
        for p in s.requested {
            resident[p as usize] = true;
        }
        residency::close_over_dependencies(m, &mut resident);
    }
    let s = residency::select(m, |p| page_data(m, &b.encoded.streaming, p), &resident, &view);
    assert!(s.requested.is_empty(), "lo streaming non converge");
    assert_eq!(dag_ids(&b, &s), cut::select_flat(&b.dag, &view));
}

#[test]
fn verifica_delle_pagine() {
    let b = encoded(testmesh::cube_sphere(32, Vec3::ZERO, 1.0, 0.05));
    let m = &b.encoded.mesh;
    for (p, entry) in m.pages.iter().enumerate() {
        let data = page_data(m, &b.encoded.streaming, p as u32);
        format::verify_page(data, entry.clusters).unwrap();
        let mut broken = data.to_vec();
        broken[PAGE_HEADER_WORDS_FOR_TEST + 1] = u32::MAX; // offset delle posizioni del primo cluster
        assert!(format::verify_page(&broken, entry.clusters).is_err());
    }
}

const PAGE_HEADER_WORDS_FOR_TEST: usize = format::PAGE_HEADER_WORDS;

#[test]
fn radici_a_livelli_diversi() {
    // Isole di dimensioni diverse: alcune smettono di semplificarsi prima
    // delle altre e lasciano radici su livelli diversi.
    let mut mesh = testmesh::islands(40, 6);
    let big = testmesh::cube_sphere(48, Vec3::new(-10.0, 0.0, 0.0), 3.0, 0.05);
    let base = mesh.positions.len() as u32;
    mesh.positions.extend(big.positions);
    mesh.normals.extend(big.normals);
    mesh.uvs.extend(big.uvs);
    mesh.indices.extend(big.indices.into_iter().map(|i| i + base));
    let b = encoded(mesh);
    let m = &b.encoded.mesh;
    let roots = m.root_pages();
    assert!(m.pages[..roots].iter().all(|p| p.root == 1));
    for (c, cluster) in b.dag.clusters.iter().enumerate() {
        if cluster.is_root() {
            assert!((b.encoded.locations[c].0 as usize) < roots, "radice fuori dalle pagine radice");
        }
    }
    let mut resident = vec![false; m.pages.len()];
    residency::close_over_dependencies(m, &mut resident);
    let view = LodView::perspective(Vec3::new(0.0, 5.0, 30.0), 1.0, 900.0, 1.0, 0.01);
    let s = residency::select(m, |p| page_data(m, &b.encoded.streaming, p), &resident, &view);
    assert!(!s.clusters.is_empty());
}
