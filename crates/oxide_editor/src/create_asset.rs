//! The "Create" window of the Content Browser: search or pick the type of
//! asset from a list of cards, then the name and the folder.

use crate::asset_actions::{self, NewAsset};
use crate::i18n::{tr, trf};
use crate::panels::content_browser::{kind_color, kind_icon_name};
use crate::project::ProjectState;
use crate::workspace::titlebar;
use crate::{icons, ui};
use gpui::{
    App, AppContext as _, Bounds, Context, Entity, Global, IntoElement, Render, ScrollHandle, SharedString, Subscription, TitlebarOptions, Window,
    WindowBounds, WindowHandle, WindowOptions, div, prelude::*, px, rgb, size,
};
use gpui_component::button::Button;
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_component::{Root, Sizable as _};
use oxide_project::AssetKind;

/// The green of "Create".
pub const GREEN: u32 = 0x2f8f4e;

struct OpenCreate(WindowHandle<Root>, Entity<CreateView>);
impl Global for OpenCreate {}

/// What to do with the path of the asset just created.
pub type Then = std::rc::Rc<dyn Fn(String, &mut Window, &mut App)>;

/// Opens the window on the type given, if any.
pub fn open(what: Option<NewAsset>, cx: &mut App) {
    open_for(what, None, cx);
}

/// Opens the window to make an actor of these objects of the level.
pub fn open_for_objects(objects: Vec<u64>, name: Option<String>, cx: &mut App) {
    let then: Then = std::rc::Rc::new(|_, _, _| {});
    open_for(Some(NewAsset::Actor), Some((vec![NewAsset::Actor], then)), cx);
    if let Some((handle, view)) = cx.try_global::<OpenCreate>().map(|open| (open.0, open.1.clone())) {
        let _ = handle.update(cx, |_, window, cx| {
            view.update(cx, |view, cx| {
                view.objects = objects;
                if let Some(name) = name.filter(|name| asset_actions::check_name(name).is_ok()) {
                    view.name.update(cx, |input, cx| input.set_value(name, window, cx));
                }
                view.name.update(cx, |input, cx| input.focus(window, cx));
                cx.notify();
            })
        });
    }
}

/// Opens the window for a field that wants a new asset: only the types in
/// `only` can be chosen, the folder is the one where assets of that type
/// already are, and `then` gets the new asset's path.
pub fn open_to_pick(only: Vec<NewAsset>, then: Then, cx: &mut App) {
    let Some(first) = only.first().copied() else { return };
    open_for(Some(first), Some((only, then)), cx);
}

fn open_for(what: Option<NewAsset>, pick: Option<(Vec<NewAsset>, Then)>, cx: &mut App) {
    let (folder, parent) = {
        let state = ProjectState::global(cx).read(cx);
        let Some(project) = &state.current else { return };
        let folder = match (&pick, what) {
            (Some(_), Some(what)) => usual_folder(what, project).unwrap_or_else(|| state.folder.clone()),
            _ => state.folder.clone(),
        };
        (folder, state.selected.clone())
    };
    if let Some((handle, view)) = cx.try_global::<OpenCreate>().map(|open| (open.0, open.1.clone()))
        && handle
            .update(cx, |_, window, cx| {
                window.activate_window();
                view.update(cx, |view, cx| {
                    view.folder = folder.clone();
                    view.pick = pick.clone();
                    view.objects.clear();
                    view.choose(what.unwrap_or(view.what), window, cx);
                });
            })
            .is_ok()
    {
        return;
    }
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(600.), px(640.)), cx))),
        titlebar: Some(TitlebarOptions { title: Some(tr("Create Asset")), appears_transparent: true, ..Default::default() }),
        ..Default::default()
    };
    let mut view = None;
    let opened = cx.open_window(options, |window, cx| {
        let content = cx.new(|cx| {
            let mut view = CreateView::new(what, folder, parent, window, cx);
            view.pick = pick;
            view
        });
        view = Some(content.clone());
        cx.new(|cx| Root::new(content, window, cx))
    });
    match (opened, view) {
        (Ok(handle), Some(view)) => cx.set_global(OpenCreate(handle, view)),
        (opened, _) => asset_actions::report(opened.map(|_| ()), tr("Cannot open the window"), cx),
    }
}

struct CreateView {
    what: NewAsset,
    search: Entity<InputState>,
    name: Entity<InputState>,
    /// The name is still the proposed one: changing type changes it too.
    suggested: SharedString,
    folder: String,
    /// The asset to start from (the material of an instance, the character of
    /// a state machine).
    parent: Option<String>,
    error: Option<SharedString>,
    /// Opened by a field: the types it takes and what it does with the new asset.
    pick: Option<(Vec<NewAsset>, Then)>,
    /// The objects of the level the new actor is made of.
    objects: Vec<u64>,
    scroll: ScrollHandle,
    _subscriptions: [Subscription; 2],
}

impl CreateView {
    fn new(what: Option<NewAsset>, folder: String, parent: Option<String>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut input = |placeholder: SharedString| {
            cx.new(|cx| {
                let mut input = InputState::new(window, cx);
                input.set_placeholder(placeholder, window, cx);
                input
            })
        };
        let (search, name) = (input(tr("Search what to create…")), input(tr("Name")));
        let subscriptions = [
            cx.subscribe_in(&search, window, |this, _, event: &InputEvent, window, cx| match event {
                // The first card found becomes the choice.
                InputEvent::Change => {
                    let found = this.found(cx);
                    if let Some(first) = found.first().filter(|_| !found.contains(&this.what)) {
                        this.choose(*first, window, cx);
                    }
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => this.name.update(cx, |name, cx| name.focus(window, cx)),
                _ => {}
            }),
            cx.subscribe_in(&name, window, |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    this.error = None;
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => this.create(window, cx),
                _ => {}
            }),
        ];
        let mut view = Self {
            what: what.unwrap_or(NewAsset::Material),
            search,
            name,
            suggested: "".into(),
            folder,
            parent,
            error: None,
            pick: None,
            objects: Vec::new(),
            scroll: ScrollHandle::new(),
            _subscriptions: subscriptions,
        };
        view.choose(view.what, window, cx);
        view.search.update(cx, |search, cx| search.focus(window, cx));
        view
    }

    fn found(&self, cx: &App) -> Vec<NewAsset> {
        let text = self.search.read(cx).value().to_lowercase();
        let matches = |what: &NewAsset| {
            let (name, hint) = what.describe();
            let all = format!("{} {}", tr(name), tr(hint)).to_lowercase();
            text.split_whitespace().all(|word| all.contains(word))
        };
        let allowed = |what: &NewAsset| self.pick.as_ref().is_none_or(|(only, _)| only.contains(what));
        NewAsset::ALL.into_iter().filter(allowed).filter(matches).collect()
    }

    fn choose(&mut self, what: NewAsset, window: &mut Window, cx: &mut Context<Self>) {
        self.what = what;
        self.error = None;
        let parents = parents(what, cx);
        self.parent = self.parent.take().filter(|parent| parents.contains(parent)).or_else(|| parents.first().cloned());
        let current = self.name.read(cx).value();
        if current.is_empty() || current == self.suggested {
            let content = ProjectState::global(cx).read(cx).current.as_ref().map(|open| open.content_dir().join(&self.folder)).unwrap_or_default();
            let file = crate::material::unique_name(&content, what.default_name(), what.extension());
            self.suggested = asset_actions::split_extension(&file).0.to_owned().into();
            let name = self.suggested.clone();
            self.name.update(cx, |input, cx| input.set_value(name, window, cx));
        }
        cx.notify();
    }

    fn create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.name.read(cx).value().trim().to_owned();
        let parent = self.parent.clone().filter(|_| needs_parent(self.what).is_some());
        if self.what == NewAsset::Actor && !self.objects.is_empty() {
            match asset_actions::check_new(self.what, &self.folder, &name, None, cx) {
                Ok(()) => {
                    let path = asset_actions::join(&self.folder, &format!("{name}.{}", self.what.extension()));
                    let objects = std::mem::take(&mut self.objects);
                    crate::session::Session::global(cx).update(cx, |session, cx| session.create_actor(objects, path, cx));
                    window.remove_window();
                }
                Err(err) => {
                    self.error = Some(format!("{err:#}").into());
                    cx.notify();
                }
            }
            return;
        }
        match asset_actions::create(self.what, &self.folder, &name, parent.as_deref(), cx) {
            Ok(path) => {
                if let Some((_, then)) = self.pick.take() {
                    then(path, window, cx);
                }
                window.remove_window();
            }
            Err(err) => {
                self.error = Some(format!("{err:#}").into());
                cx.notify();
            }
        }
    }

    fn card(&self, index: usize, what: NewAsset, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (name, hint) = what.describe();
        let selected = what == self.what;
        let color = kind_color(what.kind());
        div()
            .id(("create-card", index))
            .flex()
            .flex_none()
            .items_center()
            .gap_3()
            .px_3()
            .py_2()
            .rounded(px(5.))
            .border_1()
            .cursor_pointer()
            .border_color(rgb(if selected { GREEN } else { 0x333333 }))
            .bg(rgb(if selected { 0x1f3527 } else { 0x2a2a2a }))
            .when(!selected, |this| this.hover(|this| this.bg(rgb(0x343434))))
            .child(
                div()
                    .flex_none()
                    .size(px(40.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(5.))
                    .bg(ui::with_alpha(color, 0.18))
                    .child(icons::icon(if what == NewAsset::Patch { "live" } else { kind_icon_name(what.kind()) }, color, 24.)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .flex()
                    .flex_col()
                    .child(div().text_sm().font_weight(gpui::FontWeight::SEMIBOLD).child(tr(name)))
                    .child(div().text_xs().text_color(rgb(0xa0a0a0)).child(tr(hint))),
            )
            .on_click(cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                this.choose(what, window, cx);
                if event.click_count() >= 2 {
                    this.create(window, cx);
                }
            }))
    }
}

/// The folder that holds most assets of this type, if the project has any.
fn usual_folder(what: NewAsset, project: &crate::project::OpenProject) -> Option<String> {
    // Patches live together, in `live/` in the templates.
    if what == NewAsset::Patch && project.db.assets.values().any(|record| record.path.starts_with("live/")) {
        return Some("live".to_owned());
    }
    let mut counts: std::collections::HashMap<String, usize> = Default::default();
    for record in project.db.assets.values().filter(|record| record.kind == what.kind()) {
        *counts.entry(crate::project::parent_folder(&record.path).unwrap_or_default().to_owned()).or_default() += 1;
    }
    counts.into_iter().max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.cmp(&a.0))).map(|(folder, _)| folder)
}

/// What the asset a new asset of this type starts from is called.
fn needs_parent(what: NewAsset) -> Option<&'static str> {
    match what {
        NewAsset::MaterialInstance => Some("Material"),
        NewAsset::Animation => Some("Character"),
        _ => None,
    }
}

fn parents(what: NewAsset, cx: &App) -> Vec<String> {
    let state = ProjectState::global(cx).read(cx);
    let Some(open) = &state.current else { return Vec::new() };
    let mut paths: Vec<String> = open
        .db
        .assets
        .values()
        .filter(|record| match what {
            NewAsset::MaterialInstance => matches!(record.kind, AssetKind::Material | AssetKind::MaterialInstance),
            NewAsset::Animation => !record.animations.is_empty(),
            _ => false,
        })
        .map(|record| record.path.clone())
        .collect();
    paths.sort();
    paths
}

fn field(label: SharedString, control: impl IntoElement) -> impl IntoElement {
    div().flex().items_center().gap_3().child(div().w(px(80.)).flex_none().text_sm().text_color(rgb(0xb0b0b0)).child(label)).child(control)
}

/// A box saying that the value can be changed.
fn boxed(control: impl IntoElement) -> gpui::Div {
    div().rounded(px(4.)).border_1().border_color(rgb(0x3c3c3c)).bg(rgb(ui::PANEL_BG)).child(control)
}

fn folder_label(folder: &str) -> SharedString {
    if folder.is_empty() { tr("Content") } else { format!("{} › {}", tr("Content"), folder.replace('/', " › ")).into() }
}

impl Render for CreateView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        window.set_rem_size(px(crate::settings::Settings::global(cx).rem_size()));
        let found = self.found(cx);
        let cards: Vec<_> = found.iter().enumerate().map(|(index, what)| self.card(index, *what, cx).into_any_element()).collect();
        let folders = ProjectState::global(cx).read(cx).current.as_ref().map(|open| open.folders()).unwrap_or_default();
        let this = cx.entity();
        // A choice from a list: the folder, the starting asset.
        let picker = |id: &'static str, label: SharedString, items: Vec<(SharedString, String)>, pick: fn(&mut Self, String)| {
            let this = this.clone();
            Button::new(id).label(SharedString::from(format!("{label} ▾"))).small().dropdown_menu(move |mut menu, _, _| {
                for (label, value) in items.iter().cloned() {
                    let this = this.clone();
                    menu = menu.item(PopupMenuItem::new(label).on_click(move |_, _, cx| {
                        let value = value.clone();
                        this.update(cx, |this, cx| {
                            pick(this, value);
                            this.error = None;
                            cx.notify();
                        })
                    }));
                }
                menu.scrollable(true).max_h(px(320.))
            })
        };
        let folder = picker(
            "create-folder",
            folder_label(&self.folder),
            folders.into_iter().map(|folder| (folder_label(&folder), folder)).collect(),
            |this, folder| this.folder = folder,
        );
        let parent = needs_parent(self.what).map(|label| {
            let items: Vec<_> = parents(self.what, cx).into_iter().map(|path| (SharedString::from(path.clone()), path)).collect();
            let current = match &self.parent {
                Some(path) => crate::project::file_name(path).to_owned().into(),
                None => tr("None in this project"),
            };
            field(tr(label), boxed(picker("create-parent", current, items, |this, path| this.parent = Some(path))))
        });
        let (name, _) = self.what.describe();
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
                .bg(rgb(GREEN))
                .hover(|this| this.bg(rgb(0x3aa75d)))
                .child(label)
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(ui::PANEL_BG))
            .text_color(rgb(ui::TEXT))
            .font_family(crate::settings::ui_font(cx))
            .on_key_down(|event, window, _| {
                if event.keystroke.key == "escape" {
                    window.remove_window();
                }
            })
            .child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .h(px(titlebar::ROW_HEIGHT))
                    .bg(rgb(0x151515))
                    .child(div().pl_3().text_sm().child(tr("Create Asset")))
                    .child(titlebar::drag_area("create-drag"))
                    .child(titlebar::window_controls(window)),
            )
            .child(div().px_4().pt_4().pb_2().child(Input::new(&self.search).prefix(icons::component("search"))))
            .child(ui::scroll_column("create-cards", &self.scroll, |this| {
                this
                    .px_4()
                    .pb_3()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .when(cards.is_empty(), |this| this.child(div().p_2().text_sm().text_color(rgb(ui::TEXT_DIM)).child(tr("Nothing to create with this name."))))
                    .children(cards)
            }))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .px_4()
                    .py_3()
                    .border_t_1()
                    .border_color(rgb(ui::BORDER))
                    .bg(rgb(ui::HEADER_BG))
                    .child(field(tr("Name"), boxed(Input::new(&self.name).small().appearance(false)).flex_1()))
                    .children(parent)
                    .child(field(tr("Folder"), boxed(folder)))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().flex_1().text_xs().text_color(rgb(ui::ERROR)).children(self.error.clone()))
                            .child(ui::tool_button("create-cancel", tr("Cancel"), false, |_, window, _| window.remove_window()).text_sm().px_4().py(px(5.)))
                            .child(
                                green("create-confirm", trf("Create {name}", &[("name", &tr(name))]).into())
                                    .on_click(cx.listener(|this, _, window, cx| this.create(window, cx))),
                            ),
                    ),
            )
    }
}
