//! Mesh procedurali per i test e le prove del builder.

use glam::Vec3;

use super::dag::SourceMesh;

/// Sfera ottenuta da un cubo con `n`×`n` quadrati per faccia, con rilievo
/// pseudo-casuale. Ogni faccia ha i suoi vertici: sugli spigoli del cubo i
/// vertici sono duplicati con UV diverse ma posizione identica bit per bit,
/// come le cuciture di una mesh vera. La superficie è chiusa.
pub fn cube_sphere(n: u32, center: Vec3, radius: f32, bumps: f32) -> SourceMesh {
    let mut mesh = SourceMesh::default();
    // Faccia: (asse normale, segno). I punti sono calcolati dalle coordinate
    // intere sul reticolo del cubo, così lo stesso punto visto da due facce
    // dà esattamente gli stessi float.
    let faces: [(usize, i32); 6] = [(0, 1), (0, -1), (1, 1), (1, -1), (2, 1), (2, -1)];
    for (axis, sign) in faces {
        let base = mesh.positions.len() as u32;
        for j in 0..=n {
            for i in 0..=n {
                let mut lattice = [0i32; 3];
                lattice[axis] = sign * n as i32;
                let (u_axis, v_axis) = ((axis + 1) % 3, (axis + 2) % 3);
                // Orientamento coerente: invertiamo u sulle facce negative.
                let ui = if sign > 0 { i as i32 } else { n as i32 - i as i32 };
                lattice[u_axis] = 2 * ui - n as i32;
                lattice[v_axis] = 2 * j as i32 - n as i32;
                lattice[axis] = sign * n as i32;
                let cube = Vec3::new(lattice[0] as f32, lattice[1] as f32, lattice[2] as f32) / n as f32;
                let dir = cube.normalize();
                let r = radius * (1.0 + bumps * noise(dir * 4.0));
                let p = center + dir * r;
                mesh.positions.push(p.to_array());
                mesh.normals.push(dir.to_array());
                mesh.uvs.push([i as f32 / n as f32, j as f32 / n as f32]);
            }
        }
        let row = n + 1;
        for j in 0..n {
            for i in 0..n {
                let a = base + j * row + i;
                let (b, c, d) = (a + 1, a + row, a + row + 1);
                mesh.indices.extend_from_slice(&[a, b, d, a, d, c]);
            }
        }
    }
    mesh
}

/// Many small spheres apart from each other on the ground, as the candles of Sponza.
pub fn islands(count: u32, n: u32) -> SourceMesh {
    let mut mesh = SourceMesh::default();
    let side = (count as f32).sqrt().ceil() as u32;
    for k in 0..count {
        let center = Vec3::new((k / side) as f32 * 3.0, (k % side) as f32 * 3.0, 0.0);
        let part = cube_sphere(n, center, 1.0, 0.1);
        let base = mesh.positions.len() as u32;
        mesh.positions.extend(part.positions);
        mesh.normals.extend(part.normals);
        mesh.uvs.extend(part.uvs);
        mesh.indices.extend(part.indices.into_iter().map(|i| i + base));
    }
    mesh
}

/// Rumore liscio e deterministico in [-1, 1].
fn noise(p: Vec3) -> f32 {
    (p.x * 1.7 + p.y * 0.3).sin() * (p.y * 2.1 - p.z * 0.7).cos() * 0.6 + (p.z * 3.3 + p.x * 1.1).sin() * 0.4
}
