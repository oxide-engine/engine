//! The Import dialog: files from outside (a drop from Explorer, the Import
//! button) choose their import settings before they are copied in.
//!
//! - One file: its settings (pivot, size, axes, what comes in, normals,
//!   collision, one model per object, virtual geometry; role and size of a
//!   texture) and Import.
//! - Several files: Import with Defaults, or Advanced, which opens a table
//!   with one row per file and one column per setting, plus a row that
//!   sets a column for every file it fits.
//!
//! `content.import` does the same from the CLI, and `content.import_dialog`
//! drives an open dialog.

use crate::i18n::{tr, trf};
use crate::import_files::{ImportItem, ItemSettings};
use crate::model_options::{self, Apply, ModelChange, mode_label, mode_of};
use crate::panels::content_browser::{kind_color, kind_icon_name};
use crate::workspace::titlebar;
use crate::{icons, ui};
use gpui::{
    App, AppContext as _, Bounds, ClickEvent, Context, Entity, Global, IntoElement, Render, ScrollHandle, SharedString, TitlebarOptions, Window,
    WindowBounds, WindowHandle, WindowOptions, div, prelude::*, px, rgb, size,
};
use gpui_component::button::Button;
use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::{Root, Sizable as _};
use oxide_project::{AssetKind, CollisionMode, Pivot, TextureRole};
use std::rc::Rc;

/// What the dialog shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// One file and its settings.
    Single,
    /// Several files: defaults or the table.
    Bulk,
    /// One row per file, one column per setting.
    Table,
}

impl Mode {
    pub fn key(self) -> &'static str {
        match self {
            Mode::Single => "single",
            Mode::Bulk => "bulk",
            Mode::Table => "table",
        }
    }
}

const SIZES: [u32; 5] = [256, 512, 1024, 2048, 4096];
const VIRTUAL_TEXTURE: [(&str, Option<bool>); 3] = [("Auto", None), ("On", Some(true)), ("Off", Some(false))];
const PIVOTS: [(Pivot, &str); 3] = [(Pivot::File, "As in the File"), (Pivot::Center, "Center"), (Pivot::BottomCenter, "Bottom Center")];

/// The open dialog, for `content.import_dialog`.
struct OpenImport(WindowHandle<Root>, Entity<ImportView>);
impl Global for OpenImport {}

/// Opens the dialog for these files, to be copied into `folder`.
pub fn open(items: Vec<ImportItem>, folder: String, cx: &mut App) {
    let mode = if items.len() == 1 { Mode::Single } else { Mode::Bulk };
    open_mode(items, folder, mode, cx);
}

fn open_mode(items: Vec<ImportItem>, folder: String, mode: Mode, cx: &mut App) {
    let (width, height) = match mode {
        // A model has many settings, a texture three.
        Mode::Single if items.first().is_some_and(|item| item.kind() == Some(AssetKind::Gltf)) => (640., 720.),
        Mode::Single => (560., 480.),
        Mode::Bulk => (520., 300.),
        Mode::Table => (1570., 620.),
    };
    let title = title(&items, mode);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(width), px(height)), cx))),
        titlebar: Some(TitlebarOptions { title: Some(title), appears_transparent: true, ..Default::default() }),
        ..Default::default()
    };
    let mut view = None;
    let opened = cx.open_window(options, |window, cx| {
        let content = cx.new(|_| ImportView { items, folder, mode, scroll: ScrollHandle::new() });
        view = Some(content.clone());
        cx.new(|cx| Root::new(content, window, cx))
    });
    match (opened, view) {
        (Ok(handle), Some(view)) => cx.set_global(OpenImport(handle, view)),
        (opened, _) => crate::asset_actions::report(opened.map(|_| ()), tr("Cannot open the window"), cx),
    }
}

fn title(items: &[ImportItem], mode: Mode) -> SharedString {
    match (mode, items.first()) {
        (Mode::Single, Some(item)) => trf("Import {file}", &[("file", &item.file_name())]).into(),
        (Mode::Table, _) => tr("Advanced Import"),
        _ => trf("Import {count} Files", &[("count", &items.len())]).into(),
    }
}

/// The window of the open dialog, for `editor.screenshot window=import_dialog`.
pub fn hwnd(cx: &mut App) -> Option<isize> {
    let handle = cx.try_global::<OpenImport>()?.0;
    handle.update(cx, |_, window, _| crate::win32::hwnd_of(window)).ok().flatten()
}

/// The open dialog in JSON, or `null`: for the control API.
pub fn state(cx: &mut App) -> serde_json::Value {
    let Some((handle, view)) = cx.try_global::<OpenImport>().map(|open| (open.0, open.1.clone())) else { return serde_json::Value::Null };
    if handle.is_active(cx).is_none() {
        return serde_json::Value::Null;
    }
    let view = view.read(cx);
    serde_json::json!({
        "mode": view.mode.key(),
        "folder": view.folder,
        "files": view.items.iter().map(|item| serde_json::json!({
            "source": item.source.to_string_lossy(),
            "kind": item.kind().map(crate::project::kind_label),
            "split": item.settings.split,
            "gltf": item.settings.gltf,
            "texture": item.settings.texture,
        })).collect::<Vec<_>>(),
    })
}

/// `content.import_dialog`: `action` is `import`, `advanced` or `cancel`,
/// and `settings` (the keys of `content.import`) change every file they fit.
pub fn control(action: Option<&str>, settings: Option<&ItemChange>, cx: &mut App) -> anyhow::Result<serde_json::Value> {
    let open = cx.try_global::<OpenImport>().map(|open| (open.0, open.1.clone())).filter(|(handle, _)| handle.update(cx, |_, _, _| ()).is_ok());
    let Some((handle, view)) = open else { anyhow::bail!("no Import dialog is open: content.import with dialog=true opens one") };
    if let Some(change) = settings {
        view.update(cx, |view, cx| {
            for index in 0..view.items.len() {
                change.apply(&mut view.items[index]);
            }
            cx.notify();
        });
    }
    match action {
        None => {}
        Some("import") => {
            handle.update(cx, |_, window, cx| view.update(cx, |view, cx| view.import(window, cx)))?;
        }
        Some("advanced") => {
            // Opened here rather than deferred, so the answer is the table.
            let (items, folder) = view.update(cx, |view, _| (std::mem::take(&mut view.items), view.folder.clone()));
            handle.update(cx, |_, window, _| window.remove_window())?;
            open_mode(items, folder, Mode::Table, cx);
        }
        Some("cancel") => {
            handle.update(cx, |_, window, _| window.remove_window())?;
        }
        Some(other) => anyhow::bail!("unknown action {other:?}: import, advanced, cancel"),
    }
    Ok(state(cx))
}

/// A change of settings from the control API; each part applies where it fits.
#[derive(Clone, Debug, Default)]
pub struct ItemChange {
    pub model: ModelChange,
    pub split: Option<bool>,
    pub pivot: Option<Pivot>,
    pub virtual_geometry: Option<bool>,
    pub alpha_blend_as_mask: Option<bool>,
    pub ignore_vertex_colors: Option<bool>,
    pub role: Option<Option<TextureRole>>,
    pub max_size: Option<Option<u32>>,
    pub virtual_texture: Option<Option<bool>>,
}

impl ItemChange {
    /// Reads the keys of `content.import` from a JSON object.
    pub fn from_json(value: &serde_json::Value) -> anyhow::Result<Self> {
        use anyhow::Context as _;
        let flag = |key: &str| -> anyhow::Result<Option<bool>> {
            match value.get(key) {
                None | Some(serde_json::Value::Null) => Ok(None),
                Some(flag) => flag.as_bool().map(Some).with_context(|| format!("{key} must be true or false")),
            }
        };
        let pivot = match value.get("pivot").and_then(serde_json::Value::as_str) {
            None => None,
            Some(key) => Some(Pivot::from_key(key).with_context(|| format!("unknown pivot {key:?}: file, center, bottom_center"))?),
        };
        let role = match value.get("role") {
            None => None,
            Some(serde_json::Value::Null) => Some(None),
            Some(serde_json::Value::String(key)) if key == "auto" => Some(None),
            Some(serde_json::Value::String(key)) => {
                Some(Some(TextureRole::from_key(key).with_context(|| format!("unknown role {key:?}: auto, color, color_alpha, normal, linear"))?))
            }
            Some(_) => anyhow::bail!("role must be a string"),
        };
        let max_size = match value.get("max_size") {
            None => None,
            Some(serde_json::Value::Null) => Some(None),
            Some(size) => Some(Some(size.as_u64().and_then(|size| u32::try_from(size).ok()).context("max_size: a number of pixels or null")?)),
        };
        Ok(Self {
            model: ModelChange::from_json(value)?,
            split: flag("split")?,
            pivot,
            virtual_geometry: flag("virtual_geometry")?,
            alpha_blend_as_mask: flag("alpha_blend_as_mask")?,
            ignore_vertex_colors: flag("ignore_vertex_colors")?,
            role,
            max_size,
            virtual_texture: match value.get("virtual_texture") {
                None => None,
                Some(serde_json::Value::Null) => Some(None),
                Some(on) => Some(Some(on.as_bool().context("virtual_texture: true, false or null")?)),
            },
        })
    }

    /// Applies the parts that fit the kind of `item`.
    pub fn apply(&self, item: &mut ImportItem) {
        let (kind, can_split) = (item.kind(), item.can_split());
        let settings = &mut item.settings;
        match kind {
            Some(AssetKind::Gltf) => {
                self.model.apply(&mut settings.gltf);
                if let Some(split) = self.split.filter(|_| can_split) {
                    settings.split = split;
                }
                if let Some(pivot) = self.pivot {
                    settings.gltf.pivot = (pivot != Pivot::File).then_some(pivot);
                }
                if let Some(on) = self.virtual_geometry {
                    set_virtual_geometry(settings, on);
                }
                if let Some(on) = self.alpha_blend_as_mask {
                    settings.gltf.alpha_blend_as_mask = on.then_some(true);
                }
                if let Some(on) = self.ignore_vertex_colors {
                    settings.gltf.ignore_vertex_colors = on.then_some(true);
                }
            }
            Some(AssetKind::Texture) => {
                if let Some(role) = self.role {
                    settings.texture.role = role;
                }
                if let Some(size) = self.max_size {
                    settings.texture.max_size = size;
                }
                if let Some(on) = self.virtual_texture {
                    settings.texture.virtual_texture = on;
                }
            }
            _ => {}
        }
    }
}

/// Virtual geometry on or off; off also clears the foliage switches, which only work with it.
fn set_virtual_geometry(settings: &mut ItemSettings, on: bool) {
    settings.gltf.virtual_geometry = on.then_some(true);
    if !on {
        settings.gltf.alpha_blend_as_mask = None;
        settings.gltf.ignore_vertex_colors = None;
    }
}

/// The foliage switches: both at once in the table.
fn foliage(settings: &ItemSettings) -> bool {
    settings.gltf.alpha_blend_as_mask == Some(true) && settings.gltf.ignore_vertex_colors == Some(true)
}

fn set_foliage(settings: &mut ItemSettings, on: bool) {
    settings.gltf.alpha_blend_as_mask = on.then_some(true);
    settings.gltf.ignore_vertex_colors = on.then_some(true);
}

fn role_label(role: Option<TextureRole>) -> SharedString {
    match role {
        None => tr("Auto"),
        Some(role) => tr(role.label()),
    }
}

fn size_label(size: Option<u32>) -> SharedString {
    match size {
        None => tr("Project"),
        Some(size) => size.to_string().into(),
    }
}

fn virtual_texture_label(value: Option<bool>) -> SharedString {
    tr(VIRTUAL_TEXTURE.iter().find(|(_, choice)| *choice == value).map_or("Auto", |(label, _)| label))
}

fn pivot_label(pivot: Option<Pivot>) -> SharedString {
    let pivot = pivot.unwrap_or_default();
    tr(PIVOTS.iter().find(|(value, _)| *value == pivot).map_or("As in the File", |(_, label)| label))
}

/// What a file from outside becomes, in words: an FBX or a GLB is a model.
fn kind_text(kind: Option<AssetKind>) -> SharedString {
    match kind {
        None => tr("Folder"),
        Some(AssetKind::Gltf) => tr("Model"),
        Some(kind) => tr(crate::project::kind_label(kind)),
    }
}

fn folder_label(folder: &str) -> SharedString {
    if folder.is_empty() { tr("Content") } else { format!("{} › {}", tr("Content"), folder.replace('/', " › ")).into() }
}

/// Which files a change touches: one, or all (the first row of the table).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Target {
    One(usize),
    All,
}

struct ImportView {
    items: Vec<ImportItem>,
    folder: String,
    mode: Mode,
    scroll: ScrollHandle,
}

impl ImportView {
    fn import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let items = std::mem::take(&mut self.items);
        let folder = self.folder.clone();
        window.remove_window();
        cx.defer(move |cx| {
            let _ = crate::import_files::import_items(items, folder, cx);
        });
    }

    fn advanced(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let items = std::mem::take(&mut self.items);
        let folder = self.folder.clone();
        window.remove_window();
        cx.defer(move |cx| open_mode(items, folder, Mode::Table, cx));
    }

    /// Changes the settings of the target files that fit `kind`.
    fn change(&mut self, target: Target, kind: AssetKind, change: impl Fn(&mut ImportItem), cx: &mut Context<Self>) {
        for (index, item) in self.items.iter_mut().enumerate() {
            if (target == Target::All || target == Target::One(index)) && item.kind() == Some(kind) {
                change(item);
            }
        }
        cx.notify();
    }

    fn pivot_choices() -> Vec<(SharedString, Pivot)> {
        PIVOTS.iter().map(|(value, label)| (tr(label), *value)).collect()
    }

    fn role_choices() -> Vec<(SharedString, Option<TextureRole>)> {
        std::iter::once(None).chain(TextureRole::ALL.into_iter().map(Some)).map(|role| (role_label(role), role)).collect()
    }

    fn size_choices() -> Vec<(SharedString, Option<u32>)> {
        std::iter::once(None).chain(SIZES.into_iter().map(Some)).map(|size| (size_label(size), size)).collect()
    }

    // ---------------------------------------------------------------- one file

    fn single(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let Some(item) = self.items.first() else { return div().into_any_element() };
        let settings = item.settings.clone();
        let row = |label: &'static str, control: gpui::AnyElement| crate::panels::import_settings::row(tr(label), control);
        let mut body = div().flex().flex_col();
        match item.kind() {
            Some(AssetKind::Gltf) => {
                let mut pivots = div().flex().flex_wrap().gap_1();
                for (value, label) in PIVOTS {
                    pivots = pivots.child(
                        ui::tool_button(
                            SharedString::from(format!("import-pivot-{}", value.key())),
                            tr(label),
                            settings.gltf.pivot.unwrap_or_default() == value,
                            cx.listener(move |view, _: &ClickEvent, _, cx| {
                                view.change(Target::One(0), AssetKind::Gltf, |item| item.settings.gltf.pivot = (value != Pivot::File).then_some(value), cx)
                            }),
                        )
                        .tooltip(ui::tooltip(match value {
                            Pivot::File => tr("The origin stays where the file has it"),
                            Pivot::Center => tr("The origin goes to the centre of the model"),
                            Pivot::BottomCenter => tr("The origin goes to the centre of the bottom: the model stands on it"),
                        })),
                    );
                }
                body = body.child(crate::panels::import_settings::section(tr("Model"))).child(row("Pivot", pivots.into_any_element()));
                if item.can_split() {
                    let split = settings.split;
                    body = body.child(row(
                        "Objects",
                        ui::tool_button(
                            "import-split",
                            tr("Split into Objects"),
                            split,
                            cx.listener(move |view, _: &ClickEvent, _, cx| view.change(Target::One(0), AssetKind::Gltf, |item| item.settings.split = !split, cx)),
                        )
                        .tooltip(ui::tooltip(tr("One model per object of this file, in a folder named after it")))
                        .into_any_element(),
                    ));
                }
                let vg = settings.gltf.virtual_geometry == Some(true);
                body = body.child(row(
                    "Virtual geometry",
                    ui::facet_switch(
                        "import-virtual-geometry",
                        tr("Virtual Geometry (Facet)"),
                        vg,
                        cx.listener(move |view, _: &ClickEvent, _, cx| view.change(Target::One(0), AssetKind::Gltf, |item| set_virtual_geometry(&mut item.settings, !vg), cx)),
                    )
                    .tooltip(ui::tooltip(tr("Facet draws the model with clusters and streaming: millions of triangles, no LODs to make")))
                    .into_any_element(),
                ));
                if vg {
                    let mask = settings.gltf.alpha_blend_as_mask == Some(true);
                    let colors = settings.gltf.ignore_vertex_colors == Some(true);
                    let switches = div()
                        .flex()
                        .flex_wrap()
                        .gap_1()
                        .child(
                            ui::tool_button(
                                "import-alpha-mask",
                                tr("Transparent as Cutout"),
                                mask,
                                cx.listener(move |view, _: &ClickEvent, _, cx| {
                                    view.change(Target::One(0), AssetKind::Gltf, |item| item.settings.gltf.alpha_blend_as_mask = (!mask).then_some(true), cx)
                                }),
                            )
                            .tooltip(ui::tooltip(tr("Transparent materials are drawn as an alpha cutout at 0.5: Facet does not draw transparency"))),
                        )
                        .child(
                            ui::tool_button(
                                "import-ignore-colors",
                                tr("Ignore Vertex Colors"),
                                colors,
                                cx.listener(move |view, _: &ClickEvent, _, cx| {
                                    view.change(Target::One(0), AssetKind::Gltf, |item| item.settings.gltf.ignore_vertex_colors = (!colors).then_some(true), cx)
                                }),
                            )
                            .tooltip(ui::tooltip(tr("Vertex colors that hold data for another engine (wind, masks) are not used as a tint"))),
                        );
                    body = body.child(row("Foliage", switches.into_any_element()));
                }
                let this = cx.entity();
                let apply: Apply = Rc::new(move |edit, cx| {
                    this.update(cx, |view, cx| view.change(Target::One(0), AssetKind::Gltf, |item| edit(&mut item.settings.gltf), cx));
                });
                let line = |(label, control): (SharedString, gpui::AnyElement)| crate::panels::import_settings::row(label, control);
                body = body
                    .child(crate::panels::import_settings::section(tr("Geometry")))
                    .children(model_options::rows("import", &settings.gltf, &apply).into_iter().map(line))
                    .child(crate::panels::import_settings::section(tr("Collision")))
                    .children(model_options::collision_rows("import", &settings.gltf, &apply).into_iter().map(line));
            }
            Some(AssetKind::Texture) => {
                let mut roles = div().flex().flex_wrap().gap_1();
                for role in std::iter::once(None).chain(TextureRole::ALL.into_iter().map(Some)) {
                    roles = roles.child(ui::tool_button(
                        SharedString::from(format!("import-role-{}", role.map_or("auto", TextureRole::key))),
                        if role.is_none() { tr("Auto (from the name and the materials)") } else { role_label(role) },
                        settings.texture.role == role,
                        cx.listener(move |view, _: &ClickEvent, _, cx| view.change(Target::One(0), AssetKind::Texture, |item| item.settings.texture.role = role, cx)),
                    ));
                }
                let mut sizes = div().flex().flex_wrap().gap_1();
                for size in std::iter::once(None).chain(SIZES.into_iter().map(Some)) {
                    sizes = sizes.child(ui::tool_button(
                        SharedString::from(format!("import-size-{}", size.unwrap_or(0))),
                        size_label(size),
                        settings.texture.max_size == size,
                        cx.listener(move |view, _: &ClickEvent, _, cx| view.change(Target::One(0), AssetKind::Texture, |item| item.settings.texture.max_size = size, cx)),
                    ));
                }
                let mut virtual_texture = div().flex().flex_wrap().gap_1();
                for (id, value) in VIRTUAL_TEXTURE {
                    virtual_texture = virtual_texture.child(
                        ui::tool_button(
                            SharedString::from(format!("import-virtual-texture-{id}")),
                            tr(id),
                            settings.texture.virtual_texture == value,
                            cx.listener(move |view, _: &ClickEvent, _, cx| {
                                view.change(Target::One(0), AssetKind::Texture, |item| item.settings.texture.virtual_texture = value, cx)
                            }),
                        )
                        .tooltip(ui::tooltip(crate::panels::import_settings::virtual_texture_help(value))),
                    );
                }
                body = body
                    .child(crate::panels::import_settings::section(tr("Texture Compression")))
                    .child(row("Role", roles.into_any_element()))
                    .child(row("Max size", sizes.into_any_element()))
                    .child(row("Virtual Texture", virtual_texture.into_any_element()));
            }
            _ => {
                body = body.child(div().p_3().text_sm().text_color(rgb(ui::TEXT_DIM)).child(tr("No import settings: this file is copied as it is.")));
            }
        }
        body = body.child(
            div().px_3().pt_2().text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr("Everything here can be changed later in Import Settings.")),
        );
        let kind = item.kind();
        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .p_3()
                    .child(file_icon(kind, 40.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .min_w(px(0.))
                            .child(div().text_base().child(item.file_name()))
                            .child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(kind_text(kind)))
                            .child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(trf("Into {folder}", &[("folder", &folder_label(&self.folder))]))),
                    ),
            )
            .child(body)
            .into_any_element()
    }

    // ---------------------------------------------------------- several files

    fn bulk(&self) -> gpui::AnyElement {
        let count = |kind: Option<AssetKind>| self.items.iter().filter(|item| item.kind() == kind).count();
        let mut lines = Vec::new();
        for (kind, label) in [
            (Some(AssetKind::Gltf), "{count} models"),
            (Some(AssetKind::Texture), "{count} textures"),
            (None, "{count} folders"),
        ] {
            let n = count(kind);
            if n > 0 {
                lines.push(trf(label, &[("count", &n)]));
            }
        }
        let others = self.items.iter().filter(|item| !matches!(item.kind(), Some(AssetKind::Gltf | AssetKind::Texture) | None)).count();
        if others > 0 {
            lines.push(trf("{count} other files", &[("count", &others)]));
        }
        div()
            .flex()
            .flex_col()
            .gap_2()
            .p_4()
            .child(div().text_base().child(trf("Import {count} files into {folder}", &[("count", &self.items.len()), ("folder", &folder_label(&self.folder))])))
            .child(div().text_sm().text_color(rgb(ui::LABEL)).child(lines.join(" · ")))
            .child(div().pt_2().text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr(
                "With the defaults each file comes in as it is: the role of a texture comes from its name and its materials. Advanced shows a table to set pivot, collision, virtual geometry and texture settings for each file.",
            )))
            .into_any_element()
    }

    // ------------------------------------------------------------------- table

    const COLUMNS: [(&'static str, f32); 10] = [
        ("File", 0.),
        ("Type", 90.),
        ("Pivot", 150.),
        ("Collision", 150.),
        ("Objects", 150.),
        ("Virtual Geometry", 170.),
        ("Foliage", 140.),
        ("Role", 190.),
        ("Max Size", 110.),
        ("Virtual Texture", 130.),
    ];

    fn cell(width: f32, content: impl IntoElement) -> gpui::Div {
        let cell = div().flex().items_center().px_2().min_w(px(0.)).overflow_hidden();
        if width == 0. { cell.flex_1().min_w(px(240.)) } else { cell.w(px(width)).flex_none() }.child(content)
    }

    fn none() -> gpui::AnyElement {
        div().text_xs().text_color(rgb(0x555555)).child("—").into_any_element()
    }

    /// The setting cells of a row: of one file, or of the "All files" row.
    fn setting_cells(&self, target: Target, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let key = match target {
            Target::One(index) => index.to_string(),
            Target::All => "all".to_owned(),
        };
        let fits = |kind: AssetKind| match target {
            Target::One(index) => self.items[index].kind() == Some(kind),
            Target::All => self.items.iter().any(|item| item.kind() == Some(kind)),
        };
        // The value a row shows: its own, or the one all the files that fit share.
        let shared = |kind: AssetKind, get: &dyn Fn(&ImportItem) -> String| -> Option<String> {
            let mut values = self.items.iter().enumerate().filter(|(index, item)| (target == Target::All || target == Target::One(*index)) && item.kind() == Some(kind)).map(|(_, item)| get(item));
            let first = values.next()?;
            values.all(|value| value == first).then_some(first)
        };
        let mixed = tr("Mixed");
        let mut cells = Vec::new();

        // Pivot.
        cells.push(if fits(AssetKind::Gltf) {
            let label = shared(AssetKind::Gltf, &|item| pivot_label(item.settings.gltf.pivot).to_string()).map_or(mixed.clone(), SharedString::from);
            let this = cx.entity();
            Button::new(SharedString::from(format!("table-pivot-{key}")))
                .label(SharedString::from(format!("{label} ▾")))
                .small()
                .dropdown_menu(move |mut menu, _, _| {
                    for (label, pivot) in Self::pivot_choices() {
                        let this = this.clone();
                        menu = menu.item(PopupMenuItem::new(label).on_click(move |_, _, cx| {
                            this.update(cx, |view, cx| view.change(target, AssetKind::Gltf, |item| item.settings.gltf.pivot = (pivot != Pivot::File).then_some(pivot), cx))
                        }));
                    }
                    menu
                })
                .into_any_element()
        } else {
            Self::none()
        });

        // Collision.
        cells.push(if fits(AssetKind::Gltf) {
            let label = shared(AssetKind::Gltf, &|item| mode_label(mode_of(&item.settings.gltf)).to_string()).map_or(mixed.clone(), SharedString::from);
            let this = cx.entity();
            Button::new(SharedString::from(format!("table-collision-{key}")))
                .label(SharedString::from(format!("{label} ▾")))
                .small()
                .dropdown_menu(move |mut menu, _, _| {
                    for mode in CollisionMode::ALL {
                        let this = this.clone();
                        menu = menu.item(PopupMenuItem::new(mode_label(mode)).on_click(move |_, _, cx| {
                            this.update(cx, |view, cx| {
                                view.change(target, AssetKind::Gltf, |item| item.settings.gltf.collision.get_or_insert_default().mode = Some(mode), cx)
                            })
                        }));
                    }
                    menu
                })
                .into_any_element()
        } else {
            Self::none()
        });

        // Objects (split).
        let splittable: Vec<usize> = self
            .items
            .iter()
            .enumerate()
            .filter(|(index, item)| (target == Target::All || target == Target::One(*index)) && item.can_split())
            .map(|(index, _)| index)
            .collect();
        cells.push(if splittable.is_empty() {
            Self::none()
        } else {
            let on = splittable.iter().all(|index| self.items[*index].settings.split);
            ui::tool_button(
                SharedString::from(format!("table-split-{key}")),
                tr("Split into Objects"),
                on,
                cx.listener(move |view, _: &ClickEvent, _, cx| {
                    for index in &splittable {
                        view.items[*index].settings.split = !on;
                    }
                    cx.notify();
                }),
            )
            .into_any_element()
        });

        // Virtual geometry.
        cells.push(if fits(AssetKind::Gltf) {
            let on = self.items.iter().enumerate().filter(|(index, item)| (target == Target::All || target == Target::One(*index)) && item.kind() == Some(AssetKind::Gltf)).all(|(_, item)| item.settings.gltf.virtual_geometry == Some(true));
            ui::facet_switch(
                SharedString::from(format!("table-vg-{key}")),
                tr("Facet"),
                on,
                cx.listener(move |view, _: &ClickEvent, _, cx| view.change(target, AssetKind::Gltf, |item| set_virtual_geometry(&mut item.settings, !on), cx)),
            )
            .tooltip(ui::tooltip(tr("Virtual geometry: Facet draws the model with clusters and streaming")))
            .into_any_element()
        } else {
            Self::none()
        });

        // Foliage: only with virtual geometry.
        let with_vg: Vec<usize> = self
            .items
            .iter()
            .enumerate()
            .filter(|(index, item)| {
                (target == Target::All || target == Target::One(*index)) && item.kind() == Some(AssetKind::Gltf) && item.settings.gltf.virtual_geometry == Some(true)
            })
            .map(|(index, _)| index)
            .collect();
        cells.push(if with_vg.is_empty() {
            Self::none()
        } else {
            let on = with_vg.iter().all(|index| foliage(&self.items[*index].settings));
            ui::tool_button(
                SharedString::from(format!("table-foliage-{key}")),
                tr("Foliage"),
                on,
                cx.listener(move |view, _: &ClickEvent, _, cx| {
                    for index in &with_vg {
                        set_foliage(&mut view.items[*index].settings, !on);
                    }
                    cx.notify();
                }),
            )
            .tooltip(ui::tooltip(tr("Transparent materials as cutouts and vertex colors ignored, as scanned foliage often needs")))
            .into_any_element()
        });

        // Role, max size and tiles of textures.
        for column in ["role", "size", "virtual"] {
            cells.push(if fits(AssetKind::Texture) {
                let label = match column {
                    "role" => shared(AssetKind::Texture, &|item| role_label(item.settings.texture.role).to_string()),
                    "size" => shared(AssetKind::Texture, &|item| size_label(item.settings.texture.max_size).to_string()),
                    _ => shared(AssetKind::Texture, &|item| virtual_texture_label(item.settings.texture.virtual_texture).to_string()),
                }
                .map_or(mixed.clone(), SharedString::from);
                let this = cx.entity();
                let id = SharedString::from(format!("table-{column}-{key}"));
                let button = Button::new(id).label(SharedString::from(format!("{label} ▾"))).small();
                if column == "role" {
                    button
                        .dropdown_menu(move |mut menu, _, _| {
                            for (label, role) in Self::role_choices() {
                                let this = this.clone();
                                menu = menu.item(PopupMenuItem::new(label).on_click(move |_, _, cx| {
                                    this.update(cx, |view, cx| view.change(target, AssetKind::Texture, |item| item.settings.texture.role = role, cx))
                                }));
                            }
                            menu
                        })
                        .into_any_element()
                } else if column == "virtual" {
                    button
                        .dropdown_menu(move |mut menu, _, _| {
                            for (label, value) in VIRTUAL_TEXTURE {
                                let this = this.clone();
                                menu = menu.item(PopupMenuItem::new(tr(label)).on_click(move |_, _, cx| {
                                    this.update(cx, |view, cx| view.change(target, AssetKind::Texture, |item| item.settings.texture.virtual_texture = value, cx))
                                }));
                            }
                            menu
                        })
                        .into_any_element()
                } else {
                    button
                        .dropdown_menu(move |mut menu, _, _| {
                            for (label, size) in Self::size_choices() {
                                let this = this.clone();
                                menu = menu.item(PopupMenuItem::new(label).on_click(move |_, _, cx| {
                                    this.update(cx, |view, cx| view.change(target, AssetKind::Texture, |item| item.settings.texture.max_size = size, cx))
                                }));
                            }
                            menu
                        })
                        .into_any_element()
                }
            } else {
                Self::none()
            });
        }
        cells
    }

    fn table(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let header = div()
            .flex()
            .flex_none()
            .h(px(28.))
            .items_center()
            .bg(rgb(ui::HEADER_BG))
            .border_b_1()
            .border_color(rgb(ui::BORDER))
            .text_xs()
            .text_color(rgb(ui::LABEL))
            .children(Self::COLUMNS.iter().map(|(label, width)| {
                if *label == "Virtual Geometry" {
                    Self::cell(*width, div().flex().items_center().gap_1().child(icons::icon("facet", ui::FACET_ICE, 12.)).child(tr(label)))
                } else {
                    Self::cell(*width, tr(label))
                }
            }));
        let row = |id: SharedString, first: gpui::AnyElement, kind: SharedString, cells: Vec<gpui::AnyElement>, all: bool| {
            let mut row = div()
                .id(id)
                .flex()
                .flex_none()
                .min_h(px(32.))
                .items_center()
                .border_b_1()
                .border_color(rgb(ui::ROW_LINE))
                .when(all, |this| this.bg(rgb(0x2b2f35)))
                .child(Self::cell(0., first))
                .child(Self::cell(90., div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(kind)));
            for (cell, (_, width)) in cells.into_iter().zip(Self::COLUMNS.iter().skip(2)) {
                row = row.child(Self::cell(*width, cell));
            }
            row
        };
        let all_cells = self.setting_cells(Target::All, cx);
        let mut rows = vec![
            row(
                "table-row-all".into(),
                div().text_sm().font_weight(gpui::FontWeight::SEMIBOLD).child(tr("All files")).into_any_element(),
                SharedString::default(),
                all_cells,
                true,
            )
            .into_any_element(),
        ];
        for index in 0..self.items.len() {
            let item = &self.items[index];
            let kind = item.kind();
            let name = div()
                .flex()
                .items_center()
                .gap_2()
                .min_w(px(0.))
                .child(file_icon(kind, 18.))
                .child(
                    div()
                        .id(SharedString::from(format!("table-name-{index}")))
                        .text_sm()
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .child(item.file_name())
                        .tooltip(ui::tooltip(item.source.to_string_lossy().to_string())),
                )
                .into_any_element();
            let kind_label = kind_text(kind);
            let cells = self.setting_cells(Target::One(index), cx);
            rows.push(row(SharedString::from(format!("table-row-{index}")), name, kind_label, cells, false).into_any_element());
        }
        div()
            .flex_1()
            .min_h(px(0.))
            .flex()
            .flex_col()
            .child(header)
            .child(ui::scroll_column("import-table", &self.scroll, |this| this.flex().flex_col().children(rows)))
            .into_any_element()
    }
}

fn file_icon(kind: Option<AssetKind>, side: f32) -> impl IntoElement {
    let (name, color) = match kind {
        Some(kind) => (kind_icon_name(kind), kind_color(kind)),
        None => ("folder", 0xd8b050),
    };
    div()
        .flex_none()
        .size(px(side))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.))
        .bg(ui::with_alpha(color, 0.18))
        .child(icons::icon(name, color, side * 0.6))
}

impl Render for ImportView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        window.set_rem_size(px(crate::settings::Settings::global(cx).rem_size()));
        let title = title(&self.items, self.mode);
        let body = match self.mode {
            Mode::Single => div().id("import-single").flex_1().min_h(px(0.)).overflow_y_scrollbar().child(self.single(cx)).into_any_element(),
            Mode::Bulk => div().flex_1().child(self.bulk()).into_any_element(),
            Mode::Table => self.table(cx),
        };
        let green = |id: &'static str, label: SharedString| {
            div()
                .id(id)
                .px_4()
                .py(px(5.))
                .rounded(px(4.))
                .cursor_pointer()
                .text_sm()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(rgb(0xffffff))
                .bg(rgb(crate::create_asset::GREEN))
                .hover(|this| this.bg(rgb(0x3aa75d)))
                .child(label)
        };
        let count = self.items.len();
        let confirm = match self.mode {
            Mode::Single => tr("Import"),
            Mode::Bulk => tr("Import with Defaults"),
            Mode::Table => trf("Import {count} Files", &[("count", &count)]).into(),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(ui::PANEL_BG))
            .text_color(rgb(ui::TEXT))
            .font_family(crate::settings::ui_font(cx))
            .on_key_down(cx.listener(|view, event: &gpui::KeyDownEvent, window, cx| match event.keystroke.key.as_str() {
                "escape" => window.remove_window(),
                "enter" if view.mode != Mode::Table => view.import(window, cx),
                _ => {}
            }))
            .child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .h(px(titlebar::ROW_HEIGHT))
                    .bg(rgb(0x151515))
                    .child(div().pl_3().flex().items_center().gap_2().child(icons::icon("import", 0xc8c8c8, 14.)).child(div().text_sm().child(title)))
                    .child(titlebar::drag_area("import-drag"))
                    .child(titlebar::window_controls(window)),
            )
            .child(body)
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_4()
                    .py_3()
                    .border_t_1()
                    .border_color(rgb(ui::BORDER))
                    .bg(rgb(ui::HEADER_BG))
                    .child(div().flex_1())
                    .child(ui::tool_button("import-cancel", tr("Cancel"), false, |_, window, _| window.remove_window()).text_sm().px_4().py(px(5.)))
                    .when(self.mode == Mode::Bulk, |this| {
                        this.child(
                            ui::tool_button("import-advanced", tr("Advanced…"), false, cx.listener(|view, _: &ClickEvent, window, cx| view.advanced(window, cx)))
                                .text_sm()
                                .px_4()
                                .py(px(5.))
                                .tooltip(ui::tooltip(tr("A table with the settings of every file"))),
                        )
                    })
                    .child(green("import-confirm", confirm).on_click(cx.listener(|view, _, window, cx| view.import(window, cx)))),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_applies_only_where_it_fits() {
        let dir = std::env::temp_dir();
        let mut model = ImportItem::new(dir.join("rock.fbx"));
        let mut gltf = ImportItem::new(dir.join("scene.gltf"));
        let mut texture = ImportItem::new(dir.join("rock_n.png"));
        let change = ItemChange::from_json(&serde_json::json!({
            "split": true, "pivot": "bottom_center", "virtual_geometry": true, "role": "normal", "max_size": 1024, "virtual_texture": true
        }))
        .unwrap();
        for item in [&mut model, &mut gltf, &mut texture] {
            change.apply(item);
        }
        assert!(model.settings.split);
        assert_eq!(model.settings.gltf.pivot, Some(Pivot::BottomCenter));
        assert_eq!(model.settings.gltf.virtual_geometry, Some(true));
        assert!(model.settings.texture.role.is_none());
        // A .gltf with its files cannot be split.
        assert!(!gltf.settings.split);
        assert_eq!(texture.settings.texture.role, Some(TextureRole::Normal));
        assert_eq!(texture.settings.texture.max_size, Some(1024));
        assert_eq!(texture.settings.texture.virtual_texture, Some(true));
        assert!(texture.settings.gltf.virtual_geometry.is_none());

        // Off clears the foliage switches, which need virtual geometry.
        set_foliage(&mut model.settings, true);
        assert!(foliage(&model.settings));
        set_virtual_geometry(&mut model.settings, false);
        assert!(!foliage(&model.settings) && model.settings.gltf.virtual_geometry.is_none());
    }
}
