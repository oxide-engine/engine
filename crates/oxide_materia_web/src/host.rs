//! The page as the host of the Materia Editor.

use crate::ContentFile;
use gpui::{AnyElement, App, IntoElement as _, SharedString, Task, Window};
use gpui_component::button::Button;
use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_component::{Sizable as _, WindowExt as _};
use oxide_materia::document::Document;
use oxide_materia::host::{Host, PickAsset};
use oxide_materia::i18n::tr;
use oxide_materia::{file_name, files};
use oxide_material::MaterialGraph;
use oxide_project::AssetKind;
use oxide_protocol::material::{PreviewParams, PreviewReply};
use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::path::Path;
use wasm_bindgen::prelude::*;

/// The recent colours kept.
const COLORS: usize = 12;

pub struct PageHost {
    /// `ask` of the preview program.
    ask: js_sys::Function,
    content: Vec<ContentFile>,
    node_previews: Cell<bool>,
    colors: RefCell<Vec<[f32; 4]>>,
}

impl PageHost {
    pub fn new(ask: js_sys::Function, content: Vec<ContentFile>) -> Self {
        Self { ask, content, node_previews: Cell::new(true), colors: RefCell::default() }
    }
}

impl Host for PageHost {
    /// The file goes to the downloads of the reader: a page has nowhere else to put it.
    fn save(&self, document: &mut Document, _: &mut App) -> Result<(), String> {
        document.save().map_err(|error| error.to_string())?;
        download(file_name(&document.path), &document.graph.to_ron()).map_err(|_| tr("The browser refused the download").to_string())
    }

    fn save_label(&self, _: bool) -> SharedString {
        tr("Download")
    }

    fn functions(&self, _: &App) -> Vec<(String, String)> {
        self.content
            .iter()
            .filter(|file| kind_of(&file.path) == Some(AssetKind::MaterialFunction))
            .map(|file| {
                let graph = files::read(Path::new(&file.path)).ok().and_then(|text| MaterialGraph::from_ron(&text).ok());
                (file.path.clone(), graph.map(|graph| graph.description).unwrap_or_default())
            })
            .collect()
    }

    fn asset_field(&self, id: SharedString, current: &str, kinds: Vec<AssetKind>, pick: PickAsset, _: &mut App) -> AnyElement {
        let label = if current.is_empty() { tr("None").to_string() } else { file_name(current).to_owned() };
        let files: Vec<String> = self.content.iter().map(|file| file.path.clone()).filter(|path| kind_of(path).is_some_and(|kind| kinds.contains(&kind))).collect();
        let current = current.to_owned();
        Button::new(id)
            .label(SharedString::from(format!("{label} ▾")))
            .xsmall()
            .dropdown_menu(move |mut menu, _, _| {
                for path in std::iter::once(String::new()).chain(files.iter().cloned()) {
                    let pick = pick.clone();
                    let label = if path.is_empty() { tr("None") } else { SharedString::from(file_name(&path).to_owned()) };
                    let checked = path == current;
                    menu = menu.item(PopupMenuItem::new(label).checked(checked).on_click(move |_, window: &mut Window, cx: &mut App| pick(path.clone(), window, cx)));
                }
                menu.scrollable(true)
            })
            .into_any_element()
    }

    fn preview(&self, params: PreviewParams, cx: &App) -> Option<Task<anyhow::Result<PreviewReply>>> {
        let ask = self.ask.clone();
        Some(cx.foreground_executor().spawn(async move {
            let request = serde_json::to_string(&params)?;
            let promise = ask.call1(&JsValue::NULL, &JsValue::from_str(&request)).map_err(problem)?;
            let reply = wasm_bindgen_futures::JsFuture::from(js_sys::Promise::resolve(&promise)).await.map_err(problem)?;
            Ok(serde_json::from_str(&reply.as_string().unwrap_or_default())?)
        }))
    }

    fn node_previews(&self, _: &App) -> bool {
        self.node_previews.get()
    }

    fn set_node_previews(&self, on: bool, _: &mut App) {
        self.node_previews.set(on);
    }

    fn recent_colors(&self, _: &App) -> Vec<[f32; 4]> {
        self.colors.borrow().clone()
    }

    fn remember_color(&self, color: [f32; 4], replacing: Option<[f32; 4]>, _: &mut App) {
        let mut colors = self.colors.borrow_mut();
        colors.retain(|old| *old != color && Some(*old) != replacing);
        colors.insert(0, color);
        colors.truncate(COLORS);
    }

    fn shortcut(&self, command: &str, _: &App) -> Option<String> {
        let key = match command {
            "file.save_scene" => "Ctrl+S",
            "graph.node_preview" => "Shift+P",
            _ => return None,
        };
        Some(key.to_owned())
    }

    fn key_down(&self, key: char) -> bool {
        HELD.with_borrow(|held| held.contains(&key))
    }

    fn warn(&self, text: String, cx: &mut App) {
        if let Some(window) = cx.active_window() {
            let _ = window.update(cx, |_, window, cx| window.push_notification(text, cx));
        }
    }
}

/// The kind of a file of the example Content, from its extension.
fn kind_of(path: &str) -> Option<AssetKind> {
    match path.rsplit('.').next()? {
        "png" | "jpg" | "jpeg" | "webp" | "ktx2" => Some(AssetKind::Texture),
        "hdr" => Some(AssetKind::HdrTexture),
        "oxmatfn" => Some(AssetKind::MaterialFunction),
        _ => None,
    }
}

fn problem(error: JsValue) -> anyhow::Error {
    anyhow::anyhow!("{}", error.as_string().unwrap_or_else(|| format!("{error:?}")))
}

fn download(name: &str, text: &str) -> Result<(), JsValue> {
    let document = web_sys::window().and_then(|window| window.document()).ok_or(JsValue::NULL)?;
    let blob = web_sys::Blob::new_with_str_sequence(&js_sys::Array::of1(&JsValue::from_str(text)))?;
    let url = web_sys::Url::create_object_url_with_blob(&blob)?;
    let link: web_sys::HtmlAnchorElement = document.create_element("a")?.unchecked_into();
    link.set_href(&url);
    link.set_download(name);
    link.click();
    web_sys::Url::revoke_object_url(&url)
}

thread_local! {
    /// The letters and digits held down (the placement keys).
    static HELD: RefCell<BTreeSet<char>> = const { RefCell::new(BTreeSet::new()) };
}

/// Follows the keys that are held: GPUI tells only when they are pressed.
pub fn listen_to_keys() {
    let Some(window) = web_sys::window() else { return };
    let key_of = |event: &web_sys::KeyboardEvent| {
        let code = event.code();
        code.strip_prefix("Key").or_else(|| code.strip_prefix("Digit")).and_then(|key| key.chars().next())
    };
    let down = Closure::<dyn FnMut(web_sys::KeyboardEvent)>::new(move |event: web_sys::KeyboardEvent| {
        if let Some(key) = key_of(&event).filter(|_| !event.ctrl_key() && !event.alt_key() && !event.meta_key()) {
            HELD.with_borrow_mut(|held| held.insert(key));
        }
    });
    let up = Closure::<dyn FnMut(web_sys::KeyboardEvent)>::new(move |event: web_sys::KeyboardEvent| {
        if let Some(key) = key_of(&event) {
            HELD.with_borrow_mut(|held| held.remove(&key));
        }
    });
    // A key released on another page is never heard.
    let away = Closure::<dyn FnMut()>::new(|| HELD.with_borrow_mut(BTreeSet::clear));
    let _ = window.add_event_listener_with_callback_and_bool("keydown", down.as_ref().unchecked_ref(), true);
    let _ = window.add_event_listener_with_callback_and_bool("keyup", up.as_ref().unchecked_ref(), true);
    let _ = window.add_event_listener_with_callback("blur", away.as_ref().unchecked_ref());
    // They live as long as the page.
    down.forget();
    up.forget();
    away.forget();
}
