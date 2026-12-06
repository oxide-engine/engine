//! L'animazione delle miniature degli effetti, sotto il mouse.
//!
//! Il riquadro di un asset dice quando il mouse ci entra e ne esce
//! ([`set_hovered`]); chi disegna la miniatura chiede il fotogramma di adesso
//! ([`frame`]). I fotogrammi (PNG del gioco, vedi `crate::thumbnails`) si
//! decodificano una volta sola, su un thread a parte, e restano in memoria
//! per le ultime animazioni viste. Finché il mouse è sopra si ridisegna a ogni
//! frame; fuori, non costa nulla.

use crate::project::ProjectState;
use gpui::{App, RenderImage, Window};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

/// Animazioni tenute in memoria (1,5 MB l'una).
const KEEP: usize = 12;

struct Hover {
    path: String,
    since: Instant,
}

#[derive(Default)]
struct Animations {
    /// Per primo fotogramma.
    loaded: HashMap<PathBuf, Vec<Arc<RenderImage>>>,
    loading: HashSet<PathBuf>,
    order: VecDeque<PathBuf>,
    /// Immagini uscite dalla memoria, da togliere dalla GPU al prossimo disegno.
    stale: Vec<Arc<RenderImage>>,
}

thread_local! {
    static HOVER: RefCell<Option<Hover>> = const { RefCell::new(None) };
    static ANIMATIONS: RefCell<Animations> = RefCell::new(Animations::default());
}

/// Il mouse entra (o esce) dal riquadro dell'asset `path`.
pub fn set_hovered(path: &str, hovered: bool, window: &mut Window) {
    HOVER.with(|hover| {
        let mut hover = hover.borrow_mut();
        if hovered {
            if hover.as_ref().is_none_or(|current| current.path != path) {
                *hover = Some(Hover { path: path.to_owned(), since: Instant::now() });
            }
        } else if hover.as_ref().is_some_and(|current| current.path == path) {
            *hover = None;
        }
    });
    window.refresh();
}

/// Il fotogramma da mostrare adesso per l'asset `path`, se il mouse è sopra e
/// l'asset ha un'animazione pronta.
pub fn frame(path: &str, window: &mut Window, cx: &mut App) -> Option<Arc<RenderImage>> {
    ANIMATIONS.with(|animations| {
        for image in animations.borrow_mut().stale.drain(..) {
            let _ = window.drop_image(image);
        }
    });
    let since = HOVER.with(|hover| hover.borrow().as_ref().filter(|hover| hover.path == path).map(|hover| hover.since))?;
    let files = ProjectState::global(cx).update(cx, |state, _| state.thumbnail_frames(path))?;
    let first = files.first()?.clone();
    let frames = ANIMATIONS.with(|animations| animations.borrow().loaded.get(&first).cloned());
    let Some(frames) = frames else {
        load(first, files, cx);
        return None;
    };
    window.request_animation_frame();
    let index = (since.elapsed().as_secs_f32() * crate::thumbnails::EFFECT_FPS) as usize % frames.len().max(1);
    frames.get(index).cloned()
}

/// Decodifica i fotogrammi su un thread a parte.
fn load(first: PathBuf, files: Vec<PathBuf>, cx: &mut App) {
    let started = ANIMATIONS.with(|animations| animations.borrow_mut().loading.insert(first.clone()));
    if !started {
        return;
    }
    cx.spawn(async move |cx| {
        let frames = cx.background_executor().spawn(async move { files.iter().map(|file| decode(file)).collect::<Option<Vec<_>>>() }).await;
        ANIMATIONS.with(|animations| {
            let mut animations = animations.borrow_mut();
            animations.loading.remove(&first);
            // Un file illeggibile: l'animazione resta ferma (si riprova al prossimo passaggio).
            let Some(frames) = frames else { return };
            animations.loaded.insert(first.clone(), frames);
            animations.order.push_back(first);
            while animations.order.len() > KEEP {
                let Some(old) = animations.order.pop_front() else { break };
                if let Some(images) = animations.loaded.remove(&old) {
                    animations.stale.extend(images);
                }
            }
        });
        let _ = cx.update(|cx| cx.refresh_windows());
    })
    .detach();
}

/// Un PNG → immagine di GPUI (BGRA).
fn decode(file: &std::path::Path) -> Option<Arc<RenderImage>> {
    let mut rgba = image::open(file).ok()?.to_rgba8();
    for pixel in rgba.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(rgba)])))
}
