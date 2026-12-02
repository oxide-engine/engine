//! Streaming delle pagine in GPU (spec §5).
//!
//! - Il buffer delle pagine ha una regione per le pagine radice (sempre
//!   residenti) e un pool di slot da 128 KiB per le altre.
//! - La GPU, traversando la gerarchia, chiede le pagine che le mancano (con la
//!   priorità dell'errore che voleva raffinare) e marca col numero del frame
//!   quelle che ha usato. La CPU legge entrambe le cose qualche frame dopo
//!   senza bloccare.
//! - Ogni frame si scelgono le pagine richieste dalla più urgente, con le loro
//!   dipendenze (i genitori); a ognuna si riserva uno slot e la si legge su un
//!   thread di I/O ([`Loader`]), senza fermare il render. Se il pool è pieno
//!   si libera la pagina usata meno di recente fra quelle non usate
//!   nell'ultimo frame e senza figli residenti o in lettura.
//! - Una pagina letta si installa (dati nel pool, voce nella tabella) solo
//!   quando le sue dipendenze sono residenti: i genitori restano sempre prima
//!   dei figli anche se le letture finiscono in ordine sparso.
//! - Prefetch: le richieste con priorità negativa (la GPU le fa per le pagine
//!   che servirebbero avvicinandosi, vedi `cull.wesl`) usano solo slot liberi
//!   e non liberano mai altre pagine.
//! - Dopo ogni cambiamento si aggiornano la tabella delle pagine e i bit di
//!   disponibilità dei gruppi ([`residency::available_groups`]): sono i
//!   "fix-up" della spec, ricalcolati invece che applicati a pezzi.

use std::collections::BTreeMap;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

use super::asset::FacetAsset;
use super::core::format::{MeshData, NONE, PAGE_BYTES};
use super::core::residency;

pub(crate) const PAGE_WORDS: u32 = (PAGE_BYTES / 4) as u32;
/// Richieste lette per frame (come `REQUEST_CAPACITY` in `cull.wesl`).
pub(crate) const REQUEST_CAPACITY: u32 = 16384;
/// Al più tante pagine installate per frame (16 MiB di upload).
const INSTALLS_PER_FRAME: usize = 128;
/// Al più tante pagine in lettura insieme (64 MiB).
const MAX_IN_FLIGHT: usize = 512;
/// Thread di I/O: le letture sono a intervalli di un file, poche alla volta bastano.
const IO_THREADS: usize = 2;

/// Una pagina letta: (mesh, pagina, parole o errore).
type ReadResult = (u32, u32, std::io::Result<Vec<u32>>);

pub(crate) struct ReadJob {
    mesh: u32,
    page: u32,
    asset: FacetAsset,
    index: u32,
}

/// Chi legge le pagine: subito nel thread del render (test, confronti) o su
/// thread di I/O, con i risultati raccolti al frame dopo.
pub(crate) enum Loader {
    Sync,
    /// `results` in un `Mutex` solo perché le risorse di Bevy devono essere `Sync`.
    Threads { jobs: Sender<ReadJob>, results: Mutex<Receiver<ReadResult>> },
}

impl Loader {
    pub(crate) fn threads() -> Self {
        let (jobs, job_receiver) = channel::<ReadJob>();
        let (result_sender, results) = channel();
        let job_receiver = Arc::new(Mutex::new(job_receiver));
        for k in 0..IO_THREADS {
            let job_receiver = job_receiver.clone();
            let result_sender = result_sender.clone();
            // I thread finiscono quando lo `Streaming` (e con lui `jobs`) sparisce.
            let spawned = std::thread::Builder::new().name(format!("facet-io-{k}")).spawn(move || {
                loop {
                    let job = job_receiver.lock().map_err(|_| ()).and_then(|r| r.recv().map_err(|_| ()));
                    let Ok(job) = job else { break };
                    let words = job.asset.page_words(job.index, job.page).map(|w| w.into_owned());
                    if result_sender.send((job.mesh, job.page, words)).is_err() {
                        break;
                    }
                }
            });
            if spawned.is_err() {
                return Self::Sync;
            }
        }
        Self::Threads { jobs, results: Mutex::new(results) }
    }
}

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
    /// In lettura: lo slot è già riservato, la pagina non è ancora residente.
    loading: Vec<bool>,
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
    /// Pagine in lettura sui thread di I/O.
    pub loading: u32,
    /// Richieste di prefetch in questo frame, e quante sono partite.
    pub prefetch_requested: u32,
    pub prefetched: u32,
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
    loader: Loader,
    /// Pagine lette che aspettano le loro dipendenze (ordinate: installazione
    /// deterministica).
    arrived: BTreeMap<(u32, u32), Vec<u32>>,
    in_flight: usize,
    /// Scritture da fare nel pool, pronte per [`Self::take_uploads`].
    uploads: Vec<(u32, Vec<u32>)>,
    /// Tabella delle pagine e bit dei gruppi cambiati dall'ultimo [`Self::take_changed`].
    changed: bool,
    /// Tempo peggiore dello streaming nel thread del render dall'ultimo log.
    pub(crate) worst_frame: std::time::Duration,
    /// Somma delle richieste vere di tutti i frame: pagine che servivano già
    /// e mancavano (il prefetch le fa calare).
    pub(crate) missed_total: u64,
}

/// Una scrittura da fare nel buffer delle pagine: (parola d'inizio, dati).
pub(crate) type PageUpload<'a> = (u32, std::borrow::Cow<'a, [u32]>);

impl Streaming {
    /// Stato iniziale: solo le pagine radice. Restituisce anche dove scriverle.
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

    /// Elabora un ritorno della GPU: uso delle pagine e richieste. Sceglie le
    /// pagine da leggere e fa partire le letture; le installazioni arrivano
    /// con [`Self::poll`] (nel modo sincrono già qui).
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

        // Richieste distinte, dalla più urgente (il prefetch, negativo, per ultimo).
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

    /// Raccoglie le letture finite e installa le pagine pronte, genitori prima.
    pub(crate) fn poll(&mut self) {
        let mut done = Vec::new();
        if let Loader::Threads { results, .. } = &self.loader
            && let Ok(results) = results.lock()
        {
            while let Ok(result) = results.try_recv() {
                done.push(result);
            }
        }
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

    /// Le scritture nel pool delle pagine installate dall'ultima chiamata.
    pub(crate) fn take_uploads(&mut self) -> Vec<(u32, Vec<u32>)> {
        std::mem::take(&mut self.uploads)
    }

    /// Vero se tabella delle pagine o bit dei gruppi vanno ricaricati.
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
                bevy::log::warn!("Facet: lettura della pagina {page} della mesh {mesh} fallita: {error}");
                self.cancel(mesh, page);
            }
        }
    }

    /// Una pagina in lettura che non si installerà: lo slot torna libero.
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

    /// Installa le pagine lette con tutte le dipendenze residenti; scarta
    /// quelle che aspettano una dipendenza che non arriverà più.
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
                    // Appena installata conta come usata: non la si libera subito.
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

    /// Avvia la lettura della pagina e delle sue dipendenze (genitori prima).
    /// `evict`: per avere uno slot si può liberarne uno (non per il prefetch).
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
            Loader::Threads { jobs, .. } => {
                if jobs.send(ReadJob { mesh, page, asset, index }).is_err() {
                    self.in_flight -= 1;
                    self.cancel(mesh, page);
                    return false;
                }
            }
        }
        true
    }

    /// Libera lo slot della pagina usata meno di recente fra quelle residenti,
    /// non usate nell'ultimo frame e senza figli residenti o in lettura. Non
    /// tocca `keep`.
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
        assert_eq!(requests[0], 0, "lo streaming non converge");
        let full =
            residency::select(&asset.meshes[0], |p| memory(asset.page_words(0, p).unwrap()), &vec![true; pages as usize], &view);
        assert_eq!(clusters, full.clusters);
        let _ = (d, mesh);
    }

    /// Ogni pagina residente ha le sue dipendenze residenti.
    fn genitori_residenti(s: &Streaming) {
        for m in &s.meshes {
            for (p, &resident) in m.resident.iter().enumerate() {
                if resident {
                    assert!(m.data.dependencies(p as u32).iter().all(|&d| m.resident[d as usize]), "figlio senza genitori");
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
        assert_eq!(requests[0], 0, "lo streaming su thread non converge");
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
        // Riempie il pool con pagine vere e usate.
        for now in 1..20 {
            let (requests, usage, _) = frame(&s, &asset, &view, now);
            s.update(&requests, &usage);
        }
        assert_eq!(s.stats.resident_slots, 2);
        // Molti frame dopo (le pagine del pool sono liberabili) arriva solo un
        // prefetch: non deve liberare nulla.
        let page = (0..asset.meshes[0].pages.len() as u32).find(|&p| !s.resident(0)[p as usize]).unwrap();
        let requests = [1, 0, page, (-0.25f32).to_bits()];
        let root = asset.meshes[0].pages.iter().position(|e| e.root == 1).unwrap();
        let mut usage = vec![0; s.page_count() as usize];
        usage[root] = 100;
        s.update(&requests, &usage);
        assert_eq!((s.stats.evicted, s.stats.prefetched, s.stats.prefetch_requested), (0, 0, 1));
        assert!(!s.resident(0)[page as usize]);
        // La stessa pagina chiesta davvero libera uno slot.
        let requests = [1, 0, page, 2.0f32.to_bits()];
        s.update(&requests, &usage);
        assert!(s.stats.evicted >= 1, "una richiesta vera può liberare");
    }

    #[test]
    fn pool_minimo_resta_valido() {
        let (asset, d, mesh) = asset();
        let encoded = {
            let h = hierarchy::build(&d);
            encode::encode("m", &mesh, &d, &h, encode::DEFAULT_POSITION_PRECISION)
        };
        // Un solo slot oltre le radici: la vista resta grossolana ma senza crepe.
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
                assert_eq!(validate::open_edges(&d, &mesh.positions, &ids), 0, "crepe con il pool pieno");
                s.update(&requests, &usage);
                assert!(s.stats.resident_slots <= 1);
            }
        }
    }
}
