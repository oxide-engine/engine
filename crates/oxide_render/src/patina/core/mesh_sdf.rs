//! Bake dei distance field delle mesh (cap. 05 §3.1 della specifica).
//!
//! Formato: volume a brick sparsi, 8×8×8 campioni da 8 bit per brick di cui
//! 7×7×7 unici (il bordo condiviso col brick vicino permette il filtro
//! trilineare hardware dentro l'atlas). Banda stretta di 4 voxel: i brick che
//! conterrebbero solo la distanza massima non si salvano, e un brick assente
//! vale "lontano" (`+band`).
//!
//! Differenze dalla specifica, annotate in `docs/patina.md`:
//! - un solo livello (il più dettagliato, l'unico che la specifica traccia);
//!   i mip grossolani per lo streaming arriveranno con Facet;
//! - segno dalla normale del triangolo più vicino (pseudo-normale sugli
//!   spigoli) invece che dal conteggio di raggi sulle facce posteriori.

use super::bvh::{Aabb, TriangleBvh, Vec3, add, dot, length_sq, scale, sub};
use rayon::prelude::*;

/// Campioni per lato di un brick nell'atlas.
pub const BRICK_SIZE: u32 = 8;
/// Campioni unici per lato (l'ultimo coincide col primo del brick dopo).
pub const BRICK_UNIQUE: u32 = 7;
/// Larghezza della banda stretta, in voxel.
pub const BAND_VOXELS: f32 = 4.0;
/// Indice di indirezione per un brick non salvato.
pub const NO_BRICK: u32 = u32::MAX;
/// Versione del formato: cambia la chiave della cache su disco.
pub const FORMAT_VERSION: u32 = 2;

#[derive(Clone, Copy, Debug)]
pub struct MeshSdfSettings {
    /// Densità desiderata (`r.DistanceFields.MaxPerMeshResolution` e scala per mesh,
    /// qui in voxel per metro).
    pub voxels_per_meter: f32,
    /// Voxel massimi per asse.
    pub max_voxels_per_axis: u32,
    /// Voxel minimi per asse, anche per mesh piccolissime.
    pub min_voxels_per_axis: u32,
}

impl Default for MeshSdfSettings {
    fn default() -> Self {
        // 10 voxel per metro (10 cm), al massimo 128 per asse come il limite della
        // specifica per mesh (`MaxPerMeshResolution`).
        Self { voxels_per_meter: 10.0, max_voxels_per_axis: 128, min_voxels_per_axis: 8 }
    }
}

/// Il distance field di una mesh, nello spazio locale della mesh.
#[derive(Clone, Debug, PartialEq)]
pub struct MeshSdf {
    /// Angolo minimo del volume (campione 0,0,0).
    pub volume_min: Vec3,
    /// Lato di un voxel, in unità della mesh.
    pub voxel_size: f32,
    /// Brick per asse.
    pub bricks: [u32; 3],
    /// Per brick (x più veloce): indice nel blocco `brick_data`, o [`NO_BRICK`].
    pub indirection: Vec<u32>,
    /// `BRICK_SIZE³` byte per brick salvato, x più veloce, poi y, poi z.
    pub brick_data: Vec<u8>,
    /// Frazione di triangoli che hanno facce posteriori visibili da fuori: per
    /// ora 0 (la specifica la usa per le mesh "per lo più a doppia faccia").
    pub two_sided_fraction: f32,
}

impl MeshSdf {
    /// Distanza massima rappresentata (± `band`).
    pub fn band(&self) -> f32 {
        BAND_VOXELS * self.voxel_size
    }

    pub fn volume_max(&self) -> Vec3 {
        let size = scale(
            [self.bricks[0] as f32, self.bricks[1] as f32, self.bricks[2] as f32],
            BRICK_UNIQUE as f32 * self.voxel_size,
        );
        add(self.volume_min, size)
    }

    pub fn brick_count(&self) -> usize {
        self.brick_data.len() / (BRICK_SIZE * BRICK_SIZE * BRICK_SIZE) as usize
    }

    /// Codifica di una distanza: `saturate(d / (2 band) + 0.5)` su 8 bit.
    pub fn encode(distance: f32, band: f32) -> u8 {
        ((distance / (2.0 * band) + 0.5).clamp(0.0, 1.0) * 255.0).round() as u8
    }

    pub fn decode(encoded: u8, band: f32) -> f32 {
        (encoded as f32 / 255.0 - 0.5) * 2.0 * band
    }

    /// Campiona il distance field con interpolazione trilineare (come la GPU).
    pub fn sample(&self, p: Vec3) -> f32 {
        let band = self.band();
        let u = scale(sub(p, self.volume_min), 1.0 / self.voxel_size);
        let max = [
            (self.bricks[0] * BRICK_UNIQUE) as f32,
            (self.bricks[1] * BRICK_UNIQUE) as f32,
            (self.bricks[2] * BRICK_UNIQUE) as f32,
        ];
        if (0..3).any(|i| u[i] < 0.0 || u[i] > max[i]) {
            return band;
        }
        let brick = [
            ((u[0] / BRICK_UNIQUE as f32) as u32).min(self.bricks[0] - 1),
            ((u[1] / BRICK_UNIQUE as f32) as u32).min(self.bricks[1] - 1),
            ((u[2] / BRICK_UNIQUE as f32) as u32).min(self.bricks[2] - 1),
        ];
        let slot = self.indirection[self.brick_linear(brick)];
        if slot == NO_BRICK {
            return band;
        }
        let local = [
            u[0] - (brick[0] * BRICK_UNIQUE) as f32,
            u[1] - (brick[1] * BRICK_UNIQUE) as f32,
            u[2] - (brick[2] * BRICK_UNIQUE) as f32,
        ];
        let base = [local[0].floor().min(6.0), local[1].floor().min(6.0), local[2].floor().min(6.0)];
        let f = [local[0] - base[0], local[1] - base[1], local[2] - base[2]];
        let at = |x: u32, y: u32, z: u32| {
            let offset = slot as usize * 512 + (z * 64 + y * 8 + x) as usize;
            Self::decode(self.brick_data[offset], band)
        };
        let (x0, y0, z0) = (base[0] as u32, base[1] as u32, base[2] as u32);
        let mut value = 0.0;
        for (dz, wz) in [(0, 1.0 - f[2]), (1, f[2])] {
            for (dy, wy) in [(0, 1.0 - f[1]), (1, f[1])] {
                for (dx, wx) in [(0, 1.0 - f[0]), (1, f[0])] {
                    value += wx * wy * wz * at(x0 + dx, y0 + dy, z0 + dz);
                }
            }
        }
        value
    }

    fn brick_linear(&self, b: [u32; 3]) -> usize {
        ((b[2] * self.bricks[1] + b[1]) * self.bricks[0] + b[0]) as usize
    }
}

/// Distanza con segno da un punto alla mesh, limitata a `limit`.
fn signed_distance(bvh: &TriangleBvh, p: Vec3, limit: f32, voxel: f32) -> f32 {
    let Some(nearest) = bvh.nearest(p, limit) else {
        return limit;
    };
    let distance = nearest.distance_sq.sqrt();
    let to_point = sub(p, nearest.point);
    // Se il punto più vicino è dentro la faccia basta la sua normale; su uno
    // spigolo o un vertice si sommano le normali dei triangoli che lo toccano.
    let tolerance = (distance * 1e-3).max(1e-6);
    let normal = bvh.normal_sum_within(p, distance + tolerance);
    let side = dot(to_point, normal);
    let side = if side.abs() < 1e-12 { dot(to_point, bvh.face_normal(nearest.triangle)) } else { side };
    if side >= 0.0 {
        return distance;
    }
    // Dietro la superficie. Dentro un solido la distanza è negativa; dietro un
    // foglio aperto (Sponza: una primitiva per materiale, e le mesh divise in
    // pezzi) non c'è niente. Con il segno della sola faccia più vicina, tutto
    // lo spazio dietro il foglio diventava un guscio fantasma spesso la banda
    // (4 voxel): i raggi lo colpivano dove non c'è geometria. Il foglio aperto
    // diventa invece una lastra spessa un voxel, che i raggi vedono dai due lati.
    if distance <= 0.5 * voxel || enclosed(bvh, p) {
        -distance
    } else {
        distance - voxel
    }
}

/// Il punto è dentro un solido: quasi tutti i raggi che partono da lì
/// colpiscono per primo il retro di una faccia.
fn enclosed(bvh: &TriangleBvh, p: Vec3) -> bool {
    const RAYS: u32 = 12;
    const ESCAPES: u32 = 3;
    let mut escapes = 0;
    for i in 0..RAYS {
        // Spirale di Fibonacci: direzioni uniformi sulla sfera.
        let z = 1.0 - (2 * i + 1) as f32 / RAYS as f32;
        let r = (1.0 - z * z).sqrt();
        let phi = i as f32 * 2.399_963_2;
        let dir = [r * phi.cos(), r * phi.sin(), z];
        let back = bvh
            .ray_closest(p, dir, 0.0, f32::MAX, u32::MAX)
            .is_some_and(|hit| dot(dir, bvh.face_normal(hit.triangle)) > 0.0);
        if !back {
            escapes += 1;
            if escapes > ESCAPES {
                return false;
            }
        }
    }
    true
}

/// Calcola il distance field di una mesh indicizzata a triangoli.
pub fn bake(positions: &[Vec3], indices: &[u32], settings: &MeshSdfSettings) -> Option<MeshSdf> {
    let bvh = TriangleBvh::new(positions, indices);
    if bvh.triangle_count() == 0 {
        return None;
    }
    let bounds = bvh.bounds();
    let extent = bounds.extent();
    let largest = extent[0].max(extent[1]).max(extent[2]).max(1e-4);
    let pad = 2.0 * BAND_VOXELS;
    // Densità desiderata, poi i limiti per asse (contando il bordo di banda).
    let mut voxel = 1.0 / settings.voxels_per_meter.max(1e-3);
    voxel = voxel.max(largest / (settings.max_voxels_per_axis as f32 - pad).max(1.0));
    voxel = voxel.min(largest / settings.min_voxels_per_axis.max(1) as f32);
    let band = BAND_VOXELS * voxel;
    let volume_min = sub(bounds.min, [band; 3]);
    let bricks = [0, 1, 2].map(|i| {
        let voxels = ((extent[i] + 2.0 * band) / voxel).ceil() as u32;
        voxels.div_ceil(BRICK_UNIQUE).max(1)
    });
    let brick_world = BRICK_UNIQUE as f32 * voxel;
    let total = (bricks[0] * bricks[1] * bricks[2]) as usize;

    // Ogni brick si calcola da solo, in parallelo. Un brick lontano dalla
    // superficie più del raggio del brick più la banda è tutto "lontano".
    let half_diagonal = 0.5 * brick_world * 3f32.sqrt();
    let results: Vec<Option<Vec<u8>>> = (0..total)
        .into_par_iter()
        .map(|linear| {
            let b = [
                (linear as u32) % bricks[0],
                (linear as u32 / bricks[0]) % bricks[1],
                linear as u32 / (bricks[0] * bricks[1]),
            ];
            let origin = add(volume_min, scale([b[0] as f32, b[1] as f32, b[2] as f32], brick_world));
            let center = add(origin, [0.5 * brick_world; 3]);
            let reach = half_diagonal + band;
            bvh.nearest(center, reach)?;
            let mut data = vec![0u8; 512];
            let mut any_in_band = false;
            for z in 0..BRICK_SIZE {
                for y in 0..BRICK_SIZE {
                    for x in 0..BRICK_SIZE {
                        let p = add(origin, scale([x as f32, y as f32, z as f32], voxel));
                        let d = signed_distance(&bvh, p, band * 1.01, voxel);
                        let encoded = MeshSdf::encode(d, band);
                        any_in_band |= encoded < 255;
                        data[(z * 64 + y * 8 + x) as usize] = encoded;
                    }
                }
            }
            any_in_band.then_some(data)
        })
        .collect();

    let mut indirection = vec![NO_BRICK; total];
    let mut brick_data = Vec::new();
    for (linear, data) in results.into_iter().enumerate() {
        if let Some(data) = data {
            indirection[linear] = (brick_data.len() / 512) as u32;
            brick_data.extend_from_slice(&data);
        }
    }
    Some(MeshSdf { volume_min, voxel_size: voxel, bricks, indirection, brick_data, two_sided_fraction: 0.0 })
}

/// Box del volume (con la banda), nello spazio della mesh.
pub fn volume_bounds(sdf: &MeshSdf) -> Aabb {
    Aabb { min: sdf.volume_min, max: sdf.volume_max() }
}

// ---- Serializzazione per la cache su disco ------------------------------------

const MAGIC: &[u8; 4] = b"PSDF";

impl MeshSdf {
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(64 + self.indirection.len() * 4 + self.brick_data.len());
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
        for v in self.volume_min {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(&self.voxel_size.to_le_bytes());
        for b in self.bricks {
            out.extend_from_slice(&b.to_le_bytes());
        }
        out.extend_from_slice(&self.two_sided_fraction.to_le_bytes());
        out.extend_from_slice(&(self.brick_data.len() as u64).to_le_bytes());
        for i in &self.indirection {
            out.extend_from_slice(&i.to_le_bytes());
        }
        out.extend_from_slice(&self.brick_data);
        out
    }

    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let mut cursor = bytes;
        let mut take = |n: usize| -> Option<&[u8]> {
            if cursor.len() < n {
                return None;
            }
            let (head, tail) = cursor.split_at(n);
            cursor = tail;
            Some(head)
        };
        if take(4)? != MAGIC {
            return None;
        }
        let u32_at = |b: &[u8]| u32::from_le_bytes(b.try_into().unwrap());
        let f32_at = |b: &[u8]| f32::from_le_bytes(b.try_into().unwrap());
        if u32_at(take(4)?) != FORMAT_VERSION {
            return None;
        }
        let volume_min = [f32_at(take(4)?), f32_at(take(4)?), f32_at(take(4)?)];
        let voxel_size = f32_at(take(4)?);
        let bricks = [u32_at(take(4)?), u32_at(take(4)?), u32_at(take(4)?)];
        let two_sided_fraction = f32_at(take(4)?);
        let data_len = u64::from_le_bytes(take(8)?.try_into().unwrap()) as usize;
        let count = (bricks[0] as usize).checked_mul(bricks[1] as usize)?.checked_mul(bricks[2] as usize)?;
        let indirection = take(count.checked_mul(4)?)?.chunks_exact(4).map(u32_at).collect();
        let brick_data = take(data_len)?.to_vec();
        Some(MeshSdf { volume_min, voxel_size, bricks, indirection, brick_data, two_sided_fraction })
    }
}

/// Chiave stabile del contenuto di una mesh, per la cache dei bake.
pub fn content_key(positions: &[Vec3], indices: &[u32], settings: &MeshSdfSettings) -> u64 {
    // FNV-1a a 64 bit: stabile tra versioni del compilatore, al contrario di `DefaultHasher`.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut feed = |bytes: &[u8]| {
        for &b in bytes {
            hash ^= b as u64;
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    feed(&FORMAT_VERSION.to_le_bytes());
    feed(&settings.voxels_per_meter.to_le_bytes());
    feed(&settings.max_voxels_per_axis.to_le_bytes());
    feed(&settings.min_voxels_per_axis.to_le_bytes());
    for p in positions {
        for v in p {
            feed(&v.to_le_bytes());
        }
    }
    for i in indices {
        feed(&i.to_le_bytes());
    }
    hash
}

#[allow(dead_code)]
fn _assert_send_sync() {
    fn check<T: Send + Sync>() {}
    check::<MeshSdf>();
    let _ = length_sq;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Un cubo di lato 1 centrato nell'origine, facce verso l'esterno.
    fn cube() -> (Vec<Vec3>, Vec<u32>) {
        let p = vec![
            [-0.5, -0.5, -0.5], [0.5, -0.5, -0.5], [0.5, 0.5, -0.5], [-0.5, 0.5, -0.5],
            [-0.5, -0.5, 0.5], [0.5, -0.5, 0.5], [0.5, 0.5, 0.5], [-0.5, 0.5, 0.5],
        ];
        let i = vec![
            0, 2, 1, 0, 3, 2, // -z
            4, 5, 6, 4, 6, 7, // +z
            0, 1, 5, 0, 5, 4, // -y
            3, 6, 2, 3, 7, 6, // +y
            0, 4, 7, 0, 7, 3, // -x
            1, 2, 6, 1, 6, 5, // +x
        ];
        (p, i)
    }

    fn box_sdf(p: Vec3) -> f32 {
        let q = [p[0].abs() - 0.5, p[1].abs() - 0.5, p[2].abs() - 0.5];
        let outside = length_sq([q[0].max(0.0), q[1].max(0.0), q[2].max(0.0)]).sqrt();
        outside + q[0].max(q[1]).max(q[2]).min(0.0)
    }

    #[test]
    fn cube_distance_field_matches_analytic_within_band() {
        let (p, i) = cube();
        let sdf = bake(&p, &i, &MeshSdfSettings { voxels_per_meter: 32.0, ..Default::default() }).unwrap();
        let band = sdf.band();
        let tolerance = sdf.voxel_size * 0.6;
        for k in 0..400 {
            let q = [
                (k as f32 * 0.618).fract() * 1.4 - 0.7,
                (k as f32 * 0.414).fract() * 1.4 - 0.7,
                (k as f32 * 0.732).fract() * 1.4 - 0.7,
            ];
            let exact = box_sdf(q);
            if exact.abs() > band * 0.8 {
                continue;
            }
            let got = sdf.sample(q);
            assert!((got - exact).abs() < tolerance, "p {q:?}: {got} vs {exact}");
        }
        // Lontano dalla superficie (dentro o fuori) si legge la banda: niente brick.
        assert!(sdf.brick_count() < sdf.indirection.len());
    }

    #[test]
    fn open_sheets_have_no_phantom_shell_behind_them() {
        // Un foglio orizzontale che guarda in su, come il pavimento di un pezzo.
        let p = vec![[-2.0, 0.0, -2.0], [2.0, 0.0, -2.0], [2.0, 0.0, 2.0], [-2.0, 0.0, 2.0]];
        let sdf = bake(&p, &[0, 2, 1, 0, 3, 2], &MeshSdfSettings::default()).unwrap();
        let v = sdf.voxel_size;
        // Davanti la distanza è quella vera.
        assert!((sdf.sample([0.1, 2.0 * v, 0.1]) - 2.0 * v).abs() < 0.6 * v);
        // Dietro, oltre la lastra di un voxel, si è fuori: niente guscio.
        assert!(sdf.sample([0.1, -2.5 * v, 0.1]) > 0.9 * v, "{}", sdf.sample([0.1, -2.5 * v, 0.1]));
        // Dentro la lastra la distanza sta sotto la soglia del trace (un quarto di
        // voxel), comunque cada la griglia: un raggio la vede dai due lati.
        for offset in 0..10 {
            let lift = offset as f32 * 0.1 * v;
            let shifted: Vec<Vec3> = p.iter().map(|q| [q[0], q[1] + lift, q[2]]).collect();
            let sdf = bake(&shifted, &[0, 2, 1, 0, 3, 2], &MeshSdfSettings::default()).unwrap();
            let lowest = (0..20).map(|k| sdf.sample([0.1, lift - 0.05 * k as f32 * v, 0.1])).fold(f32::MAX, f32::min);
            assert!(lowest < 0.25 * v, "griglia spostata di {lift}: {lowest}");
        }
    }

    #[test]
    fn solids_open_at_the_cuts_stay_solid_inside() {
        // Una colonna quadrata tagliata sopra e sotto (solo le facce laterali).
        let (h, w) = (2.0, 0.4);
        let p = vec![
            [-w, -h, -w], [w, -h, -w], [w, h, -w], [-w, h, -w],
            [-w, -h, w], [w, -h, w], [w, h, w], [-w, h, w],
        ];
        let i = vec![0, 2, 1, 0, 3, 2, 4, 5, 6, 4, 6, 7, 0, 4, 7, 0, 7, 3, 1, 2, 6, 1, 6, 5];
        let sdf = bake(&p, &i, &MeshSdfSettings::default()).unwrap();
        let v = sdf.voxel_size;
        assert!(sdf.sample([w - 2.0 * v, 0.0, 0.0]) < -1.0 * v, "{}", sdf.sample([w - 2.0 * v, 0.0, 0.0]));
        assert!(sdf.sample([w + 2.0 * v, 0.0, 0.0]) > 1.0 * v);
    }

    #[test]
    fn bytes_round_trip() {
        let (p, i) = cube();
        let sdf = bake(&p, &i, &MeshSdfSettings::default()).unwrap();
        assert_eq!(MeshSdf::from_bytes(&sdf.to_bytes()), Some(sdf));
    }

    #[test]
    fn resolution_respects_limits() {
        // Una mesh lunga 100 m: al massimo 128 voxel per asse.
        let p = vec![[0.0, 0.0, 0.0], [100.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
        let sdf = bake(&p, &[0, 1, 2], &MeshSdfSettings::default()).unwrap();
        assert!(sdf.bricks[0] * BRICK_UNIQUE <= 128 + BRICK_UNIQUE);
        let _ = volume_bounds(&sdf);
    }
}
