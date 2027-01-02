//! Choosing an asset, wherever in the editor one can be indicated: the field
//! with thumbnail and name, the pop-up list with search, the box with the
//! details that appears when hovering over it.
//!
//! There is only one list for the whole editor: it is drawn by the window in which it
//! was opened, above everything else.

use crate::i18n::{tr, trf};
use crate::panels::content_browser::{DraggedAsset, kind_color, kind_icon_small};
use crate::panels::import_settings::mib;
use crate::project::{ProjectState, file_name, kind_label, parent_folder};
use crate::ui;
use gpui::{
    AnyElement, AnyView, App, AppContext as _, Bounds, Entity, Global, ObjectFit, Pixels, ScrollStrategy, SharedString, Subscription,
    UniformListScrollHandle, Window, WindowId, anchored, canvas, deferred, div, img, point, prelude::*, px, rgb, uniform_list,
};
use gpui_component::Sizable as _;
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::scroll::ScrollableElement as _;
use oxide_project::{AssetKind, AssetRecord};
use std::cell::Cell;
use std::rc::Rc;

/// What to do with the chosen asset (empty: none).
type Pick = Rc<dyn Fn(String, &mut Window, &mut App)>;

/// Which assets of the right type the list offers.
pub type Only = fn(&AssetRecord) -> bool;

const WIDTH: f32 = 340.;
const ROW: f32 = 40.;
const ROWS: usize = 8;

/// The asset types a text field of a component can indicate;
/// `None` if it is not an asset reference.
pub fn kinds(component: &str, path: &str, value: &str, cx: &App) -> Option<Vec<AssetKind>> {
    let name = component.rsplit("::").next().unwrap_or(component);
    let known: &[AssetKind] = match (component.starts_with("oxide_"), name, path) {
        (true, "ShaderMaterial", ".shader") => &[AssetKind::Shader],
        (true, "ShaderMaterial", ".base_color_texture" | ".texture")
        | (true, "Decal", ".image" | ".normal" | ".surface")
        | (true, "LightPattern", ".image")
        | (true, "LandscapeSpline", ".albedo" | ".normal" | ".surface")
        | (true, "Projector" | "Screen", ".image") => &[AssetKind::Texture, AssetKind::HdrTexture],
        // The files of the modules (`.definition.modules[6].0.texture`).
        (true, "ParticleEffect", path) if path.starts_with(".definition.modules") && path.ends_with(".texture") => &[AssetKind::Texture],
        (true, "ParticleEffect", path) if path.starts_with(".definition.modules") && path.ends_with(".field") => &[AssetKind::VectorField],
        (true, "ParticleEffect", path) if path.starts_with(".definition.modules") && path.ends_with(".mesh") => &[AssetKind::Gltf],
        (true, "ReflectionProbe", ".cubemap") => &[AssetKind::HdrTexture],
        (true, "ParticleEffect", ".effect") => &[AssetKind::Effect],
        (true, "AiQueryTester", ".query") => &[AssetKind::AiQuery],
        (true, "ProceduralContent", ".graph") => &[AssetKind::ProceduralGraph],
        (true, "GaussianSplat", ".splat") => &[AssetKind::Splat],
        (true, "Animator", ".graph") => &[AssetKind::AnimGraph],
        (true, "AudioEmitter", ".clip") => &[AssetKind::Audio],
        (true, "AssetInstance", ".path") => &[AssetKind::Gltf],
        (true, "Terrain", ".asset") => &[AssetKind::Terrain],
        (true, "UiRoot", ".document") => &[AssetKind::Ui],
        (true, "GraphMaterial" | "LandscapeSpline", ".material") => &[AssetKind::Material, AssetKind::MaterialInstance],
        (true, "TarsiaScript", ".script") => &[AssetKind::Script],
        // The weather (`docs/weather.md`): the climate, the effects, the sounds (the
        // preset has its grid of icons).
        (true, "Sky", ".forecast") => &[AssetKind::Climate],
        (true, "Sky", path) if path.starts_with(".effects.") => &[AssetKind::Effect],
        (true, "Sky", path) if path.starts_with(".sounds.") => &[AssetKind::Audio],
        _ => &[],
    };
    if !known.is_empty() {
        return Some(known.to_vec());
    }
    // A game component: if the text is an asset, it is a reference.
    let kind = file_record(value, cx)?.kind;
    Some(same_family(kind))
}

/// The types that can be swapped with each other.
fn same_family(kind: AssetKind) -> Vec<AssetKind> {
    match kind {
        AssetKind::Texture | AssetKind::HdrTexture => vec![AssetKind::Texture, AssetKind::HdrTexture],
        AssetKind::Material | AssetKind::MaterialInstance => vec![AssetKind::Material, AssetKind::MaterialInstance],
        other => vec![other],
    }
}

fn record(path: &str, cx: &App) -> Option<AssetRecord> {
    file_record(path, cx).or_else(|| in_code(cx).find(|record| record.path == path))
}

fn file_record(path: &str, cx: &App) -> Option<AssetRecord> {
    if path.is_empty() {
        return None;
    }
    ProjectState::global(cx).read(cx).current.as_ref()?.record(path).cloned()
}

/// The actors without a file, declared in the code of the game or of the engine: they
/// are chosen like those of the project, with their name in place of a path.
fn in_code(cx: &App) -> impl Iterator<Item = AssetRecord> {
    let actors = &crate::session::Session::global(cx).read(cx).actors;
    actors.iter().filter(|entry| is_in_code(&entry.actor, AssetKind::Actor) && entry.error.is_none()).map(|entry| AssetRecord {
        guid: oxide_project::AssetGuid::new(),
        path: entry.actor.clone(),
        kind: AssetKind::Actor,
        size: 0,
        modified: 0,
        hash: String::new(),
        dependencies: Vec::new(),
        missing: Vec::new(),
        texture: None,
        gltf: None,
        splat: None,
        animations: Vec::new(),
        joints: 0,
    })
}

fn is_in_code(path: &str, kind: AssetKind) -> bool {
    kind == AssetKind::Actor && !oxide_protocol::actors::is_actor_file(path)
}

/// The name of an asset without extension: icon and color tell the type.
pub fn display_name(path: &str) -> &str {
    crate::asset_actions::split_extension(file_name(path)).0
}

/// The thumbnail of the asset, or the icon of its type.
fn picture(path: &str, kind: AssetKind, size: f32, cx: &mut App) -> AnyElement {
    let thumbnail = ProjectState::global(cx).update(cx, |state, _| state.thumbnail(path));
    let look = crate::addons::document::look(path, kind, cx);
    div()
        .size(px(size))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(3.))
        .overflow_hidden()
        .bg(rgb(0x1a1a1a))
        .border_b_2()
        .border_color(rgb(look.color))
        .child(match thumbnail {
            Some(file) => img(file).size_full().object_fit(ObjectFit::Cover).into_any_element(),
            None => crate::icons::icon(look.icon, look.color, 14.).into_any_element(),
        })
        .into_any_element()
}

/// The box with the details of an asset, for `.tooltip(...)`.
pub fn tooltip(path: impl Into<String>) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let path = path.into();
    ui::tooltip_element(move |_, cx| details(&path, cx))
}

fn details(path: &str, cx: &mut App) -> AnyElement {
    let Some(record) = record(path, cx) else {
        return div()
            .flex()
            .flex_col()
            .gap_1()
            .p_1()
            .child(div().text_sm().text_color(rgb(ui::ERROR)).child(tr("This asset is not in the project")))
            .child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(path.to_owned()))
            .into_any_element();
    };
    if is_in_code(path, record.kind) {
        return div().p_1().max_w(px(420.)).text_sm().child(crate::actors::describe(path, cx)).into_any_element();
    }
    let folder = parent_folder(path).filter(|folder| !folder.is_empty()).map_or("Content".to_owned(), |folder| format!("Content / {}", folder.replace('/', " / ")));
    let line = |label: SharedString, value: String| {
        div()
            .flex()
            .gap_2()
            .text_xs()
            .child(div().w(px(48.)).flex_none().text_color(rgb(ui::TEXT_DIM)).child(label))
            .child(div().text_color(rgb(ui::TEXT)).child(value))
    };
    let large = ProjectState::global(cx).update(cx, |state, _| state.thumbnail(path));
    div()
        .flex()
        .gap_3()
        .p_1()
        .max_w(px(420.))
        .child(match large {
            Some(file) => div().size(px(96.)).flex_none().rounded(px(4.)).overflow_hidden().bg(rgb(0x1a1a1a)).child(img(file).size_full().object_fit(ObjectFit::Contain)).into_any_element(),
            None => picture(path, record.kind, 44., cx),
        })
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().text_sm().text_color(rgb(0xffffff)).child(display_name(path).to_owned()))
                .child(div().text_xs().text_color(rgb(kind_color(record.kind))).child(tr(kind_label(record.kind))))
                .child(line(tr("Folder"), folder))
                .child(line(tr("File"), file_name(path).to_owned()))
                .child(line(tr("Size"), mib(record.size)))
                .when(!record.missing.is_empty(), |this| {
                    this.child(div().text_xs().text_color(rgb(ui::WARN)).child(trf("{count} files it uses are missing", &[("count", &record.missing.len())])))
                }),
        )
        .into_any_element()
}

/// The button that leads to the asset in the Content Browser.
pub fn show_button(id: impl Into<gpui::ElementId>, path: String) -> impl IntoElement {
    small_button(id, "browse", tr("Show in Content Browser"), move |_, cx| crate::asset_actions::show_in_content_browser(&path, cx))
}

/// The button that opens the asset in its editor, like a double click on the
/// field or in the Content Browser.
pub fn open_button(id: impl Into<gpui::ElementId>, path: String) -> impl IntoElement {
    small_button(id, "open", tr("Open in its editor (double-click)"), move |_, cx| open_in_editor(&path, cx))
}

/// Opens an asset of a field in its editor, the list of the field closed first.
fn open_in_editor(path: &str, cx: &mut App) {
    AssetPicker::close(cx);
    if record(path, cx).is_some_and(|record| is_in_code(path, record.kind)) {
        return crate::actors::edit(path, cx);
    }
    crate::asset_actions::open_asset(path, cx);
}

fn small_button(id: impl Into<gpui::ElementId>, icon: &str, hint: SharedString, run: impl Fn(&mut Window, &mut App) + 'static) -> impl IntoElement {
    div()
        .id(id)
        .size(px(20.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(3.))
        .cursor_pointer()
        .hover(|this| this.bg(rgb(0x3d3d3d)))
        .child(crate::icons::icon(icon, 0xb8b8b8, 13.))
        .tooltip(ui::tooltip(hint))
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            run(window, cx);
        })
}

/// The field with the chosen asset: a click opens the list, an asset dragged
/// from the Content Browser replaces it. `pick` receives the path, empty for
/// "none".
pub fn field(id: impl Into<SharedString>, current: &str, kinds: Vec<AssetKind>, pick: impl Fn(String, &mut Window, &mut App) + 'static, cx: &mut App) -> AnyElement {
    field_with(id, current, kinds, None, pick, cx)
}

/// What an empty field shows instead of "None": what is used when no asset is
/// chosen (the material a model came with).
pub struct Fallback {
    pub label: SharedString,
    /// A 22 px picture.
    pub picture: AnyElement,
    pub hint: SharedString,
}

/// [`field`], with what it shows while it is empty.
pub fn field_with(
    id: impl Into<SharedString>,
    current: &str,
    kinds: Vec<AssetKind>,
    fallback: Option<Fallback>,
    pick: impl Fn(String, &mut Window, &mut App) + 'static,
    cx: &mut App,
) -> AnyElement {
    field_only(id, current, kinds, None, fallback, pick, cx)
}

/// [`field_with`], whose list offers only some of the assets. Any asset of the right type can
/// still be dropped on it: who takes it says what is wrong.
pub fn field_only(
    id: impl Into<SharedString>,
    current: &str,
    kinds: Vec<AssetKind>,
    only: Option<Only>,
    fallback: Option<Fallback>,
    pick: impl Fn(String, &mut Window, &mut App) + 'static,
    cx: &mut App,
) -> AnyElement {
    let id: SharedString = id.into();
    let pick: Pick = Rc::new(pick);
    let found = record(current, cx);
    let missing = found.is_none() && !current.is_empty();
    let bounds = Rc::new(Cell::new(Bounds::<Pixels>::default()));
    let open = {
        let state = AssetPicker::global(cx).read(cx);
        state.open.as_ref().is_some_and(|open| open.id == id)
    };
    let fallback = fallback.filter(|_| current.is_empty());
    let (fallback_label, fallback_picture, fallback_hint) = match fallback {
        Some(Fallback { label, picture, hint }) => (Some(label), Some(picture), Some(hint)),
        None => (None, None, None),
    };
    let label: SharedString = match current {
        "" => fallback_label.unwrap_or_else(|| tr("None")),
        path => display_name(path).to_owned().into(),
    };
    let picture = match (&found, fallback_picture) {
        (Some(record), _) => picture(current, record.kind, 22., cx),
        (None, Some(fallback)) => fallback,
        (None, None) => div().size(px(22.)).flex_none().flex().items_center().justify_center().opacity(0.5).children(kinds.first().map(|kind| kind_icon_small(*kind))).into_any_element(),
    };
    let shows_fallback = fallback_hint.is_some();
    let request = {
        let (id, kinds, current, pick, bounds) = (id.clone(), kinds.clone(), current.to_owned(), pick.clone(), bounds.clone());
        move |window: &mut Window, cx: &mut App| AssetPicker::show(id.clone(), bounds.get(), (kinds.clone(), only), current.clone(), pick.clone(), window, cx)
    };
    let creatable = creatable(&kinds);
    let openable = found.is_some().then(|| current.to_owned());
    let has_file = found.as_ref().is_some_and(|record| !is_in_code(current, record.kind));
    let new_pick = pick.clone();
    let dropped = (kinds, pick);
    let accepts = dropped.0.clone();
    div()
        .flex_1()
        .min_w(px(0.))
        .flex()
        .items_center()
        .gap(px(2.))
        .child(
            div()
                .id(SharedString::from(format!("asset|{id}")))
                .relative()
                .flex_1()
                .min_w(px(0.))
                .h(px(26.))
                .flex()
                .items_center()
                .gap_2()
                .px(px(2.))
                .rounded(px(4.))
                .bg(rgb(ui::INPUT_BG))
                .border_1()
                .border_color(rgb(if open { ui::ACCENT } else { 0x3a3a3a }))
                .hover(|this| this.border_color(rgb(0x5a5a5a)))
                .cursor_pointer()
                .text_xs()
                .text_color(rgb(match (missing, current.is_empty() && !shows_fallback) {
                    (true, _) => ui::ERROR,
                    (_, true) => ui::TEXT_DIM,
                    _ => ui::TEXT,
                }))
                .child(canvas(move |area, _, _| bounds.set(area), |_, _, _, _| {}).absolute().inset_0())
                .child(picture)
                .child(div().flex_1().min_w(px(0.)).overflow_hidden().text_ellipsis().whitespace_nowrap().child(label))
                .child(div().flex_none().pr_1().text_color(rgb(ui::TEXT_DIM)).child("▾"))
                .when(!current.is_empty() && !open, |this| this.tooltip(tooltip(current)))
                .when_some(fallback_hint.filter(|_| !open), |this, hint| this.tooltip(ui::tooltip(hint)))
                .drag_over::<DraggedAsset>(move |style, asset, _, _| {
                    let color = if accepts.contains(&asset.kind) { ui::ACCENT } else { ui::ERROR };
                    style.border_color(rgb(color)).bg(ui::with_alpha(color, 0.25))
                })
                .on_drop(move |asset: &DraggedAsset, window, cx| {
                    let (kinds, pick) = &dropped;
                    if kinds.contains(&asset.kind) {
                        pick(asset.path.clone(), window, cx);
                        return;
                    }
                    let wanted = kinds.first().map(|kind| tr(kind_label(*kind))).unwrap_or_default();
                    crate::toasts::Toast::warning(trf("{name} is not a {kind}", &[("name", &asset.label), ("kind", &wanted)])).show(cx);
                })
                .on_click(move |event, window, cx| {
                    cx.stop_propagation();
                    // A double click opens the asset in its editor, as in the
                    // Content Browser (the first click opened the list).
                    if event.click_count() >= 2
                        && let Some(path) = &openable
                    {
                        open_in_editor(path, cx);
                        return;
                    }
                    request(window, cx);
                }),
        )
        .when(found.is_some(), |this| {
            this.child(open_button(SharedString::from(format!("asset-open|{id}")), current.to_owned()))
                .when(has_file, |this| this.child(show_button(SharedString::from(format!("asset-show|{id}")), current.to_owned())))
        })
        .when(!creatable.is_empty(), |this| {
            let label = tr(kind_label(creatable[0].kind()));
            let then: crate::create_asset::Then = new_pick;
            this.child(small_button(SharedString::from(format!("asset-new|{id}")), "create", trf("Create a new {kind}", &[("kind", &label)]).into(), move |_, cx| {
                crate::create_asset::open_to_pick(creatable.clone(), then.clone(), cx)
            }))
        })
        .into_any_element()
}

/// The new assets that fit a field taking these kinds, the ones made from
/// another asset (an instance, a state machine) left out.
fn creatable(kinds: &[AssetKind]) -> Vec<crate::asset_actions::NewAsset> {
    use crate::asset_actions::NewAsset;
    NewAsset::all()
        .filter(|what| kinds.contains(&what.kind()) && !matches!(what, NewAsset::MaterialInstance | NewAsset::Animation | NewAsset::Patch))
        .collect()
}

/// An asset that can only be looked at and found again.
pub fn reference(id: impl Into<SharedString>, path: &str, cx: &mut App) -> AnyElement {
    let id: SharedString = id.into();
    let Some(record) = record(path, cx) else { return div().into_any_element() };
    div()
        .flex_1()
        .min_w(px(0.))
        .flex()
        .items_center()
        .gap(px(2.))
        .child(
            div()
                .id(SharedString::from(format!("asset-ref|{id}")))
                .flex_1()
                .min_w(px(0.))
                .h(px(26.))
                .flex()
                .items_center()
                .gap_2()
                .text_xs()
                .child(picture(path, record.kind, 22., cx))
                .child(div().flex_1().min_w(px(0.)).overflow_hidden().text_ellipsis().whitespace_nowrap().child(display_name(path).to_owned()))
                .tooltip(tooltip(path))
                .on_click({
                    let path = path.to_owned();
                    move |event, _, cx| {
                        if event.click_count() >= 2 {
                            cx.stop_propagation();
                            open_in_editor(&path, cx);
                        }
                    }
                }),
        )
        .child(open_button(SharedString::from(format!("asset-ref-open|{id}")), path.to_owned()))
        .child(show_button(SharedString::from(format!("asset-ref-show|{id}")), path.to_owned()))
        .into_any_element()
}

struct Open {
    id: SharedString,
    window: WindowId,
    /// The field it was opened from.
    anchor: Bounds<Pixels>,
    kinds: Vec<AssetKind>,
    only: Option<Only>,
    current: String,
    pick: Pick,
    input: Entity<InputState>,
    highlighted: usize,
    scroll: UniformListScrollHandle,
    _subscriptions: Vec<Subscription>,
}

pub struct AssetPicker {
    open: Option<Open>,
}

struct GlobalPicker(Entity<AssetPicker>);

impl Global for GlobalPicker {}

impl AssetPicker {
    pub fn init(cx: &mut App) {
        let picker = cx.new(|_| Self { open: None });
        cx.set_global(GlobalPicker(picker));
    }

    pub fn global(cx: &App) -> Entity<Self> {
        cx.global::<GlobalPicker>().0.clone()
    }

    fn show(id: SharedString, anchor: Bounds<Pixels>, (kinds, only): (Vec<AssetKind>, Option<Only>), current: String, pick: Pick, window: &mut Window, cx: &mut App) {
        // Another click on the same field closes it.
        if Self::global(cx).read(cx).open.as_ref().is_some_and(|open| open.id == id) {
            return Self::close(cx);
        }
        let input = cx.new(|cx| {
            let mut input = InputState::new(window, cx);
            input.set_placeholder(tr("Search…"), window, cx);
            input
        });
        input.update(cx, |input, cx| input.focus(window, cx));
        let window_id = window.window_handle().window_id();
        let typed = cx.subscribe(&input, |_, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                Self::global(cx).update(cx, |picker, cx| picker.highlight(0, cx));
            }
        });
        // Before the search box, which would use the arrows for itself.
        let keys = cx.intercept_keystrokes(move |event, window, cx| {
            if window.window_handle().window_id() != window_id {
                return;
            }
            let picker = Self::global(cx);
            let at = match &picker.read(cx).open {
                Some(open) => open.highlighted,
                None => return,
            };
            match event.keystroke.key.as_str() {
                "escape" => Self::close(cx),
                "down" => picker.update(cx, |picker, cx| picker.highlight(at + 1, cx)),
                "up" => picker.update(cx, |picker, cx| picker.highlight(at.saturating_sub(1), cx)),
                "enter" => {
                    let chosen = picker.read(cx).found(cx).get(at).map(|record| record.path.clone());
                    if let Some(path) = chosen {
                        Self::choose(path, window, cx);
                    }
                }
                _ => return,
            }
            cx.stop_propagation();
        });
        let scroll = UniformListScrollHandle::new();
        Self::global(cx).update(cx, |picker, cx| {
            picker.open = Some(Open { id, window: window_id, anchor, kinds, only, current, pick, input, highlighted: 0, scroll, _subscriptions: vec![typed, keys] });
            // It starts from the already chosen asset.
            let at = picker.open.as_ref().and_then(|open| picker.found(cx).iter().position(|record| record.path == open.current));
            picker.highlight(at.unwrap_or(0), cx);
        });
        cx.refresh_windows();
    }

    pub fn close(cx: &mut App) {
        Self::global(cx).update(cx, |picker, cx| {
            if picker.open.take().is_some() {
                cx.notify();
            }
        });
        cx.refresh_windows();
    }

    fn choose(path: String, window: &mut Window, cx: &mut App) {
        let pick = Self::global(cx).read(cx).open.as_ref().map(|open| open.pick.clone());
        Self::close(cx);
        if let Some(pick) = pick {
            pick(path, window, cx);
        }
    }

    fn highlight(&mut self, index: usize, cx: &mut gpui::Context<Self>) {
        let last = self.found(cx).len().saturating_sub(1);
        if let Some(open) = &mut self.open {
            open.highlighted = index.min(last);
            open.scroll.scroll_to_item(open.highlighted, ScrollStrategy::Center);
            cx.notify();
        }
    }

    /// The assets to offer, filtered by the search.
    fn found(&self, cx: &App) -> Vec<AssetRecord> {
        let Some(open) = &self.open else { return Vec::new() };
        let Some(project) = &ProjectState::global(cx).read(cx).current else { return Vec::new() };
        // An asset cannot use itself.
        let workspace = crate::workspace::Workspace::try_global(cx);
        let own = workspace.as_ref().and_then(|workspace| workspace.read(cx).asset_in_window(open.window));
        let query = open.input.read(cx).value().to_lowercase();
        let words: Vec<&str> = query.split_whitespace().collect();
        let mut found: Vec<AssetRecord> = project
            .db
            .assets
            .values()
            .cloned()
            .chain(in_code(cx))
            .filter(|record| open.kinds.contains(&record.kind) && own != Some(record.path.as_str()))
            .filter(|record| open.only.is_none_or(|only| only(record)))
            .filter(|record| {
                let path = record.path.to_lowercase();
                words.iter().all(|word| path.contains(word))
            })
            .collect();
        found.sort_by_key(|record| (display_name(&record.path).to_lowercase(), record.path.clone()));
        found
    }

    /// The list, if it is open in this window.
    pub fn render(window: &Window, cx: &mut App) -> Option<AnyElement> {
        let picker = Self::global(cx);
        let state = picker.read(cx);
        let open = state.open.as_ref().filter(|open| open.window == window.window_handle().window_id())?;
        let found = Rc::new(state.found(cx));
        let (input, scroll, highlighted, current, anchor) = (open.input.clone(), open.scroll.clone(), open.highlighted, open.current.clone(), open.anchor);
        let what = open.kinds.first().map(|kind| tr(kind_label(*kind))).unwrap_or_default();
        let count = found.len();
        let height = ROW * count.clamp(1, ROWS) as f32;
        let known = record(&current, cx).map(|record| record.kind);
        let has_file = known.is_some_and(|kind| !is_in_code(&current, kind));

        let rows = {
            let (found, current) = (found.clone(), current.clone());
            uniform_list("asset-picker-list", count, move |range, window, cx| {
                range.map(|index| row(index, &found[index], index == highlighted, found[index].path == current, window, cx)).collect::<Vec<_>>()
            })
            .size_full()
            .track_scroll(&scroll)
        };
        let action = |id: &'static str, icon: Option<&'static str>, label: SharedString, run: Rc<dyn Fn(&mut Window, &mut App)>| {
            div()
                .id(id)
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .py(px(4.))
                .rounded(px(3.))
                .cursor_pointer()
                .text_xs()
                .hover(|this| this.bg(rgb(0x3a3a3a)))
                .children(icon.map(|icon| crate::icons::icon(icon, 0xb8b8b8, 13.)))
                .child(label)
                .on_click(move |_, window, cx| run(window, cx))
        };
        let (edited, shown) = (current.clone(), current.clone());
        let list = div()
            .id("asset-picker")
            .occlude()
            .w(px(WIDTH))
            .flex()
            .flex_col()
            .bg(rgb(0x262626))
            .border_1()
            .border_color(rgb(0x4a4a4a))
            .rounded(px(6.))
            .shadow_lg()
            .text_color(rgb(ui::TEXT))
            .on_mouse_down_out(move |event, _, cx| {
                // A click on the field itself already closes it by itself.
                if !anchor.contains(&event.position) {
                    Self::close(cx);
                }
            })
            .child(div().p_2().child(Input::new(&input).small()))
            .child(if count == 0 {
                div().h(px(height)).flex().items_center().px_3().text_sm().text_color(rgb(ui::TEXT_DIM)).child(trf("No {kind} found", &[("kind", &what)])).into_any_element()
            } else {
                div().relative().h(px(height)).child(rows).vertical_scrollbar(&scroll).into_any_element()
            })
            .when(!current.is_empty(), |this| {
                this.child(
                    div()
                        .flex()
                        .gap_1()
                        .p_1()
                        .border_t_1()
                        .border_color(rgb(0x3a3a3a))
                        .when(known.is_some(), |this| {
                            this.child(action(
                                "asset-picker-open",
                                Some("open"),
                                tr("Open"),
                                Rc::new(move |_, cx| {
                                    Self::close(cx);
                                    let path = edited.clone();
                                    if !has_file {
                                        return crate::actors::edit(&path, cx);
                                    }
                                    let workspace = crate::workspace::Workspace::global(cx);
                                    cx.defer(move |cx| {
                                        workspace.update(cx, |workspace, cx| workspace.open_asset_document(path, cx));
                                    });
                                }),
                            ))
                        })
                        .when(has_file, |this| {
                            this.child(action(
                                "asset-picker-show",
                                Some("browse"),
                                tr("Show in Content Browser"),
                                Rc::new(move |_, cx| {
                                    Self::close(cx);
                                    crate::asset_actions::show_in_content_browser(&shown, cx);
                                }),
                            ))
                        })
                        .child(div().flex_1())
                        .child(action("asset-picker-clear", None, tr("Clear"), Rc::new(|window, cx| Self::choose(String::new(), window, cx)))),
                )
            });
        let below = point(anchor.right() - px(WIDTH), anchor.bottom() + px(2.));
        let position = point(below.x.max(px(4.)), below.y);
        Some(deferred(anchored().position(position).snap_to_window_with_margin(px(4.)).child(list)).with_priority(2).into_any_element())
    }
}

fn row(index: usize, record: &AssetRecord, highlighted: bool, current: bool, window: &mut Window, cx: &mut App) -> AnyElement {
    let path = record.path.clone();
    let hover_path = record.path.clone();
    let effect = record.kind == AssetKind::Effect;
    // The effects under the mouse run their animation.
    let animated = if effect { crate::thumbnail_view::frame(&record.path, window, cx) } else { None };
    let picture = match animated {
        Some(frame) => div()
            .size(px(32.))
            .flex_none()
            .rounded(px(3.))
            .overflow_hidden()
            .border_b_2()
            .border_color(rgb(kind_color(record.kind)))
            .child(img(frame).size_full().object_fit(ObjectFit::Cover))
            .into_any_element(),
        None => picture(&record.path, record.kind, 32., cx),
    };
    let folder = parent_folder(&record.path).filter(|folder| !folder.is_empty()).unwrap_or(if is_in_code(&record.path, record.kind) { "" } else { "Content" }).to_owned();
    div()
        .id(("asset-picker-row", index))
        .w_full()
        .h(px(ROW))
        .flex()
        .items_center()
        .gap_2()
        .pl_2()
        .pr_4()
        .cursor_pointer()
        .when(highlighted, |this| this.bg(rgb(ui::SELECTED)))
        .when(!highlighted, |this| this.hover(|this| this.bg(rgb(ui::ROW_HOVER))))
        .when(effect, |this| this.on_hover(move |hovered, window, _| crate::thumbnail_view::set_hovered(&hover_path, *hovered, window)))
        .child(picture)
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .flex()
                .flex_col()
                .child(div().text_sm().overflow_hidden().text_ellipsis().whitespace_nowrap().child(display_name(&record.path).to_owned()))
                .child(div().text_xs().text_color(rgb(if highlighted { 0xc8d8e8 } else { ui::TEXT_DIM })).overflow_hidden().text_ellipsis().whitespace_nowrap().child(folder)),
        )
        .when(current, |this| this.child(div().flex_none().text_sm().child("✓")))
        .tooltip(tooltip(record.path.clone()))
        .on_click(move |_, window, cx| AssetPicker::choose(path.clone(), window, cx))
        .into_any_element()
}
