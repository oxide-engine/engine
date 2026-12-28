//! The Materia Editor in a web page (`materia.oxideengine.com`): the same view as the
//! desktop editor, with the page as its host. The files are in memory, the preview is
//! drawn by the other program of the page (`oxide_materia_preview`).
//!
//! The page calls [`start`]; `web-materia/README.md` has the contract.

#![cfg(target_arch = "wasm32")]

mod assets;
mod host;

use gpui::{AppContext as _, Context, Entity, IntoElement, KeyBinding, ParentElement as _, Render, Styled as _, Window, WindowOptions, div};
use gpui_component::{Root, Theme, ThemeMode};
use oxide_materia::document::Document;
use oxide_materia::{MaterialEditor, actions, files, ui};
use oxide_material::MaterialGraph;
use serde::Deserialize;
use std::path::Path;
use wasm_bindgen::prelude::*;

/// What the page says when it opens a material.
#[derive(Deserialize)]
struct Options {
    /// The name of the file, `rust.oxmat`: what Download saves.
    name: String,
    /// The text of the `.oxmat`.
    material: String,
    /// The other files a graph can use: textures and material functions.
    #[serde(default)]
    content: Vec<ContentFile>,
    /// Where the textures are.
    base: String,
    /// The mesh of the preview: `sphere`, `cube`, `plane`, `cylinder`.
    #[serde(default)]
    mesh: String,
    /// The canvas the preview program draws on, out of sight.
    #[serde(rename = "previewCanvas")]
    preview_canvas: String,
}

/// A file of the example Content.
#[derive(Deserialize, Clone)]
pub(crate) struct ContentFile {
    /// Its path, as the graphs write it.
    pub path: String,
    /// The text of a `.oxmatfn`; the textures have none.
    #[serde(default)]
    pub text: Option<String>,
}

/// Opens the editor on the whole page. `options` is an object with what [`Options`] says,
/// `preview`, the module of the preview program already loaded, and `onReady()`, called
/// when the editor is there.
#[wasm_bindgen]
pub fn start(options: JsValue) -> Result<(), JsValue> {
    let preview = js_sys::Reflect::get(&options, &"preview".into())?;
    let of_preview = |name: &str| js_sys::Reflect::get(&preview, &name.into())?.dyn_into::<js_sys::Function>();
    let (serve, ask) = (of_preview("serve")?, of_preview("ask")?);
    let on_ready = js_sys::Reflect::get(&options, &"onReady".into())?.dyn_into::<js_sys::Function>().ok();
    let text = js_sys::JSON::stringify(&options)?;
    let options: Options = serde_json::from_str(&String::from(text)).map_err(|error| JsValue::from_str(&error.to_string()))?;
    let graph = MaterialGraph::from_ron(&options.material).map_err(|error| JsValue::from_str(&error.to_string()))?;
    for file in &options.content {
        let _ = files::write(Path::new(&file.path), file.text.as_deref().unwrap_or_default());
    }
    let _ = files::write(Path::new(&options.name), &options.material);
    serve.call2(&JsValue::NULL, &JsValue::from_str(&options.preview_canvas), &JsValue::from_str(&options.base))?;
    gpui_platform::web_init();
    host::listen_to_keys();
    gpui_platform::single_threaded_web().with_assets(assets::Icons).run(move |cx| {
        cx.text_system().add_fonts(assets::fonts()).expect("the fonts are part of the program");
        gpui_component::init(cx);
        Theme::change(ThemeMode::Dark, None, cx);
        let theme = Theme::global_mut(cx);
        theme.font_family = assets::FONT.into();
        theme.mono_font_family = ui::MONO_FONT.into();
        bind_keys(cx);
        oxide_materia::host::set(host::PageHost::new(ask, options.content), cx);
        let document = Document::from_graph(&options.name, options.name.clone().into(), Path::new(""), graph);
        cx.open_window(WindowOptions::default(), |window, cx| {
            let editor = cx.new(|cx| {
                let mut editor = MaterialEditor::new(document, cx);
                if let Some((mesh, _)) = oxide_materia::preview::MESHES.iter().find(|(mesh, _)| *mesh == options.mesh) {
                    editor.preview.set_mesh(mesh);
                }
                editor
            });
            let page = cx.new(|_| Page { editor });
            cx.new(|cx| Root::new(page, window, cx))
        })
        .expect("a page has one window");
        if let Some(on_ready) = on_ready {
            let _ = on_ready.call0(&JsValue::NULL);
        }
    });
    Ok(())
}

/// The editor is out of the visible part of the page: the browser already draws nothing
/// of a frame nobody sees, and the preview is asked for only by what is drawn.
#[wasm_bindgen]
pub fn pause() {}

#[wasm_bindgen]
pub fn resume() {}

/// The shortcuts of the desktop editor, those of the graph.
fn bind_keys(cx: &mut gpui::App) {
    let graph = Some("MaterialGraph");
    // In a text field these keys write, or edit the text.
    let keys = Some("MaterialGraph && !Input");
    cx.bind_keys([
        KeyBinding::new("ctrl-s", actions::SaveScene, graph),
        KeyBinding::new("ctrl-z", actions::Undo, keys),
        KeyBinding::new("ctrl-y", actions::Redo, keys),
        KeyBinding::new("ctrl-shift-z", actions::Redo, keys),
        KeyBinding::new("ctrl-c", actions::Copy, keys),
        KeyBinding::new("ctrl-v", actions::Paste, keys),
        KeyBinding::new("ctrl-d", actions::Duplicate, keys),
        KeyBinding::new("delete", actions::Delete, keys),
        KeyBinding::new("ctrl-a", actions::SelectAll, keys),
        KeyBinding::new("tab", actions::GraphAddNode, keys),
        KeyBinding::new("f", actions::GraphFrame, keys),
        KeyBinding::new("c", actions::GraphComment, keys),
        KeyBinding::new("shift-p", actions::GraphNodePreview, keys),
    ]);
}

/// The whole page is the editor.
struct Page {
    editor: Entity<MaterialEditor>,
}

impl Render for Page {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .font_family(assets::FONT)
            .bg(gpui::rgb(ui::PANEL_BG))
            .text_color(gpui::rgb(ui::TEXT))
            .child(self.editor.clone())
    }
}
