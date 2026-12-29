//! Streaming of the pages to the GPU (spec §5).
//!
//! - The page buffer has a region for the root pages (always
//!   resident) and a pool of 128 KiB slots for the others.
//! - The GPU, traversing the hierarchy, asks for the pages it lacks (with the
//!   priority of the error it wanted to refine) and marks with the frame number
//!   those it used. The CPU reads both a few frames later
//!   without blocking.
//! - Every frame the requested pages are chosen starting from the most urgent, with their
//!   dependencies (the parents); a slot is reserved for each and it is read on an
//!   I/O thread ([`Loader`]), without stopping the render. If the pool is full
//!   the least recently used page is freed among those not used
//!   in the last frame and without resident or in-flight children.
//! - A page that has been read is installed (data in the pool, entry in the table) only
//!   when its dependencies are resident: the parents always stay before
//!   the children even if the reads finish out of order.
//! - Prefetch: requests with negative priority (the GPU makes them for the pages
//!   that would be needed when getting closer, see `cull.wesl`) only use free slots
//!   and never free other pages.
//! - After every change the page table and the availability bits of the
//!   groups ([`residency::available_groups`]) are updated: these are the
//!   spec's "fix-ups", recomputed instead of applied piecemeal.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use oxide_platform::background::Workers;

use super::asset::FacetAsset;
use super::core::format::{MeshData, NONE, PAGE_BYTES};
use super::core::residency;

pub(crate) const PAGE_WORDS: u32 = (PAGE_BYTES / 4) as u32;
/// Requests read per frame (like `REQUEST_CAPACITY` in `cull.wesl`).
pub(crate) const REQUEST_CAPACITY: u32 = 16384;
/// At most this many pages installed per frame (4 MiB of upload). More than that
/// and walking through a wood of heavy models costs ten milliseconds a frame for
/// as long as new pages keep coming.
const INSTALLS_PER_FRAME: usize = 32;
/// At most this many pages being read at once (64 MiB).
const MAX_IN_FLIGHT: usize = 512;
/// I/O threads: the reads are ranges of one file, a few at a time are enough.
const IO_THREADS: usize = 2;

/// A page that has been read: (mesh, page, words or error).
type ReadResult = (u32, u32, std::io::Result<Vec<u32>>);

pub(crate) struct ReadJob {
    mesh: u32,
    page: u32,
    asset: FacetAsset,
    index: u32,
}

/// Who reads the pages: immediately on the render thread (tests, comparisons) or on
/// I/O threads, with the results collected at the next frame.
pub(crate) enum Loader {
    Sync,
    Threads(Workers<ReadJob, ReadResult>),
}

impl Loader {
    pub(crate) fn threads() -> Self {
        // The threads end when the `Streaming` goes away.
        let read = |job: ReadJob| (job.mesh, job.page, job.asset.page_words(job.index, job.page).map(|words| words.into_owned()));
        Workers::new("facet-io", IO_THREADS, read).map_or(Self::Sync, Self::Threads)
    }
}

/// A mesh as seen by the streaming.
pub(crate) struct MeshResidency {
    pub(crate) data: Arc<MeshData>,
    asset: FacetAsset,
    index: u32,
    /// First entry of the mesh in the page table (and in the usage).
    pub(crate) page_table: u32,
    /// First word of the mesh in the group bits.
    pub(crate) group_bits: u32,
    pub(crate) resident: Vec<bool>,
    /// Being read: the slot is already reserved, the page is not resident yet.
    loading: Vec<bool>,
    slot: Vec<u32>,
    last_used: Vec<u32>,
    /// Pages that depend on this one (they contain children of its clusters).
    dependents: Vec<Vec<u32>>,
    dirty: bool,
}

/// Streaming numbers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StreamingStats {
    pub pool_slots: u32,
    pub resident_slots: u32,
    pub requested: u32,
    pub installed: u32,
    pub evicted: u32,
    /// Requests left out because the pool is full of pages in use.
    pub starved: u32,
    /// Pages being read on the I/O threads.
    pub loading: u32,
    /// Prefetch requests in this frame, and how many were started.
    pub prefetch_requested: u32,
    pub prefetched: u32,
}

pub(crate) struct Streaming {
    pub(crate) meshes: Vec<MeshResidency>,
    /// Words of the root pages region: the pool starts there.
    root_words: u32,
    owner: Vec<Option<(u32, u32)>>,
    free: Vec<u32>,
    /// Page table (start word or [`NONE`]) for all the meshes.
    pub(crate) page_table: Vec<u32>,
    pub(crate) group_bits: Vec<u32>,
    /// Most recent frame seen in the page usage.
    now: u32,
    pub(crate) stats: StreamingStats,
    loader: Loader,
    /// Pages read that are waiting for their dependencies (sorted: deterministic
    /// installation).
    arrived: BTreeMap<(u32, u32), Vec<u32>>,
    in_flight: usize,
    /// Writes to do in the pool, ready for [`Self::take_uploads`].
    uploads: Vec<(u32, Vec<u32>)>,
    /// Page table and group bits changed since the last [`Self::take_changed`].
    changed: bool,
    /// Worst streaming time on the render thread since the last log.
    pub(crate) worst_frame: std::time::Duration,
    /// Sum of the real requests of all the frames: pages that were already needed
    /// and missing (prefetch makes them go down).
    pub(crate) missed_total: u64,
}

/// A write to do in the page buffer: (start word, data).
pub(crate) type PageUpload<'a> = (u32, std::borrow::Cow<'a, [u32]>);

impl Streaming {
    /// Initial state: only the root pages. The pool holds `pool_slots` pages, or
    /// all of them when they are fewer.
    pub(crate) fn new(meshes: Vec<(FacetAsset, u32)>, pool_slots: u32, loader: Loader) -> Self {
        let mut residency = Vec::new();
        let mut page_table = Vec::new();
        let mut group_bits_len = 0u32;
        let mut root_words = 0u32;
        for (asset, index) in meshes {
            let data = asset.meshes[index as usize].clone();
            let pages = data.pages.len();
            let mut dependents = vec![Vec::new(); pages];
            for p in 0..pages as u32 {
                for &d in data.dependencies(p) {
                    dependents[d as usize].push(p);
                }
            }
            let base = page_table.len() as u32;
            let mut resident = vec![false; pages];
            for (p, entry) in data.pages.iter().enumerate() {
                if entry.root == 1 {
                    page_table.push(root_words);
                    resident[p] = true;
                    root_words += entry.bytes / 4;
                } else {
                    page_table.push(NONE);
                }
            }
            let groups = data.group_page_ranges.len() as u32;
            residency.push(MeshResidency {
                data,
                asset,
                index,
                page_table: base,
                group_bits: group_bits_len,
                resident,
                loading: vec![false; pages],
                slot: vec![NONE; pages],
                last_used: vec![0; pages],
                dependents,
                dirty: true,
            });
            group_bits_len += groups.div_ceil(32);
        }
        let streamed = residency.iter().flat_map(|m| &m.resident).filter(|&&resident| !resident).count() as u32;
        let pool_slots = pool_slots.min(streamed);
        let mut streaming = Self {
            meshes: residency,
            root_words,
            owner: vec![None; pool_slots as usize],
            free: (0..pool_slots).rev().collect(),
            page_table,
            group_bits: vec![0; group_bits_len.max(1) as usize],
            now: 0,
            stats: StreamingStats { pool_slots, ..Default::default() },
            loader,
            arrived: BTreeMap::new(),
            in_flight: 0,
            uploads: Vec::new(),
            changed: true,
            worst_frame: std::time::Duration::ZERO,
            missed_total: 0,
        };
        streaming.refresh_groups();
        streaming
    }

    /// The pages of the meshes that were already there stay: a mesh that is added does not take
    /// the others back to their root pages. Returns the word each starts from in the pool of
    /// `old`, and in this one. Of more than there is room for, those used last.
    pub(crate) fn take_over(&mut self, old: &Streaming) -> Vec<(u32, u32)> {
        let known: HashMap<*const MeshData, &MeshResidency> = old.meshes.iter().map(|mesh| (Arc::as_ptr(&mesh.data), mesh)).collect();
        self.now = old.now;
        let mut pages: Vec<(u32, u32, u32)> = Vec::new();
        for (index, mesh) in self.meshes.iter().enumerate() {
            let Some(before) = known.get(&Arc::as_ptr(&mesh.data)) else { continue };
            let there = |page: &usize| before.resident[*page] && before.slot[*page] != NONE;
            pages.extend((0..before.resident.len()).filter(there).map(|page| (before.last_used[page], index as u32, page as u32)));
        }
        pages.sort_unstable_by(|a, b| b.0.cmp(&a.0).then((a.1, a.2).cmp(&(b.1, b.2))));
        let mut moved = Vec::new();
        for (_, mesh, page) in pages {
            // The pages it depends on come first, as when it was read.
            let mut wanted = vec![page];
            let mut next = 0;
            while next < wanted.len() {
                let m = &self.meshes[mesh as usize];
                wanted.extend(m.data.dependencies(wanted[next]).iter().filter(|page| !m.resident[**page as usize]));
                next += 1;
            }
            for page in wanted.into_iter().rev() {
                let m = &mut self.meshes[mesh as usize];
                if m.resident[page as usize] {
                    continue;
                }
                let Some(slot) = self.free.pop() else { return moved };
                let before = known[&Arc::as_ptr(&m.data)];
                m.resident[page as usize] = true;
                m.slot[page as usize] = slot;
                m.last_used[page as usize] = before.last_used[page as usize];
                m.dirty = true;
                self.owner[slot as usize] = Some((mesh, page));
                let word = self.root_words + slot * PAGE_WORDS;
                self.page_table[(m.page_table + page) as usize] = word;
                moved.push((old.root_words + before.slot[page as usize] * PAGE_WORDS, word));
            }
        }
        moved
    }

    pub(crate) fn total_words(&self) -> u64 {
        self.root_words as u64 + self.owner.len() as u64 * PAGE_WORDS as u64
    }

    pub(crate) fn page_count(&self) -> u32 {
        self.page_table.len() as u32
    }

    /// The root pages to load at the start.
    pub(crate) fn root_uploads(&self) -> Vec<PageUpload<'_>> {
        let mut uploads = Vec::new();
        for mesh in &self.meshes {
            for (p, entry) in mesh.data.pages.iter().enumerate() {
                if entry.root == 1 {
                    // The root pages are in the `.facet`, in memory: the read does not fail.
                    let words = mesh.asset.page_words(mesh.index, p as u32).expect("root page");
                    uploads.push((self.page_table[(mesh.page_table + p as u32) as usize], words));
                }
            }
        }
        uploads
    }

    /// Processes a return from the GPU: page usage and requests. Chooses the
    /// pages to read and starts the reads; the installations arrive
    /// with [`Self::poll`] (in synchronous mode already here).
    pub(crate) fn update(&mut self, requests: &[u32], usage: &[u32]) {
        for mesh in &mut self.meshes {
            let base = mesh.page_table as usize;
            for (p, used) in mesh.last_used.iter_mut().enumerate() {
                if let Some(&frame) = usage.get(base + p) {
                    *used = (*used).max(frame);
                    self.now = self.now.max(frame);
                }
            }
        }

        // Distinct requests, from the most urgent (prefetch, negative, last).
        let count = (requests.first().copied().unwrap_or(0)).min(REQUEST_CAPACITY) as usize;
        let mut wanted: Vec<(u32, u32, f32)> = (0..count)
            .filter_map(|i| {
                let r = requests.get(1 + i * 3..4 + i * 3)?;
                Some((r[0], r[1], f32::from_bits(r[2])))
            })
            .filter(|&(mesh, page, _)| {
                (mesh as usize) < self.meshes.len() && (page as usize) < self.meshes[mesh as usize].resident.len()
            })
            .collect();
        wanted.sort_by(|a, b| (a.0, a.1).cmp(&(b.0, b.1)).then(b.2.total_cmp(&a.2)));
        wanted.dedup_by_key(|r| (r.0, r.1));
        wanted.sort_by(|a, b| b.2.total_cmp(&a.2));
        self.stats.requested = wanted.iter().filter(|r| r.2 >= 0.0).count() as u32;
        self.stats.prefetch_requested = wanted.len() as u32 - self.stats.requested;
        self.missed_total += self.stats.requested as u64;
        self.stats.installed = 0;
        self.stats.evicted = 0;
        self.stats.starved = 0;
        self.stats.prefetched = 0;

        let mut started = 0usize;
        for &(mesh, page, priority) in &wanted {
            if self.in_flight >= MAX_IN_FLIGHT || started >= INSTALLS_PER_FRAME {
                break;
            }
            let prefetch = priority < 0.0;
            if prefetch && self.free.is_empty() {
                break;
            }
            let before = self.in_flight;
            if !self.ensure(mesh, page, !prefetch) {
                if !prefetch {
                    self.stats.starved += 1;
                }
                continue;
            }
            started += self.in_flight - before;
            if prefetch && self.in_flight > before {
                self.stats.prefetched += 1;
            }
        }
        self.poll();
    }

    /// Collects the finished reads and installs the ready pages, parents first.
    pub(crate) fn poll(&mut self) {
        let done = match &self.loader {
            Loader::Threads(workers) => workers.done(),
            Loader::Sync => Vec::new(),
        };
        for (mesh, page, words) in done {
            self.in_flight -= 1;
            self.arrive(mesh, page, words);
        }
        self.install_ready();
        self.stats.loading = self.in_flight as u32;
        self.stats.resident_slots =
            self.meshes.iter().map(|m| m.resident.iter().zip(&m.slot).filter(|(r, s)| **r && **s != NONE).count() as u32).sum();
        if self.meshes.iter().any(|m| m.dirty) {
            self.refresh_groups();
        }
    }

    /// The writes to the pool of the pages installed since the last call.
    pub(crate) fn take_uploads(&mut self) -> Vec<(u32, Vec<u32>)> {
        std::mem::take(&mut self.uploads)
    }

    /// True if the page table or the group bits must be reloaded.
    pub(crate) fn take_changed(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }

    fn arrive(&mut self, mesh: u32, page: u32, words: std::io::Result<Vec<u32>>) {
        let m = &self.meshes[mesh as usize];
        if !m.loading[page as usize] {
            return;
        }
        match words {
            Ok(words) => {
                self.arrived.insert((mesh, page), words);
            }
            Err(error) => {
                bevy::log::warn!("Facet: cannot read page {page} of mesh {mesh}: {error}");
                self.cancel(mesh, page);
            }
        }
    }

    /// A page being read that will not be installed: the slot becomes free again.
    fn cancel(&mut self, mesh: u32, page: u32) {
        let m = &mut self.meshes[mesh as usize];
        m.loading[page as usize] = false;
        let slot = std::mem::replace(&mut m.slot[page as usize], NONE);
        self.arrived.remove(&(mesh, page));
        if slot != NONE {
            self.owner[slot as usize] = None;
            self.free.push(slot);
        }
    }

    /// Installs the pages read with all dependencies resident; discards
    /// those waiting for a dependency that will never arrive.
    fn install_ready(&mut self) {
        loop {
            let mut progress = false;
            let keys: Vec<(u32, u32)> = self.arrived.keys().copied().collect();
            for (mesh, page) in keys {
                if self.uploads.len() >= INSTALLS_PER_FRAME {
                    return;
                }
                let m = &self.meshes[mesh as usize];
                let deps = m.data.dependencies(page);
                if deps.iter().all(|&d| m.resident[d as usize]) {
                    let words = self.arrived.remove(&(mesh, page)).unwrap();
                    let m = &mut self.meshes[mesh as usize];
                    let slot = m.slot[page as usize];
                    let word = self.root_words + slot * PAGE_WORDS;
                    m.loading[page as usize] = false;
                    m.resident[page as usize] = true;
                    // Just installed it counts as used: it is not freed right away.
                    m.last_used[page as usize] = self.now;
                    m.dirty = true;
                    self.page_table[(m.page_table + page) as usize] = word;
                    self.uploads.push((word, words));
                    self.stats.installed += 1;
                    self.changed = true;
                    progress = true;
                } else if deps.iter().any(|&d| !m.resident[d as usize] && !m.loading[d as usize]) {
                    self.cancel(mesh, page);
                    progress = true;
                }
            }
            if !progress {
                return;
            }
        }
    }

    /// Starts reading the page and its dependencies (parents first).
    /// `evict`: to get a slot one can be freed (not for prefetch).
    fn ensure(&mut self, mesh: u32, page: u32, evict: bool) -> bool {
        let m = &self.meshes[mesh as usize];
        if m.resident[page as usize] || m.loading[page as usize] {
            return true;
        }
        let deps = m.data.dependencies(page).to_vec();
        for d in deps {
            if !self.ensure(mesh, d, evict) {
                return false;
            }
        }
        let slot = match self.free.pop() {
            Some(slot) => slot,
            None if evict => match self.evict(mesh, page) {
                Some(slot) => slot,
                None => return false,
            },
            None => return false,
        };
        let m = &mut self.meshes[mesh as usize];
        m.loading[page as usize] = true;
        m.slot[page as usize] = slot;
        self.owner[slot as usize] = Some((mesh, page));
        self.in_flight += 1;
        let (asset, index) = (m.asset.clone(), m.index);
        match &self.loader {
            Loader::Sync => {
                let words = asset.page_words(index, page).map(|w| w.into_owned());
                self.in_flight -= 1;
                self.arrive(mesh, page, words);
            }
            Loader::Threads(workers) => {
                if !workers.give(ReadJob { mesh, page, asset, index }) {
                    self.in_flight -= 1;
                    self.cancel(mesh, page);
                    return false;
                }
            }
        }
        true
    }

    /// Frees the slot of the least recently used page among the resident ones,
    /// not used in the last frame and without resident or in-flight children. It does not
    /// touch `keep`.
    fn evict(&mut self, keep_mesh: u32, keep_page: u32) -> Option<u32> {
        let mut best: Option<(u32, u32)> = None;
        for (slot, owner) in self.owner.iter().enumerate() {
            let Some((mesh, page)) = *owner else { continue };
            if (mesh, page) == (keep_mesh, keep_page) {
                continue;
            }
            let m = &self.meshes[mesh as usize];
            if !m.resident[page as usize] {
                continue;
            }
            let used = m.last_used[page as usize];
            if used + 1 >= self.now {
                continue;
            }
            if m.dependents[page as usize].iter().any(|&d| m.resident[d as usize] || m.loading[d as usize]) {
                continue;
            }
            if best.is_none_or(|(_, b)| used < b) {
                best = Some((slot as u32, used));
            }
        }
        let (slot, _) = best?;
        let (mesh, page) = self.owner[slot as usize].take().unwrap();
        let m = &mut self.meshes[mesh as usize];
        m.resident[page as usize] = false;
        m.slot[page as usize] = NONE;
        m.dirty = true;
        self.page_table[(m.page_table + page) as usize] = NONE;
        self.stats.evicted += 1;
        self.changed = true;
        Some(slot)
    }

    fn refresh_groups(&mut self) {
        for mesh in &mut self.meshes {
            if !mesh.dirty {
                continue;
            }
            mesh.dirty = false;
            let available = residency::available_groups(&mesh.data, &mesh.resident);
            let base = mesh.group_bits as usize;
            for (w, chunk) in available.chunks(32).enumerate() {
                let mut bits = 0u32;
                for (b, &a) in chunk.iter().enumerate() {
                    bits |= (a as u32) << b;
                }
                self.group_bits[base + w] = bits;
            }
        }
    }

    /// Resident pages of a mesh (for the comparison CPU cut).
    pub(crate) fn resident(&self, mesh: usize) -> &[bool] {
        &self.meshes[mesh].resident
    }

    pub(crate) fn page_word(&self, mesh: usize, page: u32) -> u32 {
        self.page_table[(self.meshes[mesh].page_table + page) as usize]
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::facet::core::{cut::LodView, dag, encode, hierarchy, testmesh, validate};

    fn asset() -> (FacetAsset, dag::Dag, dag::SourceMesh) {
        let mut mesh = testmesh::cube_sphere(64, glam::Vec3::ZERO, 1.0, 0.05);
        mesh.validate().unwrap();
        let d = dag::build(&mut mesh);
        let h = hierarchy::build(&d);
        let e = encode::encode("m", &mesh, &d, &h, encode::DEFAULT_POSITION_PRECISION);
        (FacetAsset::in_memory(vec![Arc::new(e.mesh)], e.streaming), d, mesh)
    }

    fn memory(c: std::borrow::Cow<'_, [u32]>) -> &[u32] {
        match c {
            std::borrow::Cow::Borrowed(s) => s,
            std::borrow::Cow::Owned(_) => unreachable!("pages in memory"),
        }
    }

    /// The simulated GPU: traversal with the resident pages, requests and usage.
    fn frame(s: &Streaming, asset: &FacetAsset, view: &LodView, now: u32) -> (Vec<u32>, Vec<u32>, Vec<(u32, u32)>) {
        let selection = residency::select(&asset.meshes[0], |p| memory(asset.page_words(0, p).unwrap()), s.resident(0), view);
        let mut requests = vec![selection.requested.len() as u32];
        for p in &selection.requested {
            requests.extend_from_slice(&[0, *p, 1.0f32.to_bits()]);
        }
        let mut usage = vec![0u32; s.page_count() as usize];
        for &(p, _) in &selection.clusters {
            usage[p as usize] = now;
        }
        (requests, usage, selection.clusters)
    }

    #[test]
    fn converge_con_pool_grande() {
        let (asset, d, mesh) = asset();
        let pages = asset.meshes[0].pages.len() as u32;
        let mut s = Streaming::new(vec![(asset.clone(), 0)], pages, Loader::Sync);
        let view = LodView::perspective(glam::Vec3::new(0.0, 0.0, 1.3), 1.0, 900.0, 1.0, 0.01);
        for now in 1..200 {
            let (requests, usage, _) = frame(&s, &asset, &view, now);
            if requests[0] == 0 {
                break;
            }
            s.update(&requests, &usage);
        }
        let (requests, _, clusters) = frame(&s, &asset, &view, 999);
        assert_eq!(requests[0], 0, "streaming does not converge");
        let full =
            residency::select(&asset.meshes[0], |p| memory(asset.page_words(0, p).unwrap()), &vec![true; pages as usize], &view);
        assert_eq!(clusters, full.clusters);
        let _ = (d, mesh);
    }

    /// Another mesh arrives, and the pool is made again: what was there is there, wherever it
    /// goes, and of a smaller one what fits.
    #[test]
    fn a_mesh_that_is_added_does_not_take_the_pages_of_the_others() {
        let ((first, ..), (second, ..)) = (asset(), asset());
        let pages = first.meshes[0].pages.len() as u32;
        let mut old = Streaming::new(vec![(first.clone(), 0)], pages, Loader::Sync);
        let view = LodView::perspective(glam::Vec3::new(0.0, 0.0, 1.3), 1.0, 900.0, 1.0, 0.01);
        let mut pool: HashMap<u32, Vec<u32>> = HashMap::new();
        for now in 1..200 {
            let (requests, usage, _) = frame(&old, &first, &view, now);
            old.update(&requests, &usage);
            pool.extend(old.take_uploads());
        }
        let there = |s: &Streaming, mesh: usize| (0..pages as usize).filter(|page| s.meshes[mesh].slot[*page] != NONE).collect::<Vec<_>>();
        let before = there(&old, 0);
        assert!(before.len() > 4);
        for room in [pages * 2, before.len() as u32 / 2] {
            let mut new = Streaming::new(vec![(second.clone(), 0), (first.clone(), 0)], room, Loader::Sync);
            let moved = new.take_over(&old);
            new.poll();
            genitori_residenti(&new);
            assert_eq!(there(&new, 0), [0usize; 0], "nobody has read those of the new one");
            let after = there(&new, 1);
            assert_eq!(after.len(), before.len().min(room as usize));
            assert!(after.iter().all(|page| before.contains(page)) && moved.len() == after.len());
            for page in after {
                let place = new.page_table[new.meshes[1].page_table as usize + page];
                let (from, _) = *moved.iter().find(|(_, to)| *to == place).unwrap();
                assert_eq!(pool[&from], memory(first.page_words(0, page as u32).unwrap()), "the page {page} is where the table says");
            }
        }
    }

    /// Every resident page has its dependencies resident.
    fn genitori_residenti(s: &Streaming) {
        for m in &s.meshes {
            for (p, &resident) in m.resident.iter().enumerate() {
                if resident {
                    assert!(m.data.dependencies(p as u32).iter().all(|&d| m.resident[d as usize]), "child without parents");
                }
            }
        }
    }

    #[test]
    fn letture_su_thread_convergono() {
        let (asset, _, _) = asset();
        let pages = asset.meshes[0].pages.len() as u32;
        let mut s = Streaming::new(vec![(asset.clone(), 0)], pages, Loader::threads());
        assert!(matches!(s.loader, Loader::Threads { .. }));
        let view = LodView::perspective(glam::Vec3::new(0.0, 0.0, 1.3), 1.0, 900.0, 1.0, 0.01);
        let mut uploaded = 0;
        for now in 1..2000 {
            let (requests, usage, _) = frame(&s, &asset, &view, now);
            if requests[0] == 0 && s.stats.loading == 0 {
                break;
            }
            s.update(&requests, &usage);
            uploaded += s.take_uploads().len();
            genitori_residenti(&s);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let (requests, _, clusters) = frame(&s, &asset, &view, 9999);
        assert_eq!(requests[0], 0, "threaded streaming does not converge");
        let full =
            residency::select(&asset.meshes[0], |p| memory(asset.page_words(0, p).unwrap()), &vec![true; pages as usize], &view);
        assert_eq!(clusters, full.clusters);
        assert!(uploaded > 0);
    }

    #[test]
    fn il_prefetch_non_libera_pagine() {
        let (asset, _, _) = asset();
        let mut s = Streaming::new(vec![(asset.clone(), 0)], 2, Loader::Sync);
        let view = LodView::perspective(glam::Vec3::new(0.0, 0.0, 1.3), 1.0, 900.0, 1.0, 0.01);
        // Fills the pool with real, used pages.
        for now in 1..20 {
            let (requests, usage, _) = frame(&s, &asset, &view, now);
            s.update(&requests, &usage);
        }
        assert_eq!(s.stats.resident_slots, 2);
        // Many frames later (the pool pages are freeable) only a
        // prefetch arrives: it must not free anything.
        let page = (0..asset.meshes[0].pages.len() as u32).find(|&p| !s.resident(0)[p as usize]).unwrap();
        let requests = [1, 0, page, (-0.25f32).to_bits()];
        let root = asset.meshes[0].pages.iter().position(|e| e.root == 1).unwrap();
        let mut usage = vec![0; s.page_count() as usize];
        usage[root] = 100;
        s.update(&requests, &usage);
        assert_eq!((s.stats.evicted, s.stats.prefetched, s.stats.prefetch_requested), (0, 0, 1));
        assert!(!s.resident(0)[page as usize]);
        // The same page really requested frees a slot.
        let requests = [1, 0, page, 2.0f32.to_bits()];
        s.update(&requests, &usage);
        assert!(s.stats.evicted >= 1, "a real request can evict");
    }

    #[test]
    fn pool_minimo_resta_valido() {
        let (asset, d, mesh) = asset();
        let encoded = {
            let h = hierarchy::build(&d);
            encode::encode("m", &mesh, &d, &h, encode::DEFAULT_POSITION_PRECISION)
        };
        // A single slot beyond the roots: the view stays coarse but without cracks.
        let mut s = Streaming::new(vec![(asset.clone(), 0)], 1, Loader::Sync);
        for (k, z) in [1.3f32, 3.0, 1.2, 8.0, 1.1].into_iter().enumerate() {
            let view = LodView::perspective(glam::Vec3::new(0.3, 0.2, z), 1.0, 900.0, 1.0, 0.01);
            for now in 0..20 {
                let stamp = (k * 100 + now) as u32 + 1;
                let (requests, usage, clusters) = frame(&s, &asset, &view, stamp);
                let ids: Vec<u32> = clusters
                    .iter()
                    .map(|loc| encoded.locations.iter().position(|l| l == loc).unwrap() as u32)
                    .collect();
                assert_eq!(validate::open_edges(&d, &mesh.positions, &ids), 0, "cracks with a full pool");
                s.update(&requests, &usage);
                assert!(s.stats.resident_slots <= 1);
            }
        }
    }
}
