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
