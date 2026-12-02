//! Miniature del Content Browser.
//!
//! Le texture (PNG, JPEG, HDR) diventano PNG da 128 px in
//! `.oxide/thumbnails/<hash>.png`, generate da un piccolo pool di thread di
//! lavoro. Il nome è l'hash del contenuto della sorgente: una sorgente
//! modificata ha una miniatura nuova, e quella vecchia non viene mai letta
//! per sbaglio dalla cache delle immagini di GPUI. Gli altri tipi (glTF,
//! buffer) hanno un'icona per tipo disegnata dal pannello: niente da generare.

use oxide_project::{AssetKind, AssetRecord};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

/// Lato massimo delle miniature, in pixel.
pub const SIZE: u32 = 128;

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
    /// Miniature generate in questa sessione (le altre erano in cache).
    pub generated: usize,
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
                eprintln!("impossibile avviare il thread delle miniature: {err}");
            }
        }
        Self {
            dir: None,
            ready: HashMap::new(),
            pending: HashSet::new(),
            failed: HashSet::new(),
            jobs,
            done,
            generated: 0,
        }
    }

    /// Cambia progetto: la cache è per progetto.
    pub fn set_dir(&mut self, dir: PathBuf) {
        self.dir = Some(dir);
        self.ready.clear();
        self.pending.clear();
        self.failed.clear();
    }

    /// `true` se il tipo ha una miniatura vera (non un'icona).
    pub fn supports(kind: AssetKind) -> bool {
        matches!(kind, AssetKind::Texture | AssetKind::HdrTexture)
    }

    /// La miniatura se è pronta; altrimenti la mette in coda e restituisce `None`.
    pub fn request(&mut self, record: &AssetRecord, content: &Path) -> Option<PathBuf> {
        if !Self::supports(record.kind) {
            return None;
        }
        let key = record.hash.get(..32).unwrap_or(&record.hash).to_owned();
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
        let _ = self.jobs.send(Job { key, source: content.join(&record.path), out });
        None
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
                    eprintln!("miniatura non generata: {err}");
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

    #[test]
    fn makes_a_small_png() {
        let dir = std::env::temp_dir().join(format!("oxide-thumbnails-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("big.png");
        image::RgbaImage::from_pixel(512, 256, image::Rgba([200, 10, 10, 255])).save(&source).unwrap();
        let out = dir.join("cache/thumb.png");
        make(&source, &out).unwrap();
        let thumb = image::open(&out).unwrap();
        assert_eq!((thumb.width(), thumb.height()), (128, 64));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
