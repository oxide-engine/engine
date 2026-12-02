//! Streaming delle pagine in GPU (spec §5).
//!
//! - Il buffer delle pagine ha una regione per le pagine radice (sempre
//!   residenti) e un pool di slot da 128 KiB per le altre.
//! - La GPU, traversando la gerarchia, chiede le pagine che le mancano (con la
//!   priorità dell'errore che voleva raffinare) e marca col numero del frame
//!   quelle che ha usato. La CPU legge entrambe le cose qualche frame dopo
//!   senza bloccare.
//! - Ogni frame si installano le pagine richieste dalla più urgente, sempre i
//!   genitori prima dei figli (dipendenze); se il pool è pieno si libera la
//!   pagina usata meno di recente fra quelle non usate nell'ultimo frame e
//!   senza figli residenti.
//! - Dopo ogni cambiamento si aggiornano la tabella delle pagine e i bit di
//!   disponibilità dei gruppi ([`residency::available_groups`]): sono i
//!   "fix-up" della spec, ricalcolati invece che applicati a pezzi.

use std::sync::Arc;

use super::asset::FacetAsset;
use super::core::format::{MeshData, NONE, PAGE_BYTES};
use super::core::residency;

pub(crate) const PAGE_WORDS: u32 = (PAGE_BYTES / 4) as u32;
/// Richieste lette per frame (come `REQUEST_CAPACITY` in `cull.wesl`).
pub(crate) const REQUEST_CAPACITY: u32 = 16384;
/// Al più tante pagine installate per frame (16 MiB di upload).
const INSTALLS_PER_FRAME: usize = 128;

/// Una mesh vista dallo streaming.
pub(crate) struct MeshResidency {
    pub(crate) data: Arc<MeshData>,
    asset: FacetAsset,
    index: u32,
    /// Prima voce della mesh nella tabella delle pagine (e nell'uso).
    pub(crate) page_table: u32,
    /// Prima parola della mesh nei bit dei gruppi.
    pub(crate) group_bits: u32,
    pub(crate) resident: Vec<bool>,
    slot: Vec<u32>,
    last_used: Vec<u32>,
    /// Pagine che dipendono da questa (contengono figli dei suoi cluster).
    dependents: Vec<Vec<u32>>,
    dirty: bool,
}

/// Numeri dello streaming.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StreamingStats {
    pub pool_slots: u32,
    pub resident_slots: u32,
    pub requested: u32,
    pub installed: u32,
    pub evicted: u32,
    /// Richieste rimaste fuori perché il pool è pieno di pagine in uso.
    pub starved: u32,
}

pub(crate) struct Streaming {
    pub(crate) meshes: Vec<MeshResidency>,
    /// Parole della regione delle pagine radice: il pool comincia lì.
    root_words: u32,
    owner: Vec<Option<(u32, u32)>>,
    free: Vec<u32>,
    /// Tabella delle pagine (parola d'inizio o [`NONE`]) per tutte le mesh.
    pub(crate) page_table: Vec<u32>,
    pub(crate) group_bits: Vec<u32>,
    /// Frame più recente visto nell'uso delle pagine.
    now: u32,
    pub(crate) stats: StreamingStats,
}

/// Una scrittura da fare nel buffer delle pagine: (parola d'inizio, dati).
pub(crate) type PageUpload<'a> = (u32, std::borrow::Cow<'a, [u32]>);

impl Streaming {
    /// Stato iniziale: solo le pagine radice. Restituisce anche dove scriverle.
    pub(crate) fn new(meshes: Vec<(FacetAsset, u32)>, pool_slots: u32) -> Self {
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
                slot: vec![NONE; pages],
                last_used: vec![0; pages],
                dependents,
                dirty: true,
            });
            group_bits_len += groups.div_ceil(32);
        }
        let mut streaming = Self {
            meshes: residency,
            root_words,
            owner: vec![None; pool_slots as usize],
            free: (0..pool_slots).rev().collect(),
            page_table,
            group_bits: vec![0; group_bits_len.max(1) as usize],
            now: 0,
            stats: StreamingStats { pool_slots, ..Default::default() },
        };
        streaming.refresh_groups();
        streaming
    }

    pub(crate) fn total_words(&self) -> u64 {
        self.root_words as u64 + self.owner.len() as u64 * PAGE_WORDS as u64
    }

    pub(crate) fn page_count(&self) -> u32 {
        self.page_table.len() as u32
    }

    /// Le pagine radice da caricare all'inizio.
    pub(crate) fn root_uploads(&self) -> Vec<PageUpload<'_>> {
        let mut uploads = Vec::new();
        for mesh in &self.meshes {
            for (p, entry) in mesh.data.pages.iter().enumerate() {
                if entry.root == 1 {
                    // Le pagine radice sono nel `.facet`, in memoria: la lettura non fallisce.
                    let words = mesh.asset.page_words(mesh.index, p as u32).expect("pagina radice");
                    uploads.push((self.page_table[(mesh.page_table + p as u32) as usize], words));
                }
            }
        }
        uploads
    }

    /// Elabora un ritorno della GPU: uso delle pagine e richieste. Restituisce
    /// le pagine da scrivere nel pool.
    pub(crate) fn update(&mut self, requests: &[u32], usage: &[u32]) -> Vec<(u32, u32)> {
        for mesh in &mut self.meshes {
            let base = mesh.page_table as usize;
            for (p, used) in mesh.last_used.iter_mut().enumerate() {
                if let Some(&frame) = usage.get(base + p) {
                    *used = (*used).max(frame);
                    self.now = self.now.max(frame);
                }
            }
        }

        // Richieste distinte, dalla più urgente.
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
        self.stats.requested = wanted.len() as u32;
        self.stats.installed = 0;
        self.stats.evicted = 0;
        self.stats.starved = 0;

        let mut installed: Vec<(u32, u32)> = Vec::new();
        for &(mesh, page, _) in &wanted {
            if installed.len() >= INSTALLS_PER_FRAME {
                break;
            }
            if !self.ensure(mesh, page, &mut installed) {
                self.stats.starved += 1;
            }
        }
        self.stats.installed = installed.len() as u32;
        self.stats.resident_slots = self.owner.iter().filter(|o| o.is_some()).count() as u32;
        if self.meshes.iter().any(|m| m.dirty) {
            self.refresh_groups();
        }
        installed
    }

    /// Dove scrivere una pagina installata e i suoi dati.
    pub(crate) fn upload(&self, (mesh, page): (u32, u32)) -> std::io::Result<PageUpload<'_>> {
        let m = &self.meshes[mesh as usize];
        Ok((self.page_table[(m.page_table + page) as usize], m.asset.page_words(m.index, page)?))
    }

    /// Una pagina installata che non si è potuta leggere: torna non residente
    /// (e con lei, al prossimo ricalcolo, i gruppi che ne dipendono).
    pub(crate) fn fail(&mut self, (mesh, page): (u32, u32)) {
        let m = &mut self.meshes[mesh as usize];
        let slot = m.slot[page as usize];
        m.resident[page as usize] = false;
        m.slot[page as usize] = NONE;
        m.dirty = true;
        self.page_table[(m.page_table + page) as usize] = NONE;
        if slot != NONE {
            self.owner[slot as usize] = None;
            self.free.push(slot);
        }
        self.refresh_groups();
    }

    /// Rende residente la pagina con le sue dipendenze, genitori prima.
    fn ensure(&mut self, mesh: u32, page: u32, installed: &mut Vec<(u32, u32)>) -> bool {
        if self.meshes[mesh as usize].resident[page as usize] {
            return true;
        }
        let deps = self.meshes[mesh as usize].data.dependencies(page).to_vec();
        for d in deps {
            if !self.ensure(mesh, d, installed) {
                return false;
            }
        }
        let Some(slot) = self.free.pop().or_else(|| self.evict(mesh, page)) else {
            return false;
        };
        let word = self.root_words + slot * PAGE_WORDS;
        let m = &mut self.meshes[mesh as usize];
        m.resident[page as usize] = true;
        m.slot[page as usize] = slot;
        // Appena installata conta come usata: non la si libera subito.
        m.last_used[page as usize] = self.now;
        m.dirty = true;
        self.page_table[(m.page_table + page) as usize] = word;
        self.owner[slot as usize] = Some((mesh, page));
        installed.push((mesh, page));
        true
    }

    /// Libera lo slot della pagina usata meno di recente fra quelle non usate
    /// nell'ultimo frame e senza figli residenti. Non tocca `keep`.
    fn evict(&mut self, keep_mesh: u32, keep_page: u32) -> Option<u32> {
        let mut best: Option<(u32, u32)> = None;
        for (slot, owner) in self.owner.iter().enumerate() {
            let Some((mesh, page)) = *owner else { continue };
            if (mesh, page) == (keep_mesh, keep_page) {
                continue;
            }
            let m = &self.meshes[mesh as usize];
            let used = m.last_used[page as usize];
            if used + 1 >= self.now {
                continue;
            }
            if m.dependents[page as usize].iter().any(|&d| m.resident[d as usize]) {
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

    /// Pagine residenti di una mesh (per il taglio CPU di confronto).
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
        let d = dag::build(&mesh);
        let h = hierarchy::build(&d);
        let e = encode::encode("m", &mesh, &d, &h, encode::DEFAULT_POSITION_PRECISION);
        (FacetAsset::in_memory(vec![Arc::new(e.mesh)], e.streaming), d, mesh)
    }

    fn memory(c: std::borrow::Cow<'_, [u32]>) -> &[u32] {
        match c {
            std::borrow::Cow::Borrowed(s) => s,
            std::borrow::Cow::Owned(_) => unreachable!("pagine in memoria"),
        }
    }

    /// La GPU simulata: traversata con le pagine residenti, richieste e uso.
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
        let mut s = Streaming::new(vec![(asset.clone(), 0)], pages);
        let view = LodView::perspective(glam::Vec3::new(0.0, 0.0, 1.3), 1.0, 900.0, 1.0, 0.01);
        for now in 1..200 {
            let (requests, usage, _) = frame(&s, &asset, &view, now);
            if requests[0] == 0 {
                break;
            }
            s.update(&requests, &usage);
        }
        let (requests, _, clusters) = frame(&s, &asset, &view, 999);
        assert_eq!(requests[0], 0, "lo streaming non converge");
        let full =
            residency::select(&asset.meshes[0], |p| memory(asset.page_words(0, p).unwrap()), &vec![true; pages as usize], &view);
        assert_eq!(clusters, full.clusters);
        let _ = (d, mesh);
    }

    #[test]
    fn pool_minimo_resta_valido() {
        let (asset, d, mesh) = asset();
        let encoded = {
            let h = hierarchy::build(&d);
            encode::encode("m", &mesh, &d, &h, encode::DEFAULT_POSITION_PRECISION)
        };
        // Un solo slot oltre le radici: la vista resta grossolana ma senza crepe.
        let mut s = Streaming::new(vec![(asset.clone(), 0)], 1);
        for (k, z) in [1.3f32, 3.0, 1.2, 8.0, 1.1].into_iter().enumerate() {
            let view = LodView::perspective(glam::Vec3::new(0.3, 0.2, z), 1.0, 900.0, 1.0, 0.01);
            for now in 0..20 {
                let stamp = (k * 100 + now) as u32 + 1;
                let (requests, usage, clusters) = frame(&s, &asset, &view, stamp);
                let ids: Vec<u32> = clusters
                    .iter()
                    .map(|loc| encoded.locations.iter().position(|l| l == loc).unwrap() as u32)
                    .collect();
                assert_eq!(validate::open_edges(&d, &mesh.positions, &ids), 0, "crepe con il pool pieno");
                s.update(&requests, &usage);
                assert!(s.stats.resident_slots <= 1);
            }
        }
    }
}
