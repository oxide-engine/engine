//! The animation of the effect thumbnails, under the mouse.
//!
//! The box of an asset says when the mouse enters and leaves it
//! ([`set_hovered`]); whoever draws the thumbnail asks for the current frame
//! ([`frame`]). The frames (PNG from the game, see `crate::thumbnails`) are
//! decoded only once, on a separate thread, and stay in memory
//! for the last animations seen. While the mouse is over it redraws at every
//! frame; outside, it costs nothing.

use crate::project::ProjectState;
use gpui::{App, RenderImage, Window};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

/// Animations kept in memory (1.5 MB each).
const KEEP: usize = 12;

struct Hover {
    path: String,
    since: Instant,
}

#[derive(Default)]
struct Animations {
    /// As first frame.
    loaded: HashMap<PathBuf, Vec<Arc<RenderImage>>>,
    loading: HashSet<PathBuf>,
    order: VecDeque<PathBuf>,
    /// Images evicted from memory, to remove from the GPU at the next draw.
    stale: Vec<Arc<RenderImage>>,
}

thread_local! {
    static HOVER: RefCell<Option<Hover>> = const { RefCell::new(None) };
    static ANIMATIONS: RefCell<Animations> = RefCell::new(Animations::default());
}

/// The mouse enters (or leaves) the box of the asset `path`.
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

/// The frame to show now for the asset `path`, if the mouse is over it and
/// the asset has a ready animation.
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

/// Decodes the frames on a separate thread.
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
            // An unreadable file: the animation stays still (it is retried at the next pass).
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

/// A PNG → GPUI image (BGRA).
fn decode(file: &std::path::Path) -> Option<Arc<RenderImage>> {
    let mut rgba = image::open(file).ok()?.to_rgba8();
    for pixel in rgba.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(rgba)])))
}
