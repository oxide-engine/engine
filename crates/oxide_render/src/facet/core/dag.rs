//! Costruzione del DAG di livelli di dettaglio (spec §3.2–3.3).
//!
//! 1. I triangoli si dividono in cluster foglia da al più 128 triangoli.
//! 2. A ogni livello i cluster si raggruppano (gruppi da ~16), ogni gruppo si
//!    fonde, si semplifica a metà con **bloccati i vertici condivisi con altri
//!    gruppi** e si ridivide in cluster genitori.
//! 3. Ogni genitore riceve `errore = max(errore di semplificazione, errori dei
//!    figli)` e una sfera che contiene le sfere dei figli: errori e sfere sono
//!    monotoni salendo nel DAG (invarianti I1 e I2).
//!
//! La semplificazione restituisce indici nel buffer dei vertici originale:
//! nessun vertice viene spostato, quindi i vertici bloccati restano identici
//! bit per bit (invariante I3) e tutti i livelli condividono gli stessi vertici.

use std::collections::HashMap;

use glam::Vec3;
use meshopt::{SimplifyOptions, VertexDataAdapter};
use rayon::prelude::*;

use super::math::{Aabb, Sphere};

/// Al più tanti triangoli per cluster (spec §3.2).
pub const MAX_CLUSTER_TRIANGLES: usize = 128;
/// Al più tanti vertici per cluster: gli indici locali stanno in un byte.
pub const MAX_CLUSTER_VERTICES: usize = 255;
/// Dimensione obiettivo di un gruppo, in cluster (spec: 8–32).
pub const GROUP_TARGET: usize = 16;
/// Fino a tanti cluster il livello diventa un gruppo solo.
pub const GROUP_MAX: usize = 32;
/// Un gruppo che non scende sotto questa frazione dei triangoli non è
/// semplificato: i suoi cluster passano al livello successivo così come sono.
pub const STALL_RATIO: f32 = 0.85;
/// Errore del genitore dei cluster radice: "infinito" (spec §3.3).
pub const ROOT_PARENT_ERROR: f32 = f32::INFINITY;
/// Indice di gruppo assente.
pub const NO_GROUP: u32 = u32::MAX;

/// Mesh in ingresso: lista di triangoli indicizzata.
#[derive(Clone, Debug, Default)]
pub struct SourceMesh {
    pub positions: Vec<[f32; 3]>,
    /// Vuoto oppure uno per vertice.
    pub normals: Vec<[f32; 3]>,
    /// Vuoto oppure uno per vertice.
    pub uvs: Vec<[f32; 2]>,
    /// Colori per vertice (RGBA lineare): vuoto oppure uno per vertice.
    pub colors: Vec<[f32; 4]>,
    pub indices: Vec<u32>,
}

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum SourceError {
    #[error("the index count ({0}) is not a multiple of 3")]
    NotTriangles(usize),
    #[error("index {index} is outside the {vertices} vertices")]
    IndexOutOfRange { index: u32, vertices: usize },
    #[error("{attribute}: {found} values for {expected} vertices")]
    AttributeCount { attribute: &'static str, found: usize, expected: usize },
    #[error("empty mesh")]
    Empty,
}

impl SourceMesh {
    pub fn triangle_count(&self) -> usize {
        self.indices.len() / 3
    }

    /// Controlla la forma dei dati e sostituisce i valori non finiti con zero
    /// (un NaN in un vertice renderebbe inutilizzabili errori e sfere).
    pub fn validate(&mut self) -> Result<(), SourceError> {
        if self.indices.is_empty() {
            return Err(SourceError::Empty);
        }
        if self.indices.len() % 3 != 0 {
            return Err(SourceError::NotTriangles(self.indices.len()));
        }
        let n = self.positions.len();
        if let Some(&index) = self.indices.iter().find(|&&i| i as usize >= n) {
            return Err(SourceError::IndexOutOfRange { index, vertices: n });
        }
        for (attribute, found) in
            [("normali", self.normals.len()), ("uv", self.uvs.len()), ("colori", self.colors.len())]
        {
            if found != 0 && found != n {
                return Err(SourceError::AttributeCount { attribute, found, expected: n });
            }
        }
        let scrub = |v: &mut f32| {
            if !v.is_finite() {
                *v = 0.0;
            }
        };
        self.positions.iter_mut().flatten().for_each(scrub);
        self.normals.iter_mut().flatten().for_each(scrub);
        self.uvs.iter_mut().flatten().for_each(scrub);
        self.colors.iter_mut().flatten().for_each(scrub);
        Ok(())
    }

    pub fn position(&self, vertex: u32) -> Vec3 {
        Vec3::from_array(self.positions[vertex as usize])
    }
}

/// Normali lisce per vertice, somma delle normali dei triangoli pesate per
/// area (per le mesh che non ne hanno).
pub fn smooth_normals(positions: &[[f32; 3]], indices: &[u32]) -> Vec<[f32; 3]> {
    let mut sums = vec![Vec3::ZERO; positions.len()];
    for t in indices.chunks_exact(3) {
        let [a, b, c] = [t[0], t[1], t[2]].map(|i| Vec3::from_array(positions[i as usize]));
        // Il prodotto vettoriale è lungo il doppio dell'area: il peso viene da sé.
        let n = (b - a).cross(c - a);
        for &i in t {
            sums[i as usize] += n;
        }
    }
    sums.iter().map(|n| n.try_normalize().unwrap_or(Vec3::Z).to_array()).collect()
}

/// Un cluster di un livello qualsiasi del DAG.
#[derive(Clone, Debug, PartialEq)]
pub struct Cluster {
    /// Lista di triangoli, indici nei vertici della [`SourceMesh`].
    pub indices: Vec<u32>,
    /// Box e sfera dei triangoli: servono al culling.
    pub aabb: Aabb,
    pub bounds: Sphere,
    /// Errore e sfera di questo cluster: si disegna quando l'errore proiettato
    /// è al più un pixel.
    pub lod_error: f32,
    pub lod_sphere: Sphere,
    /// Errore e sfera del gruppo che lo semplifica: si disegna solo se quelli
    /// proiettati superano un pixel. Per le radici l'errore è infinito.
    pub parent_error: f32,
    pub parent_sphere: Sphere,
    /// Livello a cui è nato (0 = foglie).
    pub level: u32,
    /// Gruppo di cui è figlio, o [`NO_GROUP`] per le radici.
    pub group: u32,
    /// Gruppo che lo ha prodotto, o [`NO_GROUP`] per le foglie.
    pub generating_group: u32,
}

impl Cluster {
    pub fn triangle_count(&self) -> usize {
        self.indices.len() / 3
    }

    pub fn is_root(&self) -> bool {
        self.group == NO_GROUP
    }
}

/// Un gruppo: figli fusi, semplificati e ridivisi nei genitori.
#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub level: u32,
    pub children: Vec<u32>,
    pub parents: Vec<u32>,
    /// Errore e sfera condivisi da tutti i genitori (invariante I2).
    pub error: f32,
    pub sphere: Sphere,
    /// Errore restituito dal semplificatore, prima del massimo con i figli.
    pub simplify_error: f32,
}

/// Numeri di un livello del DAG.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LevelStats {
    pub clusters: usize,
    pub triangles: usize,
    pub groups: usize,
    /// Gruppi che non si sono semplificati abbastanza: passano oltre.
    pub stalled: usize,
}

#[derive(Clone, Debug, Default)]
pub struct Dag {
    pub clusters: Vec<Cluster>,
    pub groups: Vec<Group>,
    pub levels: Vec<LevelStats>,
}

impl Dag {
    pub fn roots(&self) -> impl Iterator<Item = (u32, &Cluster)> {
        self.clusters.iter().enumerate().filter(|(_, c)| c.is_root()).map(|(i, c)| (i as u32, c))
    }

    pub fn leaf_triangles(&self) -> usize {
        self.clusters.iter().filter(|c| c.level == 0).map(Cluster::triangle_count).sum()
    }
}

/// Mappa ogni vertice al primo vertice con la stessa posizione (bit per bit,
/// con -0 uguale a +0). Adiacenze e blocchi si calcolano su questi indici, non
/// su quelli originali, così le cuciture di UV e normali non separano i gruppi.
pub fn position_remap(positions: &[[f32; 3]]) -> Vec<u32> {
    let key = |p: &[f32; 3]| p.map(|v| if v == 0.0 { 0u32 } else { v.to_bits() });
    let mut first: HashMap<[u32; 3], u32> = HashMap::with_capacity(positions.len());
    positions
        .iter()
        .enumerate()
        .map(|(i, p)| *first.entry(key(p)).or_insert(i as u32))
        .collect()
}

fn adapter(positions: &[[f32; 3]]) -> VertexDataAdapter<'_> {
    VertexDataAdapter::new(bytemuck::cast_slice(positions), 12, 0).expect("posizioni valide")
}

fn cluster_from_indices(mesh: &SourceMesh, indices: Vec<u32>, level: u32) -> Cluster {
    let points = indices.iter().map(|&i| mesh.position(i));
    let aabb = Aabb::from_points(points.clone());
    let bounds = Sphere::from_points(points);
    Cluster {
        indices,
        aabb,
        bounds,
        lod_error: 0.0,
        lod_sphere: bounds,
        parent_error: ROOT_PARENT_ERROR,
        parent_sphere: bounds,
        level,
        group: NO_GROUP,
        generating_group: NO_GROUP,
    }
}

/// Divide una lista di triangoli in cluster. Restituisce le liste di indici
/// nella numerazione di `positions`.
fn split_into_clusters(indices: &[u32], positions: &[[f32; 3]]) -> Vec<Vec<u32>> {
    let meshlets = meshopt::build_meshlets(
        indices,
        &adapter(positions),
        MAX_CLUSTER_VERTICES,
        MAX_CLUSTER_TRIANGLES,
        0.0,
    );
    meshlets
        .iter()
        .map(|m| m.triangles.iter().map(|&t| m.vertices[t as usize]).collect())
        .collect()
}

/// Costruisce il DAG di una mesh.
pub fn build(mesh: &SourceMesh) -> Dag {
    let remap = position_remap(&mesh.positions);
    let mut dag = Dag::default();

    for indices in split_into_clusters(&mesh.indices, &mesh.positions) {
        dag.clusters.push(cluster_from_indices(mesh, indices, 0));
    }
    let mut current: Vec<u32> = (0..dag.clusters.len() as u32).collect();
    let mut level = 0u32;

    while current.len() > 1 {
        let groups = partition(&dag, &current, &remap, &mesh.positions);
        let locked = locked_vertices(&dag, &groups, &remap);

        let reduced: Vec<Option<Reduced>> = groups
            .par_iter()
            .map(|children| reduce_group(mesh, &dag, children, &locked, &remap))
            .collect();

        let mut stats = LevelStats {
            clusters: current.len(),
            triangles: current.iter().map(|&c| dag.clusters[c as usize].triangle_count()).sum(),
            groups: groups.len(),
            stalled: 0,
        };
        let mut next = Vec::new();
        for (children, reduced) in groups.into_iter().zip(reduced) {
            let Some(reduced) = reduced else {
                stats.stalled += 1;
                next.extend_from_slice(&children);
                continue;
            };
            let group_index = dag.groups.len() as u32;
            let mut parents = Vec::with_capacity(reduced.parents.len());
            for indices in reduced.parents {
                let mut parent = cluster_from_indices(mesh, indices, level + 1);
                parent.lod_error = reduced.error;
                parent.lod_sphere = reduced.sphere;
                parent.parent_sphere = reduced.sphere;
                parent.generating_group = group_index;
                parents.push(dag.clusters.len() as u32);
                dag.clusters.push(parent);
            }
            for &child in &children {
                let child = &mut dag.clusters[child as usize];
                child.group = group_index;
                child.parent_error = reduced.error;
                child.parent_sphere = reduced.sphere;
            }
            next.extend_from_slice(&parents);
            dag.groups.push(Group {
                level,
                children,
                parents,
                error: reduced.error,
                sphere: reduced.sphere,
                simplify_error: reduced.simplify_error,
            });
        }
        let progress = stats.stalled < stats.groups;
        dag.levels.push(stats);
        if !progress {
            // Nessun gruppo scende ancora: i cluster rimasti sono radici.
            break;
        }
        current = next;
        level += 1;
    }

    // Radici: errore del genitore infinito, sfera del genitore = la propria.
    for cluster in dag.clusters.iter_mut().filter(|c| c.group == NO_GROUP) {
        cluster.parent_error = ROOT_PARENT_ERROR;
        cluster.parent_sphere = cluster.lod_sphere;
    }
    dag
}

/// Raggruppa i cluster di un livello. L'ordine dei gruppi e dei cluster
/// all'interno è deterministico.
fn partition(dag: &Dag, current: &[u32], remap: &[u32], positions: &[[f32; 3]]) -> Vec<Vec<u32>> {
    if current.len() <= GROUP_MAX {
        return vec![current.to_vec()];
    }
    let mut cluster_indices = Vec::new();
    let mut counts = Vec::with_capacity(current.len());
    for &c in current {
        let indices = &dag.clusters[c as usize].indices;
        cluster_indices.extend(indices.iter().map(|&i| remap[i as usize]));
        counts.push(indices.len() as u32);
    }
    let mut destination = vec![0u32; current.len()];
    let count = meshopt::partition_clusters_with_positions(
        &mut destination,
        &cluster_indices,
        &counts,
        &adapter(positions),
        GROUP_TARGET,
    );
    let mut groups = vec![Vec::new(); count];
    for (&c, &g) in current.iter().zip(&destination) {
        groups[g as usize].push(c);
    }
    groups.retain(|g| !g.is_empty());
    groups
}

/// Vertici (nella numerazione per posizione) usati da più di un gruppo del
/// livello: il loro bordo resta fermo.
fn locked_vertices(dag: &Dag, groups: &[Vec<u32>], remap: &[u32]) -> Vec<bool> {
    const FREE: u32 = u32::MAX;
    let mut owner = vec![FREE; remap.len()];
    let mut locked = vec![false; remap.len()];
    for (g, children) in groups.iter().enumerate() {
        for &c in children {
            for &i in &dag.clusters[c as usize].indices {
                let p = remap[i as usize] as usize;
                if owner[p] == FREE {
                    owner[p] = g as u32;
                } else if owner[p] != g as u32 {
                    locked[p] = true;
                }
            }
        }
    }
    locked
}

struct Reduced {
    parents: Vec<Vec<u32>>,
    error: f32,
    sphere: Sphere,
    simplify_error: f32,
}

/// Peso degli attributi nella semplificazione, rispetto alla posizione.
const NORMAL_WEIGHT: f32 = 0.5;
const UV_WEIGHT: f32 = 0.1;
const COLOR_WEIGHT: f32 = 0.25;

/// Fonde un gruppo, lo semplifica a metà dei triangoli con il bordo bloccato
/// e lo ridivide. `None` se non si è ridotto abbastanza.
fn reduce_group(
    mesh: &SourceMesh,
    dag: &Dag,
    children: &[u32],
    locked: &[bool],
    remap: &[u32],
) -> Option<Reduced> {
    // Vertici locali al gruppo: meshoptimizer alloca per numero di vertici,
    // e su una mesh da milioni di vertici farlo per ogni gruppo costerebbe troppo.
    let mut global: Vec<u32> = Vec::new();
    let mut local_of: HashMap<u32, u32> = HashMap::new();
    let mut indices = Vec::new();
    for &c in children {
        for &i in &dag.clusters[c as usize].indices {
            let local = *local_of.entry(i).or_insert_with(|| {
                global.push(i);
                global.len() as u32 - 1
            });
            indices.push(local);
        }
    }
    let triangles = indices.len() / 3;
    let positions: Vec<[f32; 3]> = global.iter().map(|&i| mesh.positions[i as usize]).collect();
    // Normale e UV; i colori per vertice solo se la mesh li ha.
    let stride = if mesh.colors.is_empty() { 5 } else { 9 };
    let mut attributes = Vec::with_capacity(global.len() * stride);
    for &i in &global {
        let n = mesh.normals.get(i as usize).copied().unwrap_or_default();
        let uv = mesh.uvs.get(i as usize).copied().unwrap_or_default();
        attributes.extend_from_slice(&[n[0], n[1], n[2], uv[0], uv[1]]);
        if let Some(c) = mesh.colors.get(i as usize) {
            attributes.extend_from_slice(c);
        }
    }
    let weights = [
        NORMAL_WEIGHT,
        NORMAL_WEIGHT,
        NORMAL_WEIGHT,
        UV_WEIGHT,
        UV_WEIGHT,
        COLOR_WEIGHT,
        COLOR_WEIGHT,
        COLOR_WEIGHT,
        COLOR_WEIGHT,
    ];
    let weights = &weights[..stride];
    let locks: Vec<bool> = global.iter().map(|&i| locked[remap[i as usize] as usize]).collect();

    let target = (triangles / 2) * 3;
    let simplify = |options: SimplifyOptions| {
        let mut error = 0.0f32;
        let result = meshopt::simplify_with_attributes_and_locks(
            &indices,
            &adapter(&positions),
            &attributes,
            weights,
            stride * 4,
            &locks,
            target,
            f32::MAX,
            options,
            Some(&mut error),
        );
        (result, error)
    };
    let (mut simplified, mut simplify_error) =
        simplify(SimplifyOptions::ErrorAbsolute | SimplifyOptions::Prune);
    if simplified.is_empty() {
        // La potatura ha tolto tutto: senza potatura il gruppo resta visibile.
        (simplified, simplify_error) = simplify(SimplifyOptions::ErrorAbsolute);
    }
    let stalled = |s: &Vec<u32>| s.is_empty() || s.len() / 3 > (triangles as f32 * STALL_RATIO) as usize;
    if stalled(&simplified) {
        // Ripiego (spec §3.3, "il builder deve terminare"): semplificazione
        // per raggruppamento di vertici, che non conserva la topologia ma
        // raggiunge l'obiettivo anche con tanti pezzi piccoli e chiusi. I
        // vertici bloccati restano dove sono. L'errore è relativo
        // all'estensione: lo riportiamo in unità della mesh.
        let mut relative = 0.0f32;
        let sloppy = meshopt::simplify_sloppy_with_locks(
            &indices,
            &adapter(&positions),
            &locks,
            target,
            1.0,
            Some(&mut relative),
        );
        if stalled(&sloppy) {
            return None;
        }
        simplified = sloppy;
        simplify_error = relative * meshopt::simplify_scale(&adapter(&positions));
    }

    let parents: Vec<Vec<u32>> = split_into_clusters(&simplified, &positions)
        .into_iter()
        .map(|local| local.into_iter().map(|l| global[l as usize]).collect())
        .collect();

    let child_spheres: Vec<Sphere> =
        children.iter().map(|&c| dag.clusters[c as usize].lod_sphere).collect();
    let max_child_error =
        children.iter().map(|&c| dag.clusters[c as usize].lod_error).fold(0.0f32, f32::max);
    Some(Reduced {
        parents,
        error: simplify_error.max(max_child_error),
        sphere: Sphere::enclosing(&child_spheres),
        simplify_error,
    })
}
