//! From the DAG to the paged format (spec §4).
//!
//! - The leaves of the hierarchy are the unit of paging: a leaf fits in
//!   a single page. The order is that of the hierarchy, from the coarsest
//!   level to the finest, so the parents sit in pages earlier than
//!   those of their children and the dependencies are acyclic.
//! - The pages that contain root clusters are root pages, always resident.
//! - Positions sit on a single grid per mesh, so the locked vertices
//!   shared between clusters decode to the same floats.

use std::collections::BTreeSet;

use super::dag::{Dag, NO_GROUP, SourceMesh};
use super::format::{
    CLUSTER_HEADER_WORDS, GpuCluster, GpuSlot, LEAF_BIT, MAX_PAGE_CLUSTERS, MeshData, NONE,
    PAGE_BYTES, PAGE_HEADER_WORDS, PageEntry, octahedral_encode,
};
use super::hierarchy::{ChildRef, Hierarchy};

/// Grid step requested by default: `2^-14` m ≈ 0.06 mm.
pub const DEFAULT_POSITION_PRECISION: i32 = 14;
/// Maximum bits per axis of an offset inside a cluster.
const MAX_AXIS_BITS: u32 = 21;

/// Where each cluster of the DAG ended up: `(page, index in the page)`.
pub type ClusterLocation = (u32, u32);

pub struct Encoded {
    pub mesh: MeshData,
    /// Streaming pages, to be appended to the `.facet_pages`. The offsets in the
    /// page entries are relative to the start of this blob: whoever appends
    /// moves them with [`Encoded::relocate`].
    pub streaming: Vec<u8>,
    pub locations: Vec<ClusterLocation>,
}

impl Encoded {
    pub fn relocate(&mut self, base: u64) {
        for page in self.mesh.pages.iter_mut().filter(|p| p.root == 0) {
            page.offset += base;
        }
    }
}

/// Effective precision: the requested one, reduced if the mesh is so large
/// that an offset would not fit in [`MAX_AXIS_BITS`] bits.
pub fn effective_precision(mesh: &SourceMesh, requested: i32) -> i32 {
    let max_abs = mesh.positions.iter().flatten().fold(0.0f32, |m, v| m.max(v.abs()));
    if max_abs == 0.0 {
        return requested;
    }
    // Maximum extent 2·max_abs: we need log2(2·max_abs·2^p) ≤ MAX_AXIS_BITS - 1.
    let limit = (MAX_AXIS_BITS as f32 - 2.0 - (max_abs.log2() + 1.0)).floor() as i32;
    requested.min(limit)
}

struct ClusterLayout {
    vertices: Vec<u32>,
    local_indices: Vec<[u8; 3]>,
    origin: [i32; 3],
    bits: [u32; 3],
}

impl ClusterLayout {
    fn new(indices: &[u32], quantized: &[[i32; 3]]) -> Self {
        let mut vertices: Vec<u32> = Vec::new();
        let mut local_indices = Vec::with_capacity(indices.len() / 3);
        // At most 255 vertices: linear search is cheap.
        let mut local = |v: u32| -> u8 {
            if let Some(i) = vertices.iter().position(|&x| x == v) {
                i as u8
            } else {
                vertices.push(v);
                (vertices.len() - 1) as u8
            }
        };
        for tri in indices.chunks_exact(3) {
            local_indices.push([local(tri[0]), local(tri[1]), local(tri[2])]);
        }
        let mut origin = [i32::MAX; 3];
        let mut max = [i32::MIN; 3];
        for &v in &vertices {
            for axis in 0..3 {
                origin[axis] = origin[axis].min(quantized[v as usize][axis]);
                max[axis] = max[axis].max(quantized[v as usize][axis]);
            }
        }
        let bits = std::array::from_fn(|axis| {
            let range = (max[axis] as i64 - origin[axis] as i64) as u64;
            64 - range.leading_zeros()
        });
        Self { vertices, local_indices, origin, bits }
    }

    fn position_words(&self) -> usize {
        let stride = (self.bits[0] + self.bits[1] + self.bits[2]) as usize;
        // One more word: reading a field that straddles reads the next one.
        (self.vertices.len() * stride).div_ceil(32) + 1
    }

    /// Words of the cluster in the page; `colors`: one more word per vertex.
    fn words(&self, colors: bool) -> usize {
        let per_vertex = if colors { 3 } else { 2 };
        CLUSTER_HEADER_WORDS + self.position_words() + self.vertices.len() * per_vertex + self.local_indices.len()
    }
}

/// Converts a mesh with the default fallback triangle budget. `name` is the key
/// of the primitive.
pub fn encode(name: &str, source: &SourceMesh, dag: &Dag, hierarchy: &Hierarchy, precision: i32) -> Encoded {
    encode_with_fallback(name, source, dag, hierarchy, precision, None)
}

/// Converts a mesh with an optional fallback triangle budget (`None`: default
/// 1/16 clamped to 128..65,536). `name` is the key of the primitive.
pub fn encode_with_fallback(
    name: &str,
    source: &SourceMesh,
    dag: &Dag,
    hierarchy: &Hierarchy,
    precision: i32,
    fallback_budget: Option<usize>,
) -> Encoded {
    let scale = (precision as f32).exp2();
    let quantized: Vec<[i32; 3]> =
        source.positions.iter().map(|p| p.map(|v| (v * scale).round() as i32)).collect();
    let layouts: Vec<ClusterLayout> =
        dag.clusters.iter().map(|c| ClusterLayout::new(&c.indices, &quantized)).collect();
    for l in &layouts {
        assert!(l.bits.iter().all(|&b| b <= MAX_AXIS_BITS), "precision too high for the mesh");
    }

    // Leaves of the hierarchy in range order.
    let mut leaves: Vec<(u32, u32)> = hierarchy
        .nodes
        .iter()
        .flat_map(|n| n.slots.iter())
        .filter_map(|s| match s.child {
            ChildRef::Clusters { start, count } => Some((start, count)),
            _ => None,
        })
        .collect();
    leaves.sort_unstable();
    // Leaves with the root clusters first: the root pages come first.
    leaves.sort_by_key(|&(start, _)| !dag.clusters[hierarchy.clusters[start as usize] as usize].is_root());

    // Greedy paging.
    let page_words = PAGE_BYTES / 4;
    let mut pages: Vec<Vec<u32>> = Vec::new(); // clusters of the DAG per page
    let mut used = page_words; // forces the opening of the first page
    let mut locations = vec![(NONE, NONE); dag.clusters.len()];
    let mut leaf_location = std::collections::HashMap::new();
    for &(start, count) in &leaves {
        let members = &hierarchy.clusters[start as usize..(start + count) as usize];
        let words: usize = members.iter().map(|&c| layouts[c as usize].words(!source.colors.is_empty())).sum();
        let full = pages.last().is_none_or(|p| p.len() + members.len() > MAX_PAGE_CLUSTERS);
        if full || used + words > page_words {
            pages.push(Vec::new());
            used = PAGE_HEADER_WORDS;
        }
        assert!(used + words <= page_words, "a hierarchy leaf does not fit in a page");
        let page = pages.len() as u32 - 1;
        let first = pages.last().unwrap().len() as u32;
        leaf_location.insert(start, (page, first));
        for (k, &c) in members.iter().enumerate() {
            locations[c as usize] = (page, first + k as u32);
        }
        pages.last_mut().unwrap().extend_from_slice(members);
        used += words;
    }

    // Root pages: they contain at least one root cluster. They come first
    // because the hierarchy puts the coarse levels first.
    let is_root_page: Vec<bool> =
        pages.iter().map(|members| members.iter().any(|&c| dag.clusters[c as usize].is_root())).collect();
    let root_count = is_root_page.iter().take_while(|&&r| r).count();
    assert!(is_root_page[root_count..].iter().all(|&r| !r), "root pages not contiguous");

    // Dependencies: the pages of the parents of the clusters of each page.
    let mut page_dependencies = Vec::new();
    let mut dependency_ranges = Vec::new();
    for (p, members) in pages.iter().enumerate() {
        let mut deps = BTreeSet::new();
        for &c in members {
            let group = dag.clusters[c as usize].group;
            if group != NO_GROUP {
                for &parent in &dag.groups[group as usize].parents {
                    let page = locations[parent as usize].0;
                    if page as usize != p {
                        deps.insert(page);
                    }
                }
            }
        }
        dependency_ranges.push((page_dependencies.len() as u32, deps.len() as u32));
        page_dependencies.extend(deps);
    }

    // Groups: pages of the children and groups of the parents.
    let mut group_page_ranges = Vec::with_capacity(dag.groups.len());
    let mut group_pages = Vec::new();
    let mut group_parent_ranges = Vec::with_capacity(dag.groups.len());
    let mut group_parent_groups = Vec::new();
    for group in &dag.groups {
        let pages: BTreeSet<u32> = group.children.iter().map(|&c| locations[c as usize].0).collect();
        group_page_ranges.push([group_pages.len() as u32, pages.len() as u32]);
        group_pages.extend(pages);
        let parents: BTreeSet<u32> = group
            .parents
            .iter()
            .map(|&p| dag.clusters[p as usize].group)
            .filter(|&g| g != NO_GROUP)
            .collect();
        group_parent_ranges.push([group_parent_groups.len() as u32, parents.len() as u32]);
        group_parent_groups.extend(parents);
    }

    // Writing the pages.
    let mut streaming = Vec::new();
    let mut entries = Vec::new();
    let mut root_page_data = Vec::new();
    for (p, members) in pages.iter().enumerate() {
        let words = write_page(source, dag, &layouts, &quantized, members);
        let bytes = (words.len() * 4) as u32;
        let (dependencies_start, dependencies_count) = dependency_ranges[p];
        let root = (p < root_count) as u32;
        let offset = if root == 1 { 0 } else { streaming.len() as u64 };
        if root == 1 {
            root_page_data.push(words);
        } else {
            streaming.extend_from_slice(bytemuck::cast_slice(&words));
        }
        entries.push(PageEntry {
            offset,
            bytes,
            clusters: members.len() as u32,
            dependencies_start,
            dependencies_count,
            root,
            _pad: 0,
        });
    }

    let nodes = hierarchy
        .nodes
        .iter()
        .map(|node| {
            node.slots.map(|s| {
                let (child, clusters) = match s.child {
                    ChildRef::Empty => (NONE, 0),
                    ChildRef::Node(n) => (n, 0),
                    ChildRef::Clusters { start, count } => {
                        let (page, first) = leaf_location[&start];
                        (LEAF_BIT | page, first | (count << 16))
                    }
                };
                GpuSlot {
                    aabb_min: s.aabb.min.to_array(),
                    max_parent_error: s.max_parent_error,
                    aabb_max: s.aabb.max.to_array(),
                    min_error: s.min_error,
                    parent_sphere: s.parent_sphere.center.extend(s.parent_sphere.radius).to_array(),
                    child,
                    clusters,
                    _pad: [0; 2],
                }
            })
        })
        .collect();

    let aabb = hierarchy.root.aabb;
    Encoded {
        mesh: MeshData {
            name: name.to_owned(),
            position_precision: precision,
            aabb_min: aabb.min.to_array(),
            aabb_max: aabb.max.to_array(),
            source_triangles: source.triangle_count() as u64,
            root_node: hierarchy.root_node(),
            levels: dag.clusters.iter().map(|c| c.level).max().unwrap_or(0) + 1,
            nodes,
            pages: entries,
            page_dependencies,
            group_page_ranges,
            group_pages,
            group_parent_ranges,
            group_parent_groups,
            root_page_data,
            fallback: super::fallback::build(
                source,
                dag,
                fallback_budget
                    .filter(|&n| n > 0)
                    .unwrap_or_else(|| super::fallback::default_budget(source.triangle_count())),
            ),
        },
        streaming,
        locations,
    }
}

fn write_page(
    source: &SourceMesh,
    dag: &Dag,
    layouts: &[ClusterLayout],
    quantized: &[[i32; 3]],
    members: &[u32],
) -> Vec<u32> {
    let header_words = PAGE_HEADER_WORDS + members.len() * CLUSTER_HEADER_WORDS;
    let mut words = vec![0u32; header_words];
    words[0] = members.len() as u32;
    for (k, &c) in members.iter().enumerate() {
        let cluster = &dag.clusters[c as usize];
        let layout = &layouts[c as usize];

        // Positions: bit stream.
        let position_offset = words.len() as u32;
        let mut bits = BitWriter::default();
        for &v in &layout.vertices {
            for axis in 0..3 {
                bits.write((quantized[v as usize][axis] - layout.origin[axis]) as u32, layout.bits[axis]);
            }
        }
        let mut stream = bits.finish();
        stream.resize(layout.position_words(), 0);
        words.extend_from_slice(&stream);

        // Attributes.
        let attribute_offset = words.len() as u32;
        let uv = |v: u32| source.uvs.get(v as usize).copied().unwrap_or_default();
        let mut uv_min = [f32::INFINITY; 2];
        let mut uv_max = [f32::NEG_INFINITY; 2];
        for &v in &layout.vertices {
            for i in 0..2 {
                uv_min[i] = uv_min[i].min(uv(v)[i]);
                uv_max[i] = uv_max[i].max(uv(v)[i]);
            }
        }
        let uv_scale = [uv_max[0] - uv_min[0], uv_max[1] - uv_min[1]];
        let unorm = |x: f32| (x.clamp(0.0, 1.0) * 65535.0).round() as u32;
        for &v in &layout.vertices {
            let n = source.normals.get(v as usize).copied().unwrap_or([0.0, 0.0, 1.0]);
            let o = octahedral_encode(n);
            words.push(unorm(o[0]) | unorm(o[1]) << 16);
            let t = uv(v);
            let rel = |i: usize| if uv_scale[i] > 0.0 { (t[i] - uv_min[i]) / uv_scale[i] } else { 0.0 };
            words.push(unorm(rel(0)) | unorm(rel(1)) << 16);
        }

        // Per-vertex colors (if the mesh has them): linear RGBA8, one word.
        let color_offset = if source.colors.is_empty() {
            0
        } else {
            let offset = words.len() as u32;
            let unorm8 = |x: f32| (x.clamp(0.0, 1.0) * 255.0).round() as u32;
            for &v in &layout.vertices {
                let c = source.colors[v as usize];
                words.push(unorm8(c[0]) | unorm8(c[1]) << 8 | unorm8(c[2]) << 16 | unorm8(c[3]) << 24);
            }
            offset
        };

        // Indices.
        let index_offset = words.len() as u32;
        for t in &layout.local_indices {
            words.push(t[0] as u32 | (t[1] as u32) << 8 | (t[2] as u32) << 16);
        }

        let header = GpuCluster {
            counts: layout.vertices.len() as u32 | (layout.local_indices.len() as u32) << 8 | cluster.level.min(255) << 16,
            position_offset,
            attribute_offset,
            index_offset,
            pos_origin: layout.origin,
            pos_bits: layout.bits[0] | layout.bits[1] << 5 | layout.bits[2] << 10,
            lod_sphere: cluster.lod_sphere.center.extend(cluster.lod_sphere.radius).to_array(),
            parent_sphere: cluster.parent_sphere.center.extend(cluster.parent_sphere.radius).to_array(),
            lod_error: cluster.lod_error,
            parent_error: cluster.parent_error,
            generating_group: cluster.generating_group,
            group: cluster.group,
            aabb_min: cluster.aabb.min.to_array(),
            color_offset,
            aabb_max: cluster.aabb.max.to_array(),
            _pad1: 0,
            uv_min,
            uv_scale,
        };
        let start = PAGE_HEADER_WORDS + k * CLUSTER_HEADER_WORDS;
        words[start..start + CLUSTER_HEADER_WORDS].copy_from_slice(bytemuck::cast_slice(&[header]));
    }
    words[1] = words.len() as u32;
    words
}

#[derive(Default)]
struct BitWriter {
    words: Vec<u32>,
    bit: u64,
}

impl BitWriter {
    fn write(&mut self, value: u32, count: u32) {
        if count == 0 {
            return;
        }
        debug_assert!(count == 32 || value < (1u32 << count));
        let word = (self.bit / 32) as usize;
        let shift = (self.bit % 32) as u32;
        self.words.resize(word + 2, 0);
        self.words[word] |= value << shift;
        if shift + count > 32 {
            self.words[word + 1] |= value >> (32 - shift);
        }
        self.bit += count as u64;
    }

    fn finish(mut self) -> Vec<u32> {
        self.words.truncate(self.bit.div_ceil(32) as usize);
        self.words
    }
}
