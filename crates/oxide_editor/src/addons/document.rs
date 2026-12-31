//! The documents of the add-ons: `<name>.<type>.oxdoc` files of Content, open in a window with
//! the panels that the manifest says.
//!
//! The add-on gets the content, sends the views and says how the content changes
//! ([`edit`]); the draft, Undo, Save, Revert and the question at closing are the editor's, the
//! same for every add-on. What undo puts back goes to the add-on as `document.text`.

use super::panel::AddonPanel;
use super::{Spot, global, icon_name, keep};
use crate::asset_actions::NewDocument;
use crate::i18n::{tr, trf};
use crate::log::Level;
use crate::panels::asset_document;
use crate::project::ProjectState;
use crate::ui;
use anyhow::{Context as _, Result, bail};
use gpui::{AnyElement, App, AppContext as _, Entity, Global, SharedString, Window, div, prelude::*, px, rgb};
use gpui_component::dock::{BasePanelView, DockArea, DockAreaState, DockLayout, panel_handle, register_panel};
use oxide_protocol::addon::{AssetDef, DocumentEdit, DocumentFile, DocumentText, PanelDef, Place, document_type, methods};
use serde_json::Value;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

/// Steps of Undo kept per document.
const MAX_UNDO: usize = 200;

struct Step {
    data: Value,
    label: String,
    merge: Option<String>,
}

struct Open {
    addon: String,
    kind: String,
    data: Value,
    /// The text of the file when it was read or saved.
    on_disk: String,
    undo: Vec<Step>,
    redo: Vec<Step>,
}

impl Open {
    fn text(&self) -> String {
        DocumentFile { addon: self.addon.clone(), kind: self.kind.clone(), data: self.data.clone() }.text()
    }
}

#[derive(Default)]
struct Documents(HashMap<String, Open>);

impl Global for Documents {}

thread_local! {
    /// The document whose panels are being made from a saved layout.
    static BUILDING: RefCell<Option<Spot>> = const { RefCell::new(None) };
}

// ---- How they look ----------------------------------------------------------------

pub struct Look {
    pub icon: &'static str,
    pub color: u32,
    pub label: SharedString,
}

/// Icon, color and name of the type of an asset: for the document of an add-on they are in its
/// manifest.
pub fn look(path: &str, kind: oxide_project::AssetKind, cx: &App) -> Look {
    use crate::panels::content_browser::{kind_color, kind_icon_name};
    if kind == oxide_project::AssetKind::AddonDocument
        && let Some(kind) = document_type(path)
        && let Some((addon, def)) = global(cx).read(cx).active().find_map(|(addon, manifest)| Some((addon, manifest.asset(kind)?)))
    {
        return Look {
            icon: icon_name(&addon.id, &def.icon),
            color: oxide_protocol::addon::color(&def.color).unwrap_or(0xa8a8b8),
            label: global(cx).read(cx).word(&addon.id, &def.name).into(),
        };
    }
    Look { icon: kind_icon_name(kind), color: kind_color(kind), label: tr(crate::project::kind_label(kind)) }
}

/// The types of document that the add-ons that are on let the user create.
pub fn new_documents() -> Vec<&'static NewDocument> {
    NEW.read().unwrap().clone()
}

/// Title and icon of the panels of the documents, by the name they have in the layouts.
static PANELS: std::sync::RwLock<Vec<(&'static str, &'static str, &'static str)>> = std::sync::RwLock::new(Vec::new());

pub fn panel_look(name: &str) -> Option<(&'static str, &'static str)> {
    PANELS.read().unwrap().iter().find(|(own, _, _)| *own == name).map(|(_, title, icon)| (*title, *icon))
}

static NEW: std::sync::RwLock<Vec<&'static NewDocument>> = std::sync::RwLock::new(Vec::new());

/// Follows the add-ons that are on.
pub fn register_types(cx: &mut App) {
    let hub = global(cx);
    let hub = hub.read(cx);
    let old = new_documents();
    let mut new = Vec::new();
    let mut panels = Vec::new();
    for (addon, manifest) in hub.active() {
        for def in &manifest.assets {
            panels.extend(def.panels.iter().map(|panel| {
                let icon = if panel.icon.is_empty() { &def.icon } else { &panel.icon };
                (keep(&panel_name(&addon.id, &def.id, &panel.id)), keep(&hub.word(&addon.id, &panel.title)), icon_name(&addon.id, icon))
            }));
            if !def.new {
                continue;
            }
            let document = NewDocument {
                addon: keep(&addon.id),
                extension: keep(&format!("{}.{}", def.id, oxide_protocol::addon::DOCUMENT_EXTENSION)),
                kind: keep(&def.id),
                name: keep(&hub.word(&addon.id, &def.name)),
                description: keep(&hub.word(&addon.id, &manifest.description)),
                default_name: "NewDocument",
                icon: icon_name(&addon.id, &def.icon),
                color: oxide_protocol::addon::color(&def.color).unwrap_or(0xa8a8b8),
            };
            new.push(old.iter().copied().find(|known| **known == document).unwrap_or_else(|| Box::leak(Box::new(document))));
        }
    }
    *NEW.write().unwrap() = new;
    PANELS.write().unwrap().clone_from(&panels);
    for (name, _, _) in panels {
        register_panel(cx, name, move |_, _, cx| {
            let spot = BUILDING.with(|building| building.borrow().clone());
            // Outside of a document it is a layout that is not of this kind.
            let mut spot = spot.unwrap_or(Spot { addon: String::new(), panel: String::new(), document: None });
            spot.panel = name.rsplit('/').next().unwrap_or_default().to_owned();
            make_panel(spot, name, cx)
        });
    }
}

/// What is in a file just created: the add-on fills it.
pub fn new_text(document: &NewDocument) -> String {
    DocumentFile { addon: document.addon.to_owned(), kind: document.kind.to_owned(), data: Value::Null }.text()
}

// ---- Opening ------------------------------------------------------------------------

fn panel_name(addon: &str, kind: &str, panel: &str) -> String {
    format!("oxide.addon:{addon}/{kind}/{panel}")
}

fn layout_key(addon: &str, kind: &str) -> String {
    format!("addon:{addon}/{kind}")
}

fn make_panel(spot: Spot, name: &'static str, cx: &mut App) -> Arc<dyn BasePanelView> {
    let title = definition(&spot, cx).map_or_else(|| spot.panel.clone(), |(_, panel)| global(cx).read(cx).word(&spot.addon, &panel.title));
    panel_handle(cx.new(|cx| AddonPanel::of_document(spot, name, title.into(), cx)))
}

fn definition(spot: &Spot, cx: &App) -> Option<(AssetDef, PanelDef)> {
    let kind = document_type(spot.document.as_deref()?)?;
    let hub = global(cx);
    let asset = hub.read(cx).addon(&spot.addon)?.active()?.asset(kind)?.clone();
    let panel = asset.panels.iter().find(|panel| panel.id == spot.panel)?.clone();
    Some((asset, panel))
}

fn file_of(path: &str, cx: &App) -> Option<PathBuf> {
    Some(ProjectState::global(cx).read(cx).current.as_ref()?.content_dir().join(path))
}

/// Fills the window of a document. `false`: its add-on is not there, and it is shown as a file.
pub fn fill_area(area: &Entity<DockArea>, path: &str, window: &mut Window, cx: &mut App) -> bool {
    let Some(kind) = document_type(path) else { return false };
    let Some((addon, def)) = global(cx).read(cx).active().find_map(|(addon, manifest)| Some((addon.id.clone(), manifest.asset(kind)?.clone()))) else { return false };
    if let Err(error) = open(path, &addon, kind, cx) {
        super::log(&addon, Level::Error, &format!("{path}: {error:#}"), cx);
        return false;
    }
    let spot = |panel: &str| Spot { addon: addon.clone(), panel: panel.to_owned(), document: Some(path.to_owned()) };
    // The layout the user left for this type, if it still has the same panels.
    let saved = crate::settings::Settings::global(cx).document_layouts.get(&layout_key(&addon, kind)).cloned();
    let saved = saved.filter(|layout| {
        let text = layout.to_string();
        def.panels.iter().all(|panel| text.contains(&format!("\"{}\"", panel_name(&addon, kind, &panel.id)))) && text.matches("oxide.addon:").count() == def.panels.len()
    });
    if let Some(state) = saved.and_then(|value| serde_json::from_value::<DockAreaState>(value).ok()) {
        BUILDING.with(|building| *building.borrow_mut() = Some(spot("")));
        let loaded = area.update(cx, |area, cx| area.load(state, window, cx)).is_ok();
        BUILDING.with(|building| *building.borrow_mut() = None);
        if loaded {
            return true;
        }
    }
    let at = |place: Place, cx: &mut App| {
        let panels = def.panels.iter().filter(|panel| panel.place == place);
        let mut tabs = DockLayout::tabs();
        let mut any = false;
        for panel in panels {
            tabs = tabs.panel_view(make_panel(spot(&panel.id), keep(&panel_name(&addon, kind, &panel.id)), cx), cx);
            any = true;
        }
        any.then(|| tabs.active_index(0))
    };
    let (left, center, bottom, right) = (at(Place::Left, cx), at(Place::Center, cx), at(Place::Bottom, cx), at(Place::Right, cx));
    // The timeline goes under the preview, as wide as it is.
    let middle = match (center, bottom) {
        (Some(center), Some(bottom)) => Some(DockLayout::v_split().child(center, None).child(bottom, Some(px(200.)))),
        (center, bottom) => center.or(bottom),
    };
    let mut layout = DockLayout::h_split();
    if let Some(left) = left {
        layout = layout.child(left, Some(px(330.)));
    }
    if let Some(middle) = middle {
        layout = layout.child(middle, None);
    }
    if let Some(right) = right {
        layout = layout.child(right, Some(px(330.)));
    }
    area.update(cx, |area, cx| area.set_center(layout, window, cx));
    true
}

pub fn remember_layout(area: &Entity<DockArea>, cx: &mut App) {
    let Ok(value) = serde_json::to_value(area.read(cx).dump(cx)) else { return };
    // `oxide.addon:<add-on>/<type>/<panel>`: the first says whose it is.
    let text = value.to_string();
    let Some((_, rest)) = text.split_once("oxide.addon:") else { return };
    let mut parts = rest.split(['/', '"']);
    if let (Some(addon), Some(kind)) = (parts.next(), parts.next()) {
        let key = layout_key(addon, kind);
        crate::settings::update(cx, |settings| {
            settings.document_layouts.insert(key, value);
        });
    }
}

fn open(path: &str, addon: &str, kind: &str, cx: &mut App) -> Result<()> {
    if !cx.default_global::<Documents>().0.contains_key(path) {
        let file = file_of(path, cx).context("no project open")?;
        let on_disk = std::fs::read_to_string(&file)?;
        // The draft that was left, if any.
        let text = asset_document::draft_text(path).unwrap_or_else(|| on_disk.clone());
        let read = DocumentFile::read(&text).map_err(anyhow::Error::msg)?;
        if read.addon != addon {
            bail!("{}", trf("made with another add-on, {name}", &[("name", &read.addon)]));
        }
        let open = Open { addon: addon.to_owned(), kind: kind.to_owned(), data: read.data, on_disk, undo: Vec::new(), redo: Vec::new() };
        cx.global_mut::<Documents>().0.insert(path.to_owned(), open);
    }
    let running = global(cx).read(cx).pid(addon).is_some();
    if running {
        tell(path, methods::DOCUMENT_OPEN, cx);
    } else {
        // It hears of the document when it starts, with the others that are open.
        super::start(addon, cx);
    }
    Ok(())
}

/// The add-on has just started: the documents that are open are told again.
pub fn open_again(addon: &str, cx: &mut App) {
    let mut paths: Vec<String> = cx.default_global::<Documents>().0.iter().filter(|(_, open)| open.addon == addon).map(|(path, _)| path.clone()).collect();
    paths.sort();
    for path in paths {
        tell(&path, methods::DOCUMENT_OPEN, cx);
    }
}

fn tell(path: &str, method: &str, cx: &mut App) {
    let files = file_of(path, cx).map(|file| format!("{}data", file.to_string_lossy().replace('\\', "/"))).unwrap_or_default();
    let Some(open) = cx.default_global::<Documents>().0.get(path) else { return };
    let document = DocumentText { document: path.to_owned(), kind: open.kind.clone(), files, data: open.data.clone() };
    let addon = open.addon.clone();
    global(cx).update(cx, |hub, _| hub.tell_document(&addon, method, document));
}

// ---- Changes ------------------------------------------------------------------------

/// The add-on changed the content.
pub fn edit(addon: &str, params: &Value, cx: &mut App) -> Result<Value> {
    let edit: DocumentEdit = serde_json::from_value(params.clone())?;
    let open = cx.default_global::<Documents>().0.get_mut(&edit.document).filter(|open| open.addon == addon);
    let open = open.with_context(|| format!("the document {} is not open", edit.document))?;
    if open.data == edit.data {
        return Ok(Value::Null);
    }
    // One just made: what the add-on puts in it is where it starts from, not a change.
    let first = open.data.is_null() && open.undo.is_empty();
    let before = std::mem::replace(&mut open.data, edit.data);
    if first {
        let text = open.text();
        open.on_disk.clone_from(&text);
        if let Some(file) = file_of(&edit.document, cx) {
            std::fs::write(&file, text)?;
        }
        return Ok(Value::Null);
    }
    let same_gesture = edit.merge.is_some() && open.undo.last().is_some_and(|step| step.merge == edit.merge) && open.redo.is_empty();
    if !same_gesture {
        if open.undo.len() == MAX_UNDO {
            open.undo.remove(0);
        }
        open.undo.push(Step { data: before, label: edit.label, merge: edit.merge });
    }
    open.redo.clear();
    changed(&edit.document, cx);
    Ok(Value::Null)
}

/// The draft follows the content; the same as the file is no draft.
fn changed(path: &str, cx: &mut App) {
    if let Some(open) = cx.default_global::<Documents>().0.get(path) {
        let text = open.text();
        if text == open.on_disk {
            asset_document::discard_draft(path);
        } else {
            asset_document::set_draft(path, text);
        }
    }
    cx.refresh_windows();
}

/// Undo, or redo. The answer is what it was called.
pub fn step(path: &str, back: bool, cx: &mut App) -> Option<String> {
    let open = cx.default_global::<Documents>().0.get_mut(path)?;
    let step = if back { open.undo.pop() } else { open.redo.pop() }?;
    let now = std::mem::replace(&mut open.data, step.data);
    let kept = Step { data: now, label: step.label.clone(), merge: None };
    if back { open.redo.push(kept) } else { open.undo.push(kept) }
    changed(path, cx);
    tell(path, methods::DOCUMENT_TEXT, cx);
    Some(step.label)
}

pub fn can_step(path: &str, back: bool, cx: &App) -> Option<String> {
    let open = cx.try_global::<Documents>()?.0.get(path)?;
    let steps = if back { &open.undo } else { &open.redo };
    steps.last().map(|step| step.label.clone())
}

/// Back to the file.
pub fn revert(path: &str, cx: &mut App) {
    let Some(open) = cx.default_global::<Documents>().0.get_mut(path) else { return };
    let Ok(file) = DocumentFile::read(&open.on_disk) else { return };
    if file.data == open.data {
        return;
    }
    let before = std::mem::replace(&mut open.data, file.data);
    // Undo brings back what was thrown away.
    open.undo.push(Step { data: before, label: "Revert".into(), merge: None });
    open.redo.clear();
    changed(path, cx);
    tell(path, methods::DOCUMENT_TEXT, cx);
}

pub fn save(path: &str, cx: &mut App) {
    let saved = asset_document::save_draft(path, cx);
    crate::asset_actions::report(saved, tr("Cannot save"), cx);
}

/// The draft was written in the file.
pub fn saved(path: &str, cx: &mut App) {
    if let Some(open) = cx.default_global::<Documents>().0.get_mut(path) {
        open.on_disk = open.text();
        cx.refresh_windows();
    }
}

/// The window of a document was closed.
pub fn closed(path: &str, cx: &mut App) {
    let Some(open) = cx.default_global::<Documents>().0.remove(path) else { return };
    let document = DocumentText { document: path.to_owned(), kind: open.kind, files: String::new(), data: Value::Null };
    global(cx).update(cx, |hub, cx| {
        hub.tell_document(&open.addon, methods::DOCUMENT_CLOSE, document);
        hub.forget_document(path, cx);
    });
}

/// Git, or another program, wrote the file of an open document.
pub fn follow_disk(cx: &mut App) {
    let paths: Vec<String> = cx.default_global::<Documents>().0.keys().cloned().collect();
    for path in paths {
        let Some(text) = file_of(&path, cx).and_then(|file| std::fs::read_to_string(file).ok()) else { continue };
        let dirty = asset_document::draft_text(&path).is_some();
        let Some(open) = cx.default_global::<Documents>().0.get_mut(&path) else { continue };
        if text == open.on_disk {
            continue;
        }
        let Ok(file) = DocumentFile::read(&text) else { continue };
        open.on_disk = text;
        // With changes of the user on top, theirs stay: Revert goes to the new file.
        if dirty || file.data == open.data {
            continue;
        }
        let before = std::mem::replace(&mut open.data, file.data);
        open.undo.push(Step { data: before, label: "Changed on disk".into(), merge: None });
        open.redo.clear();
        tell(&path, methods::DOCUMENT_TEXT, cx);
        cx.refresh_windows();
    }
}

/// The bar with Save and Revert, on the first panel of the window.
pub fn bar(spot: &Spot, cx: &App) -> Option<AnyElement> {
    let path = spot.document.clone()?;
    let (asset, _) = definition(spot, cx)?;
    let main = asset.panels.iter().find(|panel| panel.place == Place::Center).or(asset.panels.first())?;
    if main.id != spot.panel {
        return None;
    }
    let dirty = asset_document::is_dirty(&path);
    let button = |icon: &'static str, tip: SharedString, usable: bool, path: String, run: fn(&str, &mut App)| {
        ui::icon_button(SharedString::from(format!("document-{icon}")), icon, None, false, move |_, _, cx| {
            let path = path.clone();
            cx.defer(move |cx| run(&path, cx));
        })
        .when(!usable, |this| this.opacity(0.45))
        .tooltip(ui::tooltip(tip))
    };
    let tip = |label: SharedString, what: Option<String>| match what {
        Some(what) if !what.is_empty() => SharedString::from(format!("{label}: {what}")),
        _ => label,
    };
    let (undo, redo) = (can_step(&path, true, cx), can_step(&path, false, cx));
    let save_path = path.clone();
    Some(
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .px_2()
            .py_1()
            .bg(rgb(ui::HEADER_BG))
            .border_b_1()
            .border_color(rgb(ui::BORDER))
            .child(ui::save_button("addon-document-save", tr("Save"), dirty, move |_, _, cx| {
                let path = save_path.clone();
                cx.defer(move |cx| save(&path, cx));
            }))
            .child(button("undo", tip(tr("Undo"), undo.clone()), undo.is_some(), path.clone(), |path, cx| drop(step(path, true, cx))))
            .child(button("redo", tip(tr("Redo"), redo.clone()), redo.is_some(), path.clone(), |path, cx| drop(step(path, false, cx))))
            .child(button("reset-default", tr("Back to the saved file"), dirty, path, revert))
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_document_says_whose_it_is() {
        let document = NewDocument { addon: "acme.sway", extension: "sway.oxdoc", kind: "sway", name: "", description: "", default_name: "", icon: "", color: 0 };
        let file = DocumentFile::read(&new_text(&document)).unwrap();
        assert_eq!((file.addon.as_str(), file.kind.as_str(), file.data), ("acme.sway", "sway", Value::Null));
    }
}
