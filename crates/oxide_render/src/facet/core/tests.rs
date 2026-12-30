//! Tests of the spec §9 conformance that can run without a GPU.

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
    dag::build(&mut mesh)
}

#[test]
fn sfera_invarianti_e_livelli() {
    let mesh = testmesh::cube_sphere(48, Vec3::ZERO, 1.0, 0.05);
    let dag = built(&mesh);
    validate::check_invariants(&dag).unwrap();
    assert_eq!(dag.leaf_triangles(), mesh.triangle_count());
    assert!(dag.levels.len() >= 4, "levels: {:?}", dag.levels);
    let roots = dag.roots().count();
    assert!(roots <= 4, "roots: {roots}, levels {:?}", dag.levels);
    // Each level roughly halves the triangles.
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
        assert_eq!(open, 0, "cracks in the cut from {:?}", view.position);
    }
}

#[test]
fn taglio_a_soglia_variabile_senza_crepe() {
    // View very close to the surface: the detail changes a lot from one
    // side of the sphere to the other, so the cut mixes all the levels.
    let mesh = testmesh::cube_sphere(64, Vec3::ZERO, 1.0, 0.05);
    let dag = built(&mesh);
    for pixels in [0.25f32, 1.0, 4.0, 16.0] {
        let view = LodView::perspective(Vec3::new(1.2, 0.1, 0.0), 1.2, 900.0, pixels, 0.01);
        let selection = cut::select_flat(&dag, &view);
        let levels: std::collections::BTreeSet<u32> =
            selection.iter().map(|&c| dag.clusters[c as usize].level).collect();
        assert_eq!(validate::open_edges(&dag, &mesh.positions, &selection), 0, "threshold {pixels}");
        validate::check_single_cut(&dag, &view).unwrap();
        if pixels >= 4.0 {
            assert!(levels.len() >= 2, "the cut uses a single level: {levels:?}");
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
    assert_eq!(listed, (0..dag.clusters.len() as u32).collect::<Vec<_>>(), "every cluster in a leaf");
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
    // From far away the cut must cost much less than the whole mesh.
    let far = LodView::perspective(Vec3::new(9.0, 0.0, 2000.0), 1.0, 900.0, 1.0, 0.01);
    let far_triangles = cut::triangles(&dag, &cut::select_flat(&dag, &far));
    assert!(far_triangles * 20 < mesh.triangle_count(), "{far_triangles} triangles from far away");
}

/// A meadow of loose blades, two triangles each: `count` × `count` of them.
fn loose_blades(count: usize) -> SourceMesh {
    let mut mesh = SourceMesh::default();
    for i in 0..count * count {
        let (x, y) = ((i % count) as f32 * 0.05, (i / count) as f32 * 0.05);
        // A different lean for every blade, so no two share a position.
        let lean = (i as f32 * 0.37).sin() * 0.02;
        let base = mesh.positions.len() as u32;
        for (dx, z) in [(-0.004f32, 0.0f32), (0.004, 0.0), (0.004, 0.3), (-0.004, 0.3)] {
            mesh.positions.push([x + dx + lean * z, y + lean * z * 0.5, z]);
            mesh.normals.push([0.0, 1.0, 0.0]);
            mesh.uvs.push([dx * 100.0 + 0.5, z / 0.3]);
        }
        mesh.indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    mesh
}

fn area_of(mesh: &SourceMesh, indices: &[u32]) -> f32 {
    indices.chunks_exact(3).map(|t| {
        let [a, b, c] = [t[0], t[1], t[2]].map(|i| mesh.position(i));
        0.5 * (b - a).cross(c - a).length()
    }).sum()
}

/// Coarse levels of foliage keep the area it covers: fewer blades, larger ones.
/// Collapsing edges (or pruning) would leave slivers or nothing, and a meadow
/// seen from ten metres would fall apart into specks.
#[test]
fn loose_pieces_keep_their_area() {
    let mut mesh = loose_blades(96);
    mesh.validate().unwrap();
    let source_vertices = mesh.positions.len();
    let dag = dag::build(&mut mesh);
    validate::check_invariants(&dag).unwrap();
    assert!(mesh.positions.len() > source_vertices, "enlarged blades are new vertices");
    assert_eq!((mesh.normals.len(), mesh.uvs.len()), (mesh.positions.len(), mesh.positions.len()));
    let level_area = |level: u32| -> f32 { dag.clusters.iter().filter(|c| c.level == level).map(|c| area_of(&mesh, &c.indices)).sum() };
    let level_triangles = |level: u32| -> usize { dag.clusters.iter().filter(|c| c.level == level).map(|c| c.triangle_count()).sum() };
    let full = level_area(0);
    let levels = dag.clusters.iter().map(|c| c.level).max().unwrap();
    assert!(levels >= 5, "levels: {levels}");
    for level in 1..=5 {
        let ratio = level_area(level) / full;
        assert!((0.8..=1.2).contains(&ratio), "level {level}: area ratio {ratio}");
        assert!(level_triangles(level) * 10 < level_triangles(level - 1) * 8, "level {level} did not shrink");
    }
    // Wider blades come in later: the error grows with the level.
    let error_of = |level: u32| dag.clusters.iter().filter(|c| c.level == level).map(|c| c.lod_error).fold(0.0f32, f32::max);
    assert!(error_of(1) > 0.0 && error_of(4) > error_of(1) * 2.0, "{} {}", error_of(1), error_of(4));
    // And every cut is still drawn once and only once.
    for view in views(Vec3::new(2.4, 2.4, 0.15), 3.0) {
        validate::check_single_cut(&dag, &view).unwrap();
    }
}

/// A few broad leaves among fine blades: no level may draw a piece much wider than
/// its error says, or taller than it was. A meadow of the Landscape template showed
/// blades like maize leaves at twenty metres, because the error was that of the
/// fine ones and every piece grew in length too.
#[test]
fn loose_pieces_are_never_larger_than_their_error() {
    let mut mesh = loose_blades(64);
    for blade in (0..64 * 64).step_by(9) {
        for corner in 0..4 {
            let vertex = &mut mesh.positions[blade * 4 + corner];
            let middle = (blade % 64) as f32 * 0.05;
            vertex[0] = middle + (vertex[0] - middle) * 6.0;
        }
    }
    let dag = dag::build(&mut mesh);
    for cluster in dag.clusters.iter().filter(|c| c.level > 0 && c.level <= 6) {
        for quad in cluster.indices.chunks_exact(3) {
            let [a, b, c] = [quad[0], quad[1], quad[2]].map(|i| mesh.position(i));
            let (low, high) = (a.z.min(b.z).min(c.z), a.z.max(b.z).max(c.z));
            // The blades are 30 cm tall, and grow in width first. Each end moves by half
            // of what the piece grows: that is the error of the typical blade, and the
            // worst one may be off by twice as much.
            let taller = high - low - 0.3;
            assert!(taller < 0.02 || taller < cluster.lod_error * 4.0, "level {}: {taller} m taller, error {}", cluster.level, cluster.lod_error);
            let width = (b - a).cross(c - a).length() / (high - low);
            // What was broad from the start (4.8 cm) is not an error. The base of a triangle
            // is twice its mean width, and the worst blade twice the typical one.
            assert!(width < 0.055 || width < cluster.lod_error * 4.2, "level {}: {width} m wide, error {}", cluster.level, cluster.lod_error);
        }
    }
}

/// Shingles are not leaves: where one goes the roof under it shows, so a level with fewer
/// of them comes in when a shingle is as wide as a pixel. As leaves they went when they
/// were two pixels wide.
#[test]
fn solid_pieces_go_when_one_is_as_wide_as_a_pixel() {
    // A roof of 20 by 30 cm shingles, two triangles each.
    let first_error = |solid: bool| {
        let mut mesh = SourceMesh { solid, ..SourceMesh::default() };
        for i in 0..64 * 64 {
            let (x, y) = ((i % 64) as f32 * 0.21, (i / 64) as f32 * 0.31);
            let base = mesh.positions.len() as u32;
            for (dx, dy) in [(0.0f32, 0.0f32), (0.2, 0.0), (0.2, 0.3), (0.0, 0.3)] {
                mesh.positions.push([x + dx, y + dy, (i % 7) as f32 * 0.001]);
                mesh.normals.push([0.0, 0.0, 1.0]);
                mesh.uvs.push([dx * 5.0, dy / 0.3]);
            }
            mesh.indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
        }
        mesh.validate().unwrap();
        let dag = dag::build(&mut mesh);
        validate::check_invariants(&dag).unwrap();
        dag.clusters.iter().filter(|c| c.level == 0).map(|c| c.parent_error).fold(f32::MAX, f32::min)
    };
    let (leaves, shingles) = (first_error(false), first_error(true));
    assert!(leaves < 0.16 && leaves < shingles, "as leaves: {leaves}");
    assert!(shingles >= 0.34, "a hole 20 cm wide counts twice, error {shingles}");
}

/// The same roof with shingles that have a thickness: closed pieces went with an error of
/// two centimetres, their thickness, when the simplification collapsed them along their own
/// plane.
#[test]
fn closed_plates_go_when_one_is_as_wide_as_a_pixel() {
    // For every level: its error, and how many of the 1600 pieces are still there.
    let levels = |size: Vec3| -> Vec<(f32, usize)> {
        let pitch = size + 0.01;
        let mut mesh = SourceMesh { solid: true, ..SourceMesh::default() };
        for i in 0..40 * 40 {
            let origin = Vec3::new((i % 40) as f32 * pitch.x, (i / 40) as f32 * pitch.y, (i % 7) as f32 * 0.001);
            let base = mesh.positions.len() as u32;
            for corner in 0..8u32 {
                let at = origin + size * Vec3::new((corner & 1) as f32, ((corner >> 1) & 1) as f32, ((corner >> 2) & 1) as f32);
                mesh.positions.push(at.to_array());
                mesh.normals.push([0.0, 0.0, 1.0]);
                mesh.uvs.push([at.x, at.y]);
            }
            for quad in [[0, 2, 3, 1], [4, 5, 7, 6], [0, 1, 5, 4], [2, 6, 7, 3], [0, 4, 6, 2], [1, 3, 7, 5]] {
                mesh.indices.extend([quad[0], quad[1], quad[2], quad[0], quad[2], quad[3]].map(|corner: u32| base + corner));
            }
        }
        mesh.validate().unwrap();
        let dag = dag::build(&mut mesh);
        validate::check_invariants(&dag).unwrap();
        let last = dag.clusters.iter().map(|c| c.level).max().unwrap();
        (1..=last)
            .map(|level| {
                let clusters = dag.clusters.iter().filter(|c| c.level == level);
                let error = clusters.clone().map(|c| c.lod_error).fold(0.0f32, f32::max);
                let pieces: std::collections::HashSet<(i32, i32)> = clusters
                    .flat_map(|c| c.indices.chunks_exact(3))
                    // Seen from above: a slab left with its lower face is a hole.
                    .filter(|t| {
                        let [a, b, c] = [t[0], t[1], t[2]].map(|i| mesh.position(i));
                        let normal = (b - a).cross(c - a);
                        normal.z > 0.5 * normal.length()
                    })
                    .map(|t| {
                        let middle = (mesh.position(t[0]) + mesh.position(t[1]) + mesh.position(t[2])) / 3.0;
                        ((middle.x / pitch.x).floor() as i32, (middle.y / pitch.y).floor() as i32)
                    })
                    .collect();
                (error, pieces.len())
            })
            .collect()
    };
    let shingles = levels(Vec3::new(0.2, 0.3, 0.02));
    assert!(shingles.iter().any(|(_, pieces)| *pieces < 1600), "it never gets lighter: {shingles:?}");
    for (error, pieces) in &shingles {
        assert!(*pieces == 1600 || *error >= 0.34, "{} shingles gone with an error of {error}: {shingles:?}", 1600 - pieces);
    }
    // Slabs of stone as thick as a third of their width: they passed for branches, and went when
    // they were as wide as two pixels.
    let slabs = levels(Vec3::new(0.3, 0.4, 0.1));
    assert!(slabs.iter().any(|(_, pieces)| *pieces < 1600), "it never gets lighter: {slabs:?}");
    for (error, pieces) in &slabs {
        assert!(*pieces == 1600 || *error >= 0.45, "{} slabs gone with an error of {error}: {slabs:?}", 1600 - pieces);
        // One in a hundred of them is not the roof from where one in two is.
        assert!(*pieces > 200 || *error >= 0.9, "only {pieces} slabs with an error of {error}: {slabs:?}");
    }
    // Square posts 3 cm thick: lines, that go when they are thinner than a pixel.
    let posts = levels(Vec3::new(0.03, 0.03, 1.0));
    assert!(posts.iter().any(|(error, pieces)| *pieces < 1600 && *error < 0.1), "{posts:?}");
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
        detail_floor: 0.0,
        solid: false,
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
    // A parent in place of its children, without the other parents of the group: hole.
    let group = &dag.groups[0];
    let mut mixed: Vec<u32> = leaves.iter().copied().filter(|c| !group.children.contains(c)).collect();
    mixed.push(group.parents[0]);
    if group.parents.len() > 1 {
        assert!(validate::open_edges(&dag, &mesh.positions, &mixed) > 0);
    }
}

#[test]
#[ignore = "prints the DAG numbers: cargo test -- --ignored --nocapture"]
fn stampa_statistiche() {
    for (name, mesh) in [
        ("sphere 128", testmesh::cube_sphere(128, Vec3::ZERO, 1.0, 0.05)),
        ("islands 100x16", testmesh::islands(100, 16)),
    ] {
        let t = oxide_platform::time::Instant::now();
        let dag = built(&mesh);
        let h = hierarchy::build(&dag);
        println!(
            "{name}: {} triangles, {} clusters, {} groups, {} roots, depth {}, {:?}",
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
            println!("  level {i}: {l:?} max error {max:.5}");
        }
        for d in [1.0f32, 3.0, 10.0, 100.0] {
            let v = LodView::perspective(Vec3::new(0.0, 0.0, d), 1.0, 900.0, 1.0, 0.01);
            let s = cut::select_flat(&dag, &v);
            println!("  distance {d}: {} clusters, {} triangles", s.len(), cut::triangles(&dag, &s));
        }
    }
}

// ---------------------------------------------------------------------------
// Paged format and streaming.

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
    let dag = dag::build(&mut mesh);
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
                    assert!((v.position[axis] - src[axis]).abs() <= step * 0.51, "position");
                }
                let n = b.mesh.normals[tri[k] as usize];
                let dot = v.normal[0] * n[0] + v.normal[1] * n[1] + v.normal[2] * n[2];
                assert!(dot > 0.9999, "normal {dot}");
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
                    assert!((v.color[i] - src[i].clamp(0.0, 1.0)).abs() <= 0.5 / 255.0 + 1e-6, "color {i}");
                }
            }
        }
    }
    // Without colors: no extra word and white on decode.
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
        assert!(n.dot(p) > 0.98, "a sphere's normal points outwards");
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
    // Same bytes at every build.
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
    assert!(m.pages.len() > m.root_pages() + 4, "streaming pages are needed: {}", m.pages.len());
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
            assert_eq!(open, 0, "round {round}: cracks or overlaps with partial residency");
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
    // Simulated streaming without limits: the requested pages are loaded until
    // no more are needed; the result must be the same as all resident.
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
    assert!(s.requested.is_empty(), "streaming does not converge");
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
        broken[PAGE_HEADER_WORDS_FOR_TEST + 1] = u32::MAX; // offset of the positions of the first cluster
        assert!(format::verify_page(&broken, entry.clusters).is_err());
    }
}

const PAGE_HEADER_WORDS_FOR_TEST: usize = format::PAGE_HEADER_WORDS;

#[test]
fn radici_a_livelli_diversi() {
    // Islands of different sizes: some stop simplifying before
    // the others and leave roots on different levels.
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
            assert!((b.encoded.locations[c].0 as usize) < roots, "root outside the root pages");
        }
    }
    let mut resident = vec![false; m.pages.len()];
    residency::close_over_dependencies(m, &mut resident);
    let view = LodView::perspective(Vec3::new(0.0, 5.0, 30.0), 1.0, 900.0, 1.0, 0.01);
    let s = residency::select(m, |p| page_data(m, &b.encoded.streaming, p), &resident, &view);
    assert!(!s.clusters.is_empty());
}

/// What the brush of the vertex colours works on: every vertex and triangle of the
/// source, read back from the pages.
#[test]
fn the_leaves_are_the_whole_mesh() {
    let mut mesh = testmesh::cube_sphere(24, Vec3::ZERO, 1.0, 0.05);
    mesh.validate().unwrap();
    let dag = dag::build(&mut mesh);
    let hierarchy = hierarchy::build(&dag);
    let encoded = super::encode::encode("ball", &mesh, &dag, &hierarchy, 16);
    let data = &encoded.mesh;
    let page = |index: u32| {
        let entry = &data.pages[index as usize];
        Ok::<_, ()>(if entry.root == 1 {
            std::borrow::Cow::Borrowed(&data.root_page_data[index as usize][..])
        } else {
            let start = entry.offset as usize;
            std::borrow::Cow::Owned(bytemuck::pod_collect_to_vec(&encoded.streaming[start..start + entry.bytes as usize]))
        })
    };
    let leaves = super::leaves::read(data, page).unwrap();
    assert_eq!(leaves.triangles.len(), mesh.triangle_count());
    let cells = (data.position_precision as f32).exp2();
    let source: std::collections::HashSet<[i32; 3]> = mesh.positions.iter().map(|p| p.map(|v| (v * cells).round() as i32)).collect();
    assert_eq!(leaves.places.len(), source.len(), "one vertex for each place");
    assert!(leaves.places.iter().all(|place| source.contains(place)));
    // A ball: the normals look out.
    for (place, normal) in leaves.places.iter().zip(&leaves.normals) {
        let out = Vec3::from_array(place.map(|v| v as f32)).normalize();
        assert!(out.dot(Vec3::from_array(*normal)) > 0.8);
    }
}
