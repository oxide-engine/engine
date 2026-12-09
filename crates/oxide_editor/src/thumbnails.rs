//! Miniature del Content Browser (e di picker e tooltip).
//!
//! Le texture (PNG, JPEG, HDR) diventano PNG da 128 px in
//! `.oxide/thumbnails/<hash>.png`, generate da un piccolo pool di thread di
//! lavoro. Il nome è l'hash del contenuto della sorgente: una sorgente
//! modificata ha una miniatura nuova, e quella vecchia non viene mai letta
//! per sbaglio dalla cache delle immagini di GPUI.
//!
//! Materiali, istanze, effetti e glTF li disegna il gioco
//! (`oxide.thumbnail.render`): si accodano qui e una richiesta a intervalli
//! (vedi `ProjectState`) li manda al gioco e raccoglie quelli finiti. Il loro
//! nome è l'hash dell'asset, delle sue impostazioni d'import e di tutto ciò
//! da cui dipende (texture, funzioni, il materiale padre): cambia uno di
//! questi e la miniatura si rifà. Gli effetti hanno anche i fotogrammi di
//! un'animazione di due secondi (vedi [`Thumbnails::frames`]). Gli altri tipi
//! hanno un'icona per tipo disegnata dal pannello: niente da generare.

use oxide_project::{AssetDatabase, AssetGuid, AssetKind, AssetRecord};
use oxide_protocol::thumbnail::{ThumbnailDone, ThumbnailJob, ThumbnailKind, frame_file, frames_dir};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

/// The longest side of a thumbnail, in pixels: sharp up to the Content
/// Browser's biggest tiles on a high-DPI screen.
pub const SIZE: u32 = 256;
/// Fotogrammi dell'animazione degli effetti, e a che velocità girano.
pub const EFFECT_FRAMES: u32 = 24;
pub const EFFECT_FPS: f32 = 12.0;
/// Cambia quando lo studio del gioco cambia aspetto: le miniature si rifanno.
const STUDIO_VERSION: u32 = 2;
/// Lavori mandati al gioco insieme, al massimo.
const IN_FLIGHT: usize = 12;

struct Job {
    key: String,
    source: PathBuf,
    out: PathBuf,
}

pub struct Thumbnails {
    dir: Option<PathBuf>,
    ready: HashMap<String, PathBuf>,
    pending: HashSet<String>,
    failed: HashSet<String>,
    jobs: Sender<Job>,
    done: Receiver<(String, Result<PathBuf, String>)>,
    /// Lavori per il gioco: in coda e già mandati.
    remote_queue: VecDeque<ThumbnailJob>,
    remote_sent: Vec<ThumbnailJob>,
    /// Fotogrammi degli effetti, per chiave.
    frames: HashMap<String, Vec<PathBuf>>,
    /// Miniature generate in questa sessione (le altre erano in cache).
    pub generated: usize,
    /// The file name of each asset's thumbnail, worked out once per scan:
    /// the panel asks for every visible thumbnail at every draw.
    keys: HashMap<AssetGuid, String>,
}

impl Thumbnails {
    pub fn new() -> Self {
        let (jobs, queue) = mpsc::channel::<Job>();
        let (results, done) = mpsc::channel();
        let queue = Arc::new(Mutex::new(queue));
        // Metà dei core, al massimo 4: il gioco e la build girano accanto.
        let workers = std::thread::available_parallelism().map_or(2, |n| n.get() / 2).clamp(1, 4);
        for index in 0..workers {
            let queue = queue.clone();
            let results = results.clone();
            let spawned = std::thread::Builder::new().name(format!("oxide-thumbnail-{index}")).spawn(move || {
                loop {
                    let job = match queue.lock().map(|queue| queue.recv()) {
                        Ok(Ok(job)) => job,
                        _ => return,
                    };
                    let result = make(&job.source, &job.out).map(|()| job.out.clone()).map_err(|err| format!("{err:#}"));
                    if results.send((job.key, result)).is_err() {
                        return;
                    }
                }
            });
            if let Err(err) = spawned {
                eprintln!("cannot start the thumbnail thread: {err}");
            }
        }
        Self {
            dir: None,
            ready: HashMap::new(),
            pending: HashSet::new(),
            failed: HashSet::new(),
            jobs,
            done,
            remote_queue: VecDeque::new(),
            remote_sent: Vec::new(),
            frames: HashMap::new(),
            generated: 0,
            keys: HashMap::new(),
        }
    }

    /// Cambia progetto: la cache è per progetto.
    pub fn set_dir(&mut self, dir: PathBuf) {
        self.dir = Some(dir);
        self.ready.clear();
        self.pending.clear();
        self.failed.clear();
        self.remote_queue.clear();
        self.remote_sent.clear();
        self.frames.clear();
        self.keys.clear();
    }

    /// The asset database changed (a scan): thumbnail names are worked out again.
    pub fn forget_keys(&mut self) {
        self.keys.clear();
    }

    /// `true` se il tipo ha una miniatura vera (non un'icona).
    pub fn supports(kind: AssetKind) -> bool {
        matches!(kind, AssetKind::Texture | AssetKind::HdrTexture) || rendered(kind).is_some()
    }

    /// La miniatura se è pronta; altrimenti la mette in coda e restituisce `None`.
    pub fn request(&mut self, record: &AssetRecord, content: &Path, db: &AssetDatabase) -> Option<PathBuf> {
        if !Self::supports(record.kind) {
            return None;
        }
        let key = self.keys.entry(record.guid).or_insert_with(|| key(record, db)).clone();
        if let Some(path) = self.ready.get(&key) {
            return Some(path.clone());
        }
        let dir = self.dir.as_ref()?;
        let out = dir.join(format!("{key}.png"));
        // Già in cache da una sessione precedente: niente lavoro.
        if out.is_file() {
            self.ready.insert(key, out.clone());
            return Some(out);
        }
        if self.pending.contains(&key) || self.failed.contains(&key) {
            return None;
        }
        self.pending.insert(key.clone());
        match rendered(record.kind) {
            Some(kind) => self.remote_queue.push_back(ThumbnailJob {
                key,
                kind,
                path: record.path.clone(),
                out: out.to_string_lossy().into_owned(),
                size: SIZE,
                frames: if kind == ThumbnailKind::Effect { EFFECT_FRAMES } else { 0 },
            }),
            None => {
                let _ = self.jobs.send(Job { key, source: content.join(&record.path), out });
            }
        }
        None
    }

    /// I fotogrammi dell'animazione di una miniatura pronta (gli effetti).
    pub fn frames(&mut self, thumbnail: &Path) -> Option<Vec<PathBuf>> {
        let key = thumbnail.file_stem()?.to_string_lossy().into_owned();
        if let Some(frames) = self.frames.get(&key) {
            return (!frames.is_empty()).then(|| frames.clone());
        }
        let dir = frames_dir(thumbnail);
        let frames: Vec<PathBuf> = (0..EFFECT_FRAMES).map(|index| frame_file(&dir, index)).take_while(|file| file.is_file()).collect();
        self.frames.insert(key, frames.clone());
        (!frames.is_empty()).then_some(frames)
    }

    /// I lavori da mandare al gioco: quelli già mandati (il gioco ignora
    /// quelli che conosce, e un gioco riavviato li riprende) più i nuovi.
    pub fn remote_jobs(&mut self) -> Vec<ThumbnailJob> {
        while self.remote_sent.len() < IN_FLIGHT {
            let Some(job) = self.remote_queue.pop_front() else { break };
            self.remote_sent.push(job);
        }
        self.remote_sent.clone()
    }

    pub fn has_remote_work(&self) -> bool {
        !self.remote_queue.is_empty() || !self.remote_sent.is_empty()
    }

    /// I lavori finiti dal gioco; `true` se ce n'è almeno uno.
    pub fn remote_done(&mut self, finished: Vec<ThumbnailDone>) -> bool {
        let mut any = false;
        for done in finished {
            let Some(at) = self.remote_sent.iter().position(|job| job.key == done.key) else { continue };
            let job = self.remote_sent.remove(at);
            self.pending.remove(&job.key);
            let out = PathBuf::from(&job.out);
            match done.error {
                None if out.is_file() => {
                    self.ready.insert(job.key, out);
                    self.generated += 1;
                }
                error => {
                    eprintln!("thumbnail of {} not made: {}", job.path, error.unwrap_or_else(|| "no file".into()));
                    self.failed.insert(job.key);
                }
            }
            any = true;
        }
        any
    }

    /// Raccoglie le miniature finite; `true` se ce n'è almeno una nuova.
    pub fn drain(&mut self) -> bool {
        let mut any = false;
        while let Ok((key, result)) = self.done.try_recv() {
            self.pending.remove(&key);
            match result {
                Ok(path) => {
                    self.ready.insert(key, path);
                    self.generated += 1;
                }
                Err(err) => {
                    eprintln!("thumbnail not generated: {err}");
                    self.failed.insert(key);
                }
            }
            any = true;
        }
        any
    }

    pub fn pending(&self) -> usize {
        self.pending.len()
    }
}

/// Lo studio del gioco che disegna la miniatura di un tipo.
fn rendered(kind: AssetKind) -> Option<ThumbnailKind> {
    match kind {
        AssetKind::Material | AssetKind::MaterialInstance => Some(ThumbnailKind::Material),
        AssetKind::Effect => Some(ThumbnailKind::Effect),
        AssetKind::Gltf => Some(ThumbnailKind::Model),
        AssetKind::Splat => Some(ThumbnailKind::Splat),
        _ => None,
    }
}

/// Il nome della miniatura. Le texture: l'hash della sorgente. Le altre:
/// l'hash dell'asset, delle sue impostazioni e di tutto ciò che usa.
fn key(record: &AssetRecord, db: &AssetDatabase) -> String {
    let Some(kind) = rendered(record.kind) else {
        return format!("tex{SIZE}-{}", record.hash.get(..32).unwrap_or(&record.hash));
    };
    let mut hash = Fnv::default();
    hash.write(&STUDIO_VERSION.to_le_bytes());
    hash.write(format!("{kind:?}|{}|{:?}|{:?}|{:?}", record.hash, record.gltf, record.texture, record.splat).as_bytes());
    for guid in db.closure([record.guid]) {
        if guid == record.guid {
            continue;
        }
        if let Some(dependency) = db.get(guid) {
            hash.write(format!("|{}|{:?}", dependency.hash, dependency.texture).as_bytes());
        }
    }
    let prefix = match kind {
        ThumbnailKind::Material => "mat",
        ThumbnailKind::Effect => "fx",
        ThumbnailKind::Model => "mdl",
        ThumbnailKind::Splat => "splat",
    };
    format!("{prefix}-{:016x}", hash.0)
}

/// FNV-1a a 64 bit: stabile fra le versioni del compilatore (la miniatura in
/// cache resta valida).
struct Fnv(u64);

impl Default for Fnv {
    fn default() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }
}

impl Fnv {
    fn write(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.0 ^= u64::from(*byte);
            self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
}

/// Decodifica, riduce e scrive la miniatura (prima su un file temporaneo).
fn make(source: &Path, out: &Path) -> anyhow::Result<()> {
    if out.is_file() {
        return Ok(());
    }
    let image = image::ImageReader::open(source)?.with_guessed_format()?.decode()?;
    let thumbnail = image.thumbnail(SIZE, SIZE).to_rgba8();
    if let Some(dir) = out.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = out.with_extension("tmp");
    thumbnail.save_with_format(&tmp, image::ImageFormat::Png)?;
    std::fs::rename(&tmp, out)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxide_project::AssetGuid;

    fn record(path: &str, kind: AssetKind, hash: &str, dependencies: Vec<AssetGuid>) -> AssetRecord {
        AssetRecord {
            guid: AssetGuid::new(),
            path: path.into(),
            kind,
            size: 1,
            modified: 0,
            hash: hash.into(),
            dependencies,
            missing: Vec::new(),
            texture: None,
            gltf: None,
            splat: None,
            animations: Vec::new(),
            joints: 0,
        }
    }

    #[test]
    fn a_changed_texture_remakes_the_material_thumbnail() {
        let mut db = AssetDatabase::empty();
        let texture = record("t.png", AssetKind::Texture, "aaaa", Vec::new());
        let material = record("m.oxmat", AssetKind::Material, "bbbb", vec![texture.guid]);
        let instance = record("i.oxmatinst", AssetKind::MaterialInstance, "cccc", vec![material.guid]);
        for record in [&texture, &material, &instance] {
            db.assets.insert(record.guid, record.clone());
        }
        let (before, before_instance) = (key(&material, &db), key(&instance, &db));
        assert!(before.starts_with("mat-") && before != before_instance);
        db.assets.get_mut(&texture.guid).unwrap().hash = "dddd".into();
        // Anche l'istanza, che usa la texture attraverso il padre.
        assert_ne!(key(&material, &db), before);
        assert_ne!(key(&instance, &db), before_instance);
        // Le texture restano col nome di prima: l'hash della sorgente.
        assert_eq!(key(&texture, &db), format!("tex{SIZE}-aaaa"));
    }

    #[test]
    fn rendered_kinds_go_to_the_game() {
        let dir = std::env::temp_dir().join(format!("oxide-thumbnails-remote-{}", std::process::id()));
        let mut thumbnails = Thumbnails::new();
        thumbnails.set_dir(dir.clone());
        let mut db = AssetDatabase::empty();
        let effect = record("fx/fire.oxfx", AssetKind::Effect, "eeee", Vec::new());
        db.assets.insert(effect.guid, effect.clone());
        assert_eq!(thumbnails.request(&effect, &dir, &db), None);
        let jobs = thumbnails.remote_jobs();
        assert_eq!(jobs.len(), 1);
        assert_eq!((jobs[0].kind, jobs[0].frames), (ThumbnailKind::Effect, EFFECT_FRAMES));
        // Chiesta di nuovo, non si accoda due volte; rimandata finché non finisce.
        thumbnails.request(&effect, &dir, &db);
        assert_eq!(thumbnails.remote_jobs().len(), 1);
        // Il gioco dice "fatto" ma il file non c'è: fallita, non si richiede.
        assert!(thumbnails.remote_done(vec![ThumbnailDone { key: jobs[0].key.clone(), error: None }]));
        assert!(!thumbnails.has_remote_work());
        assert_eq!(thumbnails.request(&effect, &dir, &db), None);
        assert!(!thumbnails.has_remote_work());
    }

    #[test]
    fn makes_a_small_png() {
        let dir = std::env::temp_dir().join(format!("oxide-thumbnails-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("big.png");
        image::RgbaImage::from_pixel(1024, 512, image::Rgba([200, 10, 10, 255])).save(&source).unwrap();
        let out = dir.join("cache/thumb.png");
        make(&source, &out).unwrap();
        let thumb = image::open(&out).unwrap();
        assert_eq!((thumb.width(), thumb.height()), (SIZE, SIZE / 2));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
