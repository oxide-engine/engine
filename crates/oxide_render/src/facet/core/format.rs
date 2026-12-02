//! Formato dei dati di Facet (spec §4), uguale su disco e in GPU.
//!
//! Un file `.facet` contiene, per ogni primitiva: gerarchia (sempre residente),
//! tabelle di pagine e gruppi, pagine radice. Il file `.facet_pages` contiene
//! le pagine di streaming, lette a intervalli.
//!
//! Una pagina è un array di parole a 32 bit:
//!
//! ```text
//! [header pagina: 4 parole][header cluster: 32 parole × N][dati]
//! ```
//!
//! Dati di un cluster (offset in parole dall'inizio della pagina):
//! - posizioni: flusso di bit, per vertice `bits_x + bits_y + bits_z` bit, interi
//!   sulla griglia della mesh relativi a `pos_origin` (spec: una griglia per
//!   mesh, così i vertici condivisi decodificano agli stessi float);
//! - attributi: 2 parole per vertice, normale ottaedrica 16+16 e UV 16+16
//!   nell'intervallo `uv_min .. uv_min + uv_scale` del cluster;
//! - colori per vertice (facoltativi, `color_offset` ≠ 0): RGBA8 lineare, 1 parola;
//! - indici: 1 parola per triangolo, tre indici locali da 8 bit.
//!
//! Le struct `Gpu*` sono rispecchiate negli shader WGSL: cambiarle insieme.

use bytemuck::{Pod, Zeroable};

pub const MAGIC: [u8; 4] = *b"FCT1";
pub const VERSION: u32 = 2;

/// Dimensione massima di una pagina. Le pagine radice (quelle con i cluster
/// radice del DAG) sono sempre residenti; le altre vanno e vengono.
pub const PAGE_BYTES: usize = 128 * 1024;
pub const PAGE_HEADER_WORDS: usize = 4;
pub const CLUSTER_HEADER_WORDS: usize = 32;
pub const MAX_PAGE_CLUSTERS: usize = 256;

/// Valore di "niente" per indici a 32 bit.
pub const NONE: u32 = u32::MAX;

/// Header di un cluster in pagina (128 byte).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct GpuCluster {
    /// `[0:8)` vertici, `[8:16)` triangoli, `[16:24)` livello nel DAG.
    pub counts: u32,
    pub position_offset: u32,
    pub attribute_offset: u32,
    pub index_offset: u32,
    pub pos_origin: [i32; 3],
    /// `[0:5)` bit x, `[5:10)` bit y, `[10:15)` bit z.
    pub pos_bits: u32,
    /// Centro e raggio.
    pub lod_sphere: [f32; 4],
    pub parent_sphere: [f32; 4],
    pub lod_error: f32,
    /// Infinito per le radici.
    pub parent_error: f32,
    /// Gruppo che lo ha prodotto ([`NONE`] per le foglie): se i figli di quel
    /// gruppo non sono residenti il cluster fa da foglia di streaming.
    pub generating_group: u32,
    /// Gruppo di cui è figlio ([`NONE`] per le radici). Serve alle viste di debug.
    pub group: u32,
    pub aabb_min: [f32; 3],
    /// Inizio dei colori per vertice nella pagina; 0 se il cluster non ne ha.
    pub color_offset: u32,
    pub aabb_max: [f32; 3],
    pub _pad1: u32,
    pub uv_min: [f32; 2],
    pub uv_scale: [f32; 2],
}

impl GpuCluster {
    pub fn vertex_count(&self) -> u32 {
        self.counts & 0xff
    }
    pub fn triangle_count(&self) -> u32 {
        (self.counts >> 8) & 0xff
    }
    pub fn level(&self) -> u32 {
        (self.counts >> 16) & 0xff
    }
    pub fn bits(&self) -> [u32; 3] {
        [self.pos_bits & 31, (self.pos_bits >> 5) & 31, (self.pos_bits >> 10) & 31]
    }
}

/// Slot della gerarchia (64 byte). Un nodo sono 4 slot consecutivi.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct GpuSlot {
    pub aabb_min: [f32; 3],
    pub max_parent_error: f32,
    pub aabb_max: [f32; 3],
    pub min_error: f32,
    /// Contiene le sfere dei genitori dei cluster del sottoalbero.
    pub parent_sphere: [f32; 4],
    /// [`NONE`] = vuoto; con il bit 31 = foglia (indice di pagina nei bit bassi);
    /// altrimenti indice del nodo figlio.
    pub child: u32,
    /// Per le foglie: `[0:16)` primo cluster nella pagina, `[16:32)` quanti.
    pub clusters: u32,
    pub _pad: [u32; 2],
}

pub const LEAF_BIT: u32 = 1 << 31;

impl GpuSlot {
    pub fn is_empty(&self) -> bool {
        self.child == NONE
    }
    pub fn is_leaf(&self) -> bool {
        self.child != NONE && self.child & LEAF_BIT != 0
    }
    pub fn page(&self) -> u32 {
        self.child & !LEAF_BIT
    }
    pub fn first_cluster(&self) -> u32 {
        self.clusters & 0xffff
    }
    pub fn cluster_count(&self) -> u32 {
        self.clusters >> 16
    }
}

/// Voce della tabella delle pagine.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Pod, Zeroable)]
pub struct PageEntry {
    /// Le pagine radice stanno nel `.facet`, le altre nel `.facet_pages`:
    /// offset in byte nel rispettivo file.
    pub offset: u64,
    pub bytes: u32,
    pub clusters: u32,
    /// Intervallo in [`MeshData::page_dependencies`]: pagine che devono essere
    /// residenti prima di questa (contengono i genitori dei suoi cluster).
    pub dependencies_start: u32,
    pub dependencies_count: u32,
    /// 1 se è una pagina radice.
    pub root: u32,
    pub _pad: u32,
}

/// Una primitiva convertita.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MeshData {
    /// Chiave della primitiva nel file sorgente, es. `Mesh3/Primitive0`.
    pub name: String,
    /// Passo della griglia delle posizioni: `2^-precision`.
    pub position_precision: i32,
    pub aabb_min: [f32; 3],
    pub aabb_max: [f32; 3],
    pub source_triangles: u64,
    pub root_node: u32,
    /// Livelli del DAG (per le viste di debug).
    pub levels: u32,
    pub nodes: Vec<[GpuSlot; 4]>,
    pub pages: Vec<PageEntry>,
    pub page_dependencies: Vec<u32>,
    /// Per ogni gruppo, le pagine che contengono i suoi figli
    /// (intervallo in `group_pages`). Un gruppo è "residente" se lo sono tutte.
    pub group_page_ranges: Vec<[u32; 2]>,
    pub group_pages: Vec<u32>,
    /// Per ogni gruppo, i gruppi di cui sono figli i suoi genitori
    /// (intervallo in `group_parent_groups`). Un gruppo è *disponibile* se è
    /// residente e lo sono anche questi: così la disponibilità è monotona
    /// salendo nel DAG e il taglio resta singolo anche a residenza parziale.
    pub group_parent_ranges: Vec<[u32; 2]>,
    pub group_parent_groups: Vec<u32>,
    /// Pagine radice, nell'ordine di `pages` (le prime `root_pages`).
    pub root_page_data: Vec<Vec<u32>>,
    /// Mesh di ripiego da un taglio del DAG (vedi [`super::fallback`]).
    pub fallback: super::fallback::FallbackMesh,
}

impl MeshData {
    pub fn root_pages(&self) -> usize {
        self.pages.iter().filter(|p| p.root == 1).count()
    }

    pub fn group_pages(&self, group: u32) -> &[u32] {
        let [start, count] = self.group_page_ranges[group as usize];
        &self.group_pages[start as usize..(start + count) as usize]
    }

    pub fn dependencies(&self, page: u32) -> &[u32] {
        let p = &self.pages[page as usize];
        &self.page_dependencies[p.dependencies_start as usize..(p.dependencies_start + p.dependencies_count) as usize]
    }
}

/// Contenuto di un file `.facet` più il suo `.facet_pages`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FacetFile {
    pub meshes: Vec<MeshData>,
    /// Pagine di streaming di tutte le mesh, concatenate.
    pub streaming: Vec<u8>,
}

#[derive(Debug, thiserror::Error)]
pub enum FormatError {
    #[error("non è un file Facet")]
    BadMagic,
    #[error("versione {0} del formato non supportata (attesa {VERSION})")]
    Version(u32),
    #[error("file troncato")]
    Truncated,
    #[error("dati non validi: {0}")]
    Invalid(&'static str),
}

// ---------------------------------------------------------------------------
// Serializzazione: little endian, sezioni allineate a 4 byte.

struct Writer(Vec<u8>);

impl Writer {
    fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn i32(&mut self, v: i32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn u64(&mut self, v: u64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn f32s(&mut self, v: &[f32]) {
        for x in v {
            self.0.extend_from_slice(&x.to_le_bytes());
        }
    }
    fn pod<T: Pod>(&mut self, v: &[T]) {
        self.u32(v.len() as u32);
        self.0.extend_from_slice(bytemuck::cast_slice(v));
    }
    fn string(&mut self, s: &str) {
        self.u32(s.len() as u32);
        self.0.extend_from_slice(s.as_bytes());
        while self.0.len() % 4 != 0 {
            self.0.push(0);
        }
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], FormatError> {
        let end = self.at.checked_add(n).ok_or(FormatError::Truncated)?;
        let slice = self.bytes.get(self.at..end).ok_or(FormatError::Truncated)?;
        self.at = end;
        Ok(slice)
    }
    fn u32(&mut self) -> Result<u32, FormatError> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn i32(&mut self) -> Result<i32, FormatError> {
        Ok(self.u32()? as i32)
    }
    fn u64(&mut self) -> Result<u64, FormatError> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn f32x3(&mut self) -> Result<[f32; 3], FormatError> {
        Ok([f32::from_bits(self.u32()?), f32::from_bits(self.u32()?), f32::from_bits(self.u32()?)])
    }
    fn pod<T: Pod>(&mut self) -> Result<Vec<T>, FormatError> {
        let n = self.u32()? as usize;
        let size = n.checked_mul(size_of::<T>()).ok_or(FormatError::Truncated)?;
        // Copia: i byte del file non sono necessariamente allineati per T.
        Ok(bytemuck::pod_collect_to_vec(self.take(size)?))
    }
    fn string(&mut self) -> Result<String, FormatError> {
        let n = self.u32()? as usize;
        let s = String::from_utf8(self.take(n)?.to_vec()).map_err(|_| FormatError::Invalid("nome"))?;
        let pad = (4 - n % 4) % 4;
        self.take(pad)?;
        Ok(s)
    }
}

impl FacetFile {
    /// Serializza il `.facet` (le pagine di streaming sono in [`FacetFile::streaming`]).
    pub fn write_meta(&self) -> Vec<u8> {
        let mut w = Writer(Vec::new());
        w.0.extend_from_slice(&MAGIC);
        w.u32(VERSION);
        w.u32(self.meshes.len() as u32);
        w.u64(self.streaming.len() as u64);
        for mesh in &self.meshes {
            w.string(&mesh.name);
            w.i32(mesh.position_precision);
            w.f32s(&mesh.aabb_min);
            w.f32s(&mesh.aabb_max);
            w.u64(mesh.source_triangles);
            w.u32(mesh.root_node);
            w.u32(mesh.levels);
            w.pod(&mesh.nodes);
            w.pod(&mesh.pages);
            w.pod(&mesh.page_dependencies);
            w.pod(&mesh.group_page_ranges);
            w.pod(&mesh.group_pages);
            w.pod(&mesh.group_parent_ranges);
            w.pod(&mesh.group_parent_groups);
            w.u32(mesh.root_page_data.len() as u32);
            for page in &mesh.root_page_data {
                w.pod(page);
            }
            let f = &mesh.fallback;
            w.f32s(&[f.error]);
            w.pod(&f.positions);
            w.pod(&f.normals);
            w.pod(&f.uvs);
            w.pod(&f.indices);
        }
        w.0
    }

    /// Legge un `.facet`. Le pagine di streaming restano da leggere a parte.
    pub fn read_meta(bytes: &[u8]) -> Result<(Vec<MeshData>, u64), FormatError> {
        let mut r = Reader { bytes, at: 0 };
        if r.take(4)? != MAGIC {
            return Err(FormatError::BadMagic);
        }
        let version = r.u32()?;
        if version != VERSION {
            return Err(FormatError::Version(version));
        }
        let count = r.u32()?;
        let streaming_bytes = r.u64()?;
        let mut meshes = Vec::with_capacity(count.min(4096) as usize);
        for _ in 0..count {
            let mut mesh = MeshData {
                name: r.string()?,
                position_precision: r.i32()?,
                aabb_min: r.f32x3()?,
                aabb_max: r.f32x3()?,
                source_triangles: r.u64()?,
                root_node: r.u32()?,
                levels: r.u32()?,
                nodes: r.pod()?,
                pages: r.pod()?,
                page_dependencies: r.pod()?,
                group_page_ranges: r.pod()?,
                group_pages: r.pod()?,
                group_parent_ranges: r.pod()?,
                group_parent_groups: r.pod()?,
                root_page_data: Vec::new(),
                fallback: Default::default(),
            };
            let roots = r.u32()?;
            for _ in 0..roots {
                mesh.root_page_data.push(r.pod()?);
            }
            mesh.fallback.error = f32::from_bits(r.u32()?);
            mesh.fallback.positions = r.pod()?;
            mesh.fallback.normals = r.pod()?;
            mesh.fallback.uvs = r.pod()?;
            mesh.fallback.indices = r.pod()?;
            let vertices = mesh.fallback.positions.len();
            if mesh.fallback.normals.len() != vertices
                || mesh.fallback.uvs.len() != vertices
                || mesh.fallback.indices.iter().any(|&i| i as usize >= vertices)
            {
                return Err(FormatError::Invalid("mesh di ripiego"));
            }
            validate_mesh(&mesh, streaming_bytes)?;
            meshes.push(mesh);
        }
        Ok((meshes, streaming_bytes))
    }
}

/// Controlli di coerenza: un file danneggiato non deve far leggere la GPU
/// fuori dai buffer.
fn validate_mesh(mesh: &MeshData, streaming_bytes: u64) -> Result<(), FormatError> {
    let pages = mesh.pages.len() as u32;
    if mesh.root_node as usize >= mesh.nodes.len() {
        return Err(FormatError::Invalid("radice della gerarchia"));
    }
    for node in &mesh.nodes {
        for slot in node {
            if slot.is_empty() {
                continue;
            }
            if slot.is_leaf() {
                let page = mesh.pages.get(slot.page() as usize).ok_or(FormatError::Invalid("pagina di uno slot"))?;
                if slot.first_cluster() + slot.cluster_count() > page.clusters {
                    return Err(FormatError::Invalid("cluster di uno slot"));
                }
            } else if slot.child as usize >= mesh.nodes.len() {
                return Err(FormatError::Invalid("nodo figlio"));
            }
        }
    }
    let roots = mesh.root_page_data.len();
    for (i, page) in mesh.pages.iter().enumerate() {
        if (i < roots) != (page.root == 1) {
            return Err(FormatError::Invalid("le pagine radice vanno per prime"));
        }
        if page.root == 0 && page.offset + page.bytes as u64 > streaming_bytes {
            return Err(FormatError::Invalid("pagina oltre il file"));
        }
        if (page.dependencies_start + page.dependencies_count) as usize > mesh.page_dependencies.len() {
            return Err(FormatError::Invalid("dipendenze"));
        }
    }
    if mesh.page_dependencies.iter().chain(&mesh.group_pages).any(|&p| p >= pages) {
        return Err(FormatError::Invalid("indice di pagina"));
    }
    for &[start, count] in &mesh.group_page_ranges {
        if (start + count) as usize > mesh.group_pages.len() {
            return Err(FormatError::Invalid("pagine di un gruppo"));
        }
    }
    for (data, entry) in mesh.root_page_data.iter().zip(&mesh.pages) {
        if data.len() * 4 != entry.bytes as usize {
            return Err(FormatError::Invalid("dimensione di una pagina radice"));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Decodifica CPU di una pagina: specchio di `decode.wesl`.

/// Vertice decodificato.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DecodedVertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
    /// Bianco se il cluster non ha colori.
    pub color: [f32; 4],
}

pub fn page_cluster_count(page: &[u32]) -> u32 {
    page[0]
}

pub fn page_cluster(page: &[u32], index: u32) -> GpuCluster {
    let start = PAGE_HEADER_WORDS + index as usize * CLUSTER_HEADER_WORDS;
    bytemuck::pod_read_unaligned(bytemuck::cast_slice(&page[start..start + CLUSTER_HEADER_WORDS]))
}

/// Legge `count` bit (≤ 32) a partire dal bit `bit` della pagina.
pub fn read_bits(page: &[u32], bit: u64, count: u32) -> u32 {
    if count == 0 {
        return 0;
    }
    let word = (bit / 32) as usize;
    let shift = (bit % 32) as u32;
    let lo = page[word] >> shift;
    let hi = if shift + count > 32 { page[word + 1] << (32 - shift) } else { 0 };
    let mask = if count == 32 { u32::MAX } else { (1u32 << count) - 1 };
    (lo | hi) & mask
}

pub fn decode_vertex(page: &[u32], cluster: &GpuCluster, vertex: u32, precision: i32) -> DecodedVertex {
    let bits = cluster.bits();
    let stride = (bits[0] + bits[1] + bits[2]) as u64;
    let mut bit = cluster.position_offset as u64 * 32 + vertex as u64 * stride;
    let step = (-precision as f32).exp2();
    let mut position = [0.0; 3];
    for axis in 0..3 {
        let q = cluster.pos_origin[axis] + read_bits(page, bit, bits[axis]) as i32;
        position[axis] = q as f32 * step;
        bit += bits[axis] as u64;
    }
    let a = cluster.attribute_offset as usize + vertex as usize * 2;
    let n = page[a];
    let normal = octahedral_decode(unorm16(n & 0xffff), unorm16(n >> 16));
    let t = page[a + 1];
    let uv = [
        cluster.uv_min[0] + unorm16(t & 0xffff) * cluster.uv_scale[0],
        cluster.uv_min[1] + unorm16(t >> 16) * cluster.uv_scale[1],
    ];
    let color = if cluster.color_offset == 0 {
        [1.0; 4]
    } else {
        let c = page[cluster.color_offset as usize + vertex as usize];
        std::array::from_fn(|i| ((c >> (8 * i)) & 0xff) as f32 / 255.0)
    };
    DecodedVertex { position, normal, uv, color }
}

pub fn decode_triangle(page: &[u32], cluster: &GpuCluster, triangle: u32) -> [u32; 3] {
    let w = page[cluster.index_offset as usize + triangle as usize];
    [w & 0xff, (w >> 8) & 0xff, (w >> 16) & 0xff]
}

fn unorm16(v: u32) -> f32 {
    v as f32 / 65535.0
}

pub fn octahedral_encode(n: [f32; 3]) -> [f32; 2] {
    let sum = n[0].abs() + n[1].abs() + n[2].abs();
    if sum == 0.0 {
        return [0.5, 0.5];
    }
    let (mut x, mut y) = (n[0] / sum, n[1] / sum);
    if n[2] < 0.0 {
        let (ox, oy) = (x, y);
        x = (1.0 - oy.abs()) * ox.signum();
        y = (1.0 - ox.abs()) * oy.signum();
    }
    [x * 0.5 + 0.5, y * 0.5 + 0.5]
}

pub fn octahedral_decode(u: f32, v: f32) -> [f32; 3] {
    let (x, y) = (u * 2.0 - 1.0, v * 2.0 - 1.0);
    let z = 1.0 - x.abs() - y.abs();
    let t = (-z).max(0.0);
    let (x, y) = (x + if x >= 0.0 { -t } else { t }, y + if y >= 0.0 { -t } else { t });
    let len = (x * x + y * y + z * z).sqrt();
    [x / len, y / len, z / len]
}

/// Controlla che gli offset dei cluster di una pagina restino nella pagina:
/// va fatto prima di caricarla in GPU.
pub fn verify_page(page: &[u32], expected_clusters: u32) -> Result<(), FormatError> {
    if page.len() < PAGE_HEADER_WORDS || page[1] as usize != page.len() {
        return Err(FormatError::Invalid("header di pagina"));
    }
    let count = page_cluster_count(page);
    if count != expected_clusters || count as usize > MAX_PAGE_CLUSTERS {
        return Err(FormatError::Invalid("numero di cluster della pagina"));
    }
    if PAGE_HEADER_WORDS + count as usize * CLUSTER_HEADER_WORDS > page.len() {
        return Err(FormatError::Invalid("header dei cluster oltre la pagina"));
    }
    for i in 0..count {
        let c = page_cluster(page, i);
        let (vertices, triangles) = (c.vertex_count() as usize, c.triangle_count() as usize);
        let bits = c.bits();
        if bits.iter().any(|&b| b > 21) || triangles == 0 || vertices == 0 {
            return Err(FormatError::Invalid("cluster"));
        }
        let stride = (bits[0] + bits[1] + bits[2]) as usize;
        let position_words = (vertices * stride).div_ceil(32) + 1;
        let fits = |offset: u32, words: usize| offset as usize + words <= page.len();
        if !fits(c.position_offset, position_words)
            || !fits(c.attribute_offset, vertices * 2)
            || !fits(c.index_offset, triangles)
            || (c.color_offset != 0 && !fits(c.color_offset, vertices))
        {
            return Err(FormatError::Invalid("dati del cluster oltre la pagina"));
        }
        for t in 0..triangles as u32 {
            if decode_triangle(page, &c, t).iter().any(|&v| v as usize >= vertices) {
                return Err(FormatError::Invalid("indice di vertice"));
            }
        }
    }
    Ok(())
}
