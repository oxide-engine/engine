//! Edit > Add-ons: what is installed, on or off, the settings, the large files, the newer
//! versions. Installing, using a folder, accepting a licence and removing are questions to the
//! user, asked here and nowhere else: a method of the control API can open the question, not
//! answer it.

use super::panel::AddonPanel;
use super::{Health, Spot, global, icon_name};
use crate::i18n::{tr, trf};
use crate::toasts::Toast;
use crate::{icons, ui};
use anyhow::{Context as _, Result, ensure};
use gpui::{
    AnyElement, App, AppContext as _, Context, Div, Entity, FontWeight, Global, PathPromptOptions, Render, SharedString, Subscription, Window, WindowHandle, div,
    prelude::*, px, rgb,
};
use gpui_component::button::Button;
use gpui_component::input::{InputEvent, InputState};
use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::{Root, Sizable as _};
use oxide_addon_host::fetch::gigabytes;
use oxide_addon_host::store::read_package;
use oxide_addon_host::{Addon, Staged, Store};
use oxide_protocol::addon::view::Element;
use oxide_protocol::addon::{DownloadDef, DownloadState, DownloadStatus, LicenseDef, Manifest, SettingDef, SettingType, version_order};
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

struct OpenAddons(WindowHandle<Root>, Entity<AddonsView>);
impl Global for OpenAddons {}

/// What the window shows over the list: a question to the user.
enum Question {
    None,
    Address { input: Entity<InputState>, _enter: Subscription },
    /// A package that is coming, or being unpacked.
    Preparing { what: String, received: Arc<AtomicU64>, cancel: Arc<AtomicBool> },
    Install(Box<Staged>),
    Link(Box<Link>),
    Licenses { addon: String, download: DownloadDef, texts: Vec<(LicenseDef, String)>, room: Option<u64> },
    Remove { addon: String, name: String, data: u64 },
}

impl Question {
    /// Also while a package is being prepared: its question is about to appear under the pointer.
    fn is_for_a_person(&self) -> bool {
        match self {
            Question::None | Question::Address { .. } => false,
            Question::Preparing { .. } | Question::Install(_) | Question::Link(_) | Question::Licenses { .. } | Question::Remove { .. } => true,
        }
    }
}

/// A folder to use as it is: it turns on a program, as an installation does.
struct Link {
    folder: PathBuf,
    manifest: Manifest,
    license: Option<String>,
    /// Where the one that it takes the place of is.
    instead_of: Option<PathBuf>,
}

impl Link {
    /// `None` if the folder is in use already: there is nothing to ask.
    fn ask(store: &Store, folder: &Path) -> Result<Option<Self>> {
        let manifest = read_package(folder)?;
        if store.is_linked_to(&manifest.id, folder)? {
            return Ok(None);
        }
        let license = manifest.license.as_ref().and_then(|license| std::fs::read_to_string(folder.join(license)).ok());
        let instead_of = store.get(&manifest.id).ok().map(|addon| addon.folder);
        Ok(Some(Self { folder: folder.to_owned(), manifest, license, instead_of }))
    }
}

/// The value that a text box had from the settings.
struct Followed(String);

impl Followed {
    /// The setting is `now`: the text for the box, if it has to change. What the user is
    /// writing in it stays.
    fn news(&mut self, in_box: &str, now: &str) -> Option<String> {
        (self.0 != now && self.0 == in_box).then(|| {
            now.clone_into(&mut self.0);
            now.to_owned()
        })
    }

    /// The user leaves the box: the text, if he wrote something.
    fn left(&mut self, in_box: &str) -> Option<String> {
        (self.0 != in_box).then(|| {
            in_box.clone_into(&mut self.0);
            in_box.to_owned()
        })
    }
}

struct AddonsView {
    chosen: Option<String>,
    question: Question,
    /// The text boxes of the settings, by add-on and setting.
    inputs: HashMap<String, (Entity<InputState>, Followed, Subscription)>,
    error: Option<String>,
    _observe: Subscription,
}

fn view(cx: &mut App) -> Option<Entity<AddonsView>> {
    if let Some((handle, view)) = cx.try_global::<OpenAddons>().map(|open| (open.0, open.1.clone()))
        && handle.update(cx, |_, window, _| window.activate_window()).is_ok()
    {
        return Some(view);
    }
    let mut made = None;
    let opened = cx.open_window(crate::help::window_options(tr("Add-ons"), 860., 620., cx), |window, cx| {
        let view = cx.new(|cx| AddonsView {
            chosen: None,
            question: Question::None,
            inputs: HashMap::new(),
            error: None,
            _observe: cx.observe(&global(cx), |_, _, cx| cx.notify()),
        });
        made = Some(view.clone());
        cx.new(|cx| Root::new(view, window, cx))
    });
    let view = made?;
    cx.set_global(OpenAddons(opened.ok()?, view.clone()));
    super::look_for_updates(cx);
    Some(view)
}

/// The window (`addons`) or the last dialog of an add-on (`addon_dialog`), for the control API.
pub fn handle(name: &str, cx: &App) -> Option<WindowHandle<Root>> {
    match name {
        "addons" => cx.try_global::<OpenAddons>().map(|open| open.0),
        "addon_dialog" => cx.try_global::<OpenDialog>().map(|open| open.0),
        _ => None,
    }
}

/// It asks for an install, a folder, a licence or a removal: no method of the control API answers.
pub fn asks_the_user(cx: &App) -> bool {
    cx.try_global::<OpenAddons>().is_some_and(|open| open.1.read(cx).question.is_for_a_person())
}

pub fn open(addon: Option<String>, cx: &mut App) {
    if let Some(view) = view(cx) {
        view.update(cx, |view, cx| {
            if addon.is_some() {
                view.chosen = addon;
            }
            cx.notify();
        });
    }
}

pub fn turn(id: &str, on: bool, cx: &mut App) {
    let store = global(cx).read(cx).store().cloned();
    let turned = store.context("no folder for the add-ons").and_then(|store| store.set_enabled(id, on));
    match turned {
        Ok(()) => super::refresh(cx),
        Err(error) => drop(Toast::error(tr("Cannot change the add-on")).text(format!("{error:#}")).show(cx)),
    }
}

// ---- Installing ----------------------------------------------------------------------

pub enum Origin {
    File(PathBuf),
    Address(String),
    /// The address of an add-on that is there.
    Update { addon: String, address: String },
}

/// A question that comes from an agent or from an add-on never takes the place of one that
/// the user is reading: the answer would go to the other.
pub fn free_to_ask(cx: &App) -> Result<()> {
    ensure!(!asks_the_user(cx), "the Add-ons window is already asking the user something");
    Ok(())
}

/// An add-on needs its files.
pub fn need_download(id: &str, download: &str, cx: &mut App) -> Result<()> {
    let open = cx.try_global::<OpenAddons>().map(|open| open.1.clone());
    if open.is_some_and(|view| matches!(&view.read(cx).question, Question::Licenses { addon, download: def, .. } if addon == id && def.id == download)) {
        return Ok(());
    }
    free_to_ask(cx)?;
    ask_download(id, download, cx)
}

/// Unpacks, or downloads, a package, and asks the user.
pub fn ask_install(origin: Origin, cx: &mut App) {
    let Some(view) = view(cx) else { return };
    let Some(store) = global(cx).read(cx).store().cloned() else { return };
    let (received, cancel) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicBool::new(false)));
    let what = match &origin {
        Origin::File(file) => file.file_name().unwrap_or_default().to_string_lossy().into_owned(),
        Origin::Address(address) | Origin::Update { address, .. } => address.clone(),
    };
    view.update(cx, |view, cx| {
        view.error = None;
        view.question = Question::Preparing { what, received: received.clone(), cancel: cancel.clone() };
        cx.notify();
    });
    cx.spawn(async move |cx| {
        let stopped = cancel.clone();
        let prepared = cx.background_executor().spawn(async move {
            match origin {
                Origin::File(file) => store.prepare_zip(&file, &file.to_string_lossy()),
                Origin::Address(address) => store.prepare_address(&address, &received, &stopped),
                Origin::Update { addon, address } => {
                    let staged = store.prepare_address(&address, &received, &stopped)?;
                    ensure!(staged.manifest.id == addon, "{address} is for another add-on, \"{}\"", staged.manifest.id);
                    // It may have been taken back since it was announced.
                    let newer = staged.replaces.as_ref().is_none_or(|before| version_order(&staged.manifest.version, before).is_gt());
                    ensure!(newer, "there is no newer version any more: {address} has version {}", staged.manifest.version);
                    Ok(staged)
                }
            }
        });
        let prepared = prepared.await;
        cx.update(|cx| {
            view.update(cx, |view, cx| {
                // Another question came in the meantime, or it was cancelled.
                if !matches!(&view.question, Question::Preparing { cancel: own, .. } if Arc::ptr_eq(own, &cancel)) {
                    return;
                }
                view.question = match prepared {
                    Ok(staged) => Question::Install(Box::new(staged)),
                    Err(error) => {
                        view.error = Some(format!("{error:#}"));
                        Question::None
                    }
                };
                cx.notify();
            });
        });
    })
    .detach();
}

/// Asks to install the newer version of an add-on.
fn ask_update(id: &str, cx: &mut App) {
    let address = global(cx).read(cx).addon(id).and_then(|addon| addon.manifest.as_ref().ok()?.update.clone());
    if let Some(address) = address {
        ask_install(Origin::Update { addon: id.to_owned(), address }, cx);
    }
}

/// Asks to use the package in a folder, unless it is in use already.
fn ask_link(folder: &Path, cx: &mut App) {
    let store = global(cx).read(cx).store().cloned();
    match store.context("no folder for the add-ons").and_then(|store| Link::ask(&store, folder)) {
        Ok(None) => use_folder(folder, cx),
        Ok(Some(link)) => {
            let Some(view) = view(cx) else { return };
            view.update(cx, |view, cx| {
                view.no_question(cx);
                view.question = Question::Link(Box::new(link));
            });
        }
        Err(error) => cannot_use(&error, cx),
    }
}

fn use_folder(folder: &Path, cx: &mut App) {
    let store = global(cx).read(cx).store().cloned();
    match store.context("no folder for the add-ons").and_then(|store| store.link(folder)) {
        Ok(addon) => {
            super::refresh(cx);
            open(Some(addon.id), cx);
        }
        Err(error) => cannot_use(&error, cx),
    }
}

fn cannot_use(error: &anyhow::Error, cx: &mut App) {
    Toast::error(tr("Cannot use the folder")).text(format!("{error:#}")).show(cx);
}

/// Asks for a download of an add-on: with licences to accept it opens the question.
pub fn ask_download(id: &str, download: &str, cx: &mut App) -> Result<()> {
    let addon = global(cx).read(cx).addon(id).cloned().with_context(|| format!("the add-on \"{id}\" is not installed"))?;
    let manifest = addon.manifest.as_ref().map_err(|error| anyhow::anyhow!("{error}"))?;
    let def = manifest.downloads.iter().find(|def| def.id == download).cloned().with_context(|| format!("no download \"{download}\""))?;
    let folder = {
        let hub = global(cx).read(cx);
        hub.store().map(|store| store.download_folder(&addon, download)).unwrap_or_default()
    };
    let texts = addon.licenses_to_accept(&def)?;
    let view = view(cx).context("cannot open the window")?;
    view.update(cx, |view, cx| {
        view.chosen = Some(id.to_owned());
        view.question = Question::Licenses { addon: id.to_owned(), download: def, texts, room: oxide_addon_host::fetch::free_space(&folder) };
        cx.notify();
    });
    Ok(())
}

impl AddonsView {
    fn accept_install(&mut self, cx: &mut Context<Self>) {
        let Question::Install(staged) = std::mem::replace(&mut self.question, Question::None) else { return };
        let id = staged.manifest.id.clone();
        self.chosen = Some(id.clone());
        cx.defer(move |cx| {
            // The version that is there may be running from the same folder.
            super::stop(&id, cx);
            let store = global(cx).read(cx).store().cloned();
            cx.spawn(async move |cx| {
                // It waits for the program to end.
                let installed = cx.background_executor().spawn(async move { store.context("no folder for the add-ons")?.install(*staged) }).await;
                cx.update(|cx| {
                    match installed {
                        Ok(addon) => drop(Toast::success(trf("{name} is installed", &[("name", &addon.name())])).show(cx)),
                        Err(error) => drop(Toast::error(tr("Cannot install the add-on")).text(format!("{error:#}")).show(cx)),
                    }
                    super::refresh(cx);
                });
            })
            .detach();
        });
        cx.notify();
    }

    fn accept_link(&mut self, cx: &mut Context<Self>) {
        let Question::Link(link) = std::mem::replace(&mut self.question, Question::None) else { return };
        cx.defer(move |cx| {
            // The package may have changed while the question was open: what was not on the screen
            // is asked.
            if read_package(&link.folder).is_ok_and(|now| now == link.manifest) {
                use_folder(&link.folder, cx);
            } else {
                ask_link(&link.folder, cx);
            }
        });
        cx.notify();
    }

    fn accept_download(&mut self, cx: &mut Context<Self>) {
        let Question::Licenses { addon, download, texts, .. } = std::mem::replace(&mut self.question, Question::None) else { return };
        cx.defer(move |cx| {
            let store = global(cx).read(cx).store().cloned();
            let started = store.context("no folder for the add-ons").and_then(|store| {
                store.accept(&addon, &download.id, &texts)?;
                super::refresh(cx);
                // The add-on may have changed while the question was open: what was not on the
                // screen is asked.
                let now = store.get(&addon)?;
                let same = now.manifest.as_ref().is_ok_and(|manifest| manifest.downloads.contains(&download));
                if same && now.licenses_to_accept(&download)?.is_empty() {
                    super::start_download(&addon, &download.id, cx)
                } else {
                    ask_download(&addon, &download.id, cx)
                }
            });
            if let Err(error) = started {
                Toast::error(trf("{name} did not start", &[("name", &download.name)])).text(format!("{error:#}")).show(cx);
            }
        });
        cx.notify();
    }

    fn accept_remove(&mut self, with_data: bool, cx: &mut Context<Self>) {
        let Question::Remove { addon, name, .. } = std::mem::replace(&mut self.question, Question::None) else { return };
        self.chosen = None;
        cx.defer(move |cx| {
            super::stop(&addon, cx);
            let fetches = super::drop_downloads(&addon, cx);
            let store = global(cx).read(cx).store().cloned();
            cx.spawn(async move |cx| {
                // A connection that is silent may see late that it has to stop: the files can go
                // under it.
                for _ in 0..30 {
                    if !fetches.iter().any(|fetch| fetch.is_going()) {
                        break;
                    }
                    cx.background_executor().timer(Duration::from_millis(100)).await;
                }
                // It waits for the program to end.
                let removed = cx.background_executor().spawn(async move { store.context("no folder for the add-ons")?.remove(&addon, with_data) }).await;
                cx.update(|cx| {
                    match removed {
                        Ok(()) => drop(Toast::success(trf("{name} was removed", &[("name", &name)])).show(cx)),
                        Err(error) => drop(Toast::error(trf("Cannot remove {name}", &[("name", &name)])).text(format!("{error:#}")).show(cx)),
                    }
                    super::refresh(cx);
                });
            })
            .detach();
        });
        cx.notify();
    }

    fn no_question(&mut self, cx: &mut Context<Self>) {
        if let Question::Preparing { cancel, .. } = &self.question {
            cancel.store(true, Ordering::Relaxed);
        }
        self.question = Question::None;
        cx.notify();
    }

    fn set(&mut self, addon: &str, setting: &str, value: Option<Value>, cx: &mut Context<Self>) {
        let (addon, setting) = (addon.to_owned(), setting.to_owned());
        cx.defer(move |cx| {
            let store = global(cx).read(cx).store().cloned();
            let set = store.context("no folder for the add-ons").and_then(|store| store.set_setting(&addon, &setting, value));
            if let Err(error) = set {
                Toast::warning(tr("The setting stays as it was")).text(format!("{error:#}")).show(cx);
            }
            super::refresh(cx);
        });
    }

    // ---- Drawing -------------------------------------------------------------------------

    fn row(&self, addon: &Addon, health: &Health, cx: &mut Context<Self>) -> AnyElement {
        let id = addon.id.clone();
        let on = self.chosen.as_ref() == Some(&addon.id);
        let icon = addon.manifest.as_ref().map_or("add-on", |manifest| icon_name(&addon.id, &manifest.icon));
        let (state, color) = health_text(health);
        let update = global(cx).read(cx).update_of(&addon.id).map(|version| {
            let id = addon.id.clone();
            let button = ui::tool_button(SharedString::from(format!("update-{id}")), tr("Update…"), false, move |_, _, cx| {
                // The row under it would take the question away.
                cx.stop_propagation();
                let id = id.clone();
                cx.defer(move |cx| ask_update(&id, cx));
            });
            div().flex().flex_wrap().items_center().gap_1().pt_1().text_xs().child(trf("Version {version} is available", &[("version", &version)])).child(button)
        });
        div()
            .id(SharedString::from(addon.id.clone()))
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py_2()
            .cursor_pointer()
            .when(on, |this| this.bg(rgb(ui::SELECTED)))
            .when(!on, |this| this.hover(|this| this.bg(rgb(ui::ROW_HOVER))))
            .child(icons::icon(icon, 0xd0d0d0, 20.))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .child(div().text_sm().whitespace_nowrap().overflow_hidden().text_ellipsis().child(addon.name().to_owned()))
                    .child(div().text_xs().text_color(rgb(color)).child(state))
                    .children(update),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.chosen = Some(id.clone());
                this.no_question(cx);
            }))
            .into_any_element()
    }

    fn details(&mut self, addon: &Addon, health: Health, downloads: Vec<DownloadState>, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let id = addon.id.clone();
        let button = |name: &'static str, label: SharedString, id: &str, run: fn(&str, &mut App)| {
            let id = id.to_owned();
            ui::tool_button(name, label, false, move |_, _, cx| {
                let id = id.clone();
                cx.defer(move |cx| run(&id, cx));
            })
        };
        let enabled = addon.entry.enabled;
        let mut buttons = div().flex().flex_wrap().gap_2().child(if enabled {
            button("addon-off", tr("Turn Off"), &id, |id, cx| turn(id, false, cx))
        } else {
            button("addon-on", tr("Turn On"), &id, |id, cx| turn(id, true, cx))
        });
        if enabled && addon.manifest.is_ok() {
            buttons = buttons.child(button("addon-restart", tr("Restart"), &id, super::restart));
            if super::global(cx).read(cx).pid(&id).is_some() {
                buttons = buttons.child(button("addon-stop", tr("Stop"), &id, super::halt));
            }
        }
        let (name, own) = (addon.name().to_owned(), id.clone());
        buttons = buttons.child(ui::tool_button("addon-remove", tr("Remove…"), false, cx.listener(move |this, _, _, cx| {
            let data = global(cx).read(cx).store().map_or(0, |store| store.data_size(&own));
            this.question = Question::Remove { addon: own.clone(), name: name.clone(), data };
            cx.notify();
        })));
        let folder = addon.folder.clone();
        buttons = buttons.child(ui::tool_button("addon-folder", tr("Show in Explorer"), false, move |_, _, cx| cx.reveal_path(&folder)));
        let mut body = div().flex().flex_col().gap_3().p_4();
        let (state, color) = health_text(&health);
        match &addon.manifest {
            Ok(manifest) => {
                let word = |text: &str| global(cx).read(cx).word(&id, text);
                let from = if addon.is_linked() { trf("used from {folder}", &[("folder", &addon.folder.display())]) } else { trf("from {origin}", &[("origin", &addon.entry.origin)]) };
                body = body
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(icons::icon(icon_name(&id, &manifest.icon), 0xffffff, 34.))
                            .child(
                                div()
                                    .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child(word(&manifest.name)))
                                    .child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(format!("{} · {}", manifest.version, manifest.publisher))),
                            ),
                    )
                    .child(div().text_sm().child(word(&manifest.description)))
                    .child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(from));
                if let Some(website) = manifest.website.clone() {
                    let shown = website.clone();
                    body = body.child(
                        div().id("addon-website").text_xs().text_color(rgb(0x7db3f0)).cursor_pointer().hover(|this| this.underline()).child(shown).on_click(move |_, _, cx| cx.open_url(&website)),
                    );
                }
            }
            Err(_) => body = body.child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child(addon.name().to_owned())),
        }
        body = body.child(div().text_xs().text_color(rgb(color)).child(state)).child(buttons);
        let problem = match &health {
            Health::Broken(error) => Some(error.clone()),
            Health::Stopped(last) if !last.is_empty() => Some(last.clone()),
            _ => None,
        };
        body = body.children(problem.map(|text| div().p_2().rounded(px(3.)).bg(rgb(ui::INPUT_BG)).font_family("Consolas").text_xs().text_color(rgb(ui::ERROR)).child(text)));
        if let Ok(manifest) = &addon.manifest {
            if !manifest.downloads.is_empty() {
                body = body.child(ui::section_title(tr("Large Files")));
                for state in downloads {
                    body = body.child(self.download(&id, state, cx));
                }
            }
            if !manifest.settings.is_empty() {
                body = body.child(ui::section_title(tr("Settings")));
                let values = addon.settings();
                for setting in &manifest.settings {
                    body = body.child(self.setting(addon, setting, values.get(&setting.id).cloned().unwrap_or_default(), window, cx));
                }
            }
        }
        body.into_any_element()
    }

    fn download(&mut self, addon: &str, state: DownloadState, _: &mut Context<Self>) -> AnyElement {
        let size = gigabytes(state.size);
        let going = matches!(state.state, DownloadStatus::Downloading | DownloadStatus::Checking);
        let text = match state.state {
            DownloadStatus::Ready => trf("{size}, ready", &[("size", &size)]),
            DownloadStatus::Missing => trf("{size}, not downloaded", &[("size", &size)]),
            DownloadStatus::Paused => trf("{received} of {size}", &[("received", &gigabytes(state.received)), ("size", &size)]),
            DownloadStatus::Downloading => trf("{received} of {size}", &[("received", &gigabytes(state.received)), ("size", &size)]),
            DownloadStatus::Checking => tr("Checking the files…").to_string(),
            DownloadStatus::Failed => state.error.clone().unwrap_or_default(),
        };
        let (id, download) = (addon.to_owned(), state.id.clone());
        let action = match state.state {
            DownloadStatus::Ready => None,
            _ if going => Some(ui::tool_button(SharedString::from(format!("pause-{download}")), tr("Pause"), false, move |_, _, cx| super::pause_download(&id, &download, cx))),
            _ => {
                let label = if state.state == DownloadStatus::Missing { tr("Download…") } else { tr("Continue…") };
                Some(ui::tool_button(SharedString::from(format!("start-{download}")), label, false, move |_, _, cx| {
                    let (id, download) = (id.clone(), download.clone());
                    cx.defer(move |cx| {
                        if let Err(error) = ask_download(&id, &download, cx) {
                            Toast::error(tr("Cannot download")).text(format!("{error:#}")).show(cx);
                        }
                    });
                }))
            }
        };
        let (id, download) = (addon.to_owned(), state.id.clone());
        let change = (!going).then(|| {
            ui::tool_button(SharedString::from(format!("folder-{}", state.id)), tr("Change Folder…"), false, move |_, _, cx| pick_folder(id.clone(), download.clone(), cx))
                .tooltip(ui::tooltip(tr("Another folder, also one that has the files already: they are checked and used")))
        });
        let failed = state.state == DownloadStatus::Failed;
        div()
            .flex()
            .flex_col()
            .gap_1()
            .text_xs()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().text_sm().child(state.name.clone()))
                    .children(action)
                    .children(change),
            )
            .child(div().text_color(rgb(if failed { ui::ERROR } else { ui::TEXT_DIM })).child(text))
            .child(div().text_color(rgb(ui::TEXT_DIM)).child(state.folder.clone()))
            .when(going, |this| this.child(super::view::bar(Some(state.received as f32 / state.size.max(1) as f32))))
            .into_any_element()
    }

    fn setting(&mut self, addon: &Addon, setting: &SettingDef, value: Value, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let (id, key) = (addon.id.clone(), setting.id.clone());
        let hub = global(cx);
        let word = |text: &str, cx: &App| hub.read(cx).word(&addon.id, text);
        let field = match setting.kind {
            SettingType::Bool => {
                let on = value.as_bool().unwrap_or_default();
                ui::checkbox(SharedString::from(key.clone()), on).on_click(cx.listener(move |this, _, _, cx| this.set(&id, &key, Some(json!(!on)), cx))).into_any_element()
            }
            SettingType::Choice => {
                let chosen = value.as_str().unwrap_or_default().to_owned();
                let options: Vec<(String, String)> = setting.options.iter().map(|option| (option.id.clone(), word(&option.label, cx))).collect();
                let label = options.iter().find(|(id, _)| *id == chosen).map(|(_, label)| label.clone()).unwrap_or_default();
                let host = cx.entity();
                Button::new(SharedString::from(key.clone()))
                    .xsmall()
                    .label(SharedString::from(format!("{label} ▾")))
                    .dropdown_menu(move |mut menu, _, _| {
                        for (option, label) in &options {
                            let (host, id, key, option) = (host.clone(), id.clone(), key.clone(), option.clone());
                            menu = menu.item(PopupMenuItem::new(SharedString::from(label.clone())).checked(option == chosen).on_click(move |_, _, cx| {
                                host.update(cx, |this, cx| this.set(&id, &key, Some(json!(option)), cx));
                            }));
                        }
                        menu
                    })
                    .into_any_element()
            }
            SettingType::Number | SettingType::String | SettingType::Folder => {
                let text = value.as_str().map_or_else(|| value.to_string(), str::to_owned);
                let numeric = setting.kind == SettingType::Number;
                let input = self.input(&format!("{id}/{key}"), &text, window, cx, move |this, text, cx| {
                    let value = if numeric { crate::number_box::parse(&text).map(|number| json!(number)) } else { Some(json!(text)) };
                    if let Some(value) = value {
                        this.set(&id, &key, Some(value), cx);
                    }
                });
                crate::material::fields::text_box(&input).into_any_element()
            }
        };
        let label = div().id(SharedString::from(format!("setting-{}", setting.id))).child(word(&setting.label, cx));
        let label = if setting.description.is_empty() { label } else { label.tooltip(ui::tooltip(word(&setting.description, cx))) };
        ui::property_row(ui::property_label(label, 0), field).into_any_element()
    }

    fn input(&mut self, key: &str, text: &str, window: &mut Window, cx: &mut Context<Self>, done: impl Fn(&mut Self, String, &mut Context<Self>) + 'static) -> Entity<InputState> {
        if let Some((input, followed, _)) = self.inputs.get_mut(key) {
            if let Some(news) = followed.news(&input.read(cx).value(), text) {
                input.update(cx, |input, cx| input.set_value(news, window, cx));
            }
            return input.clone();
        }
        let input = cx.new(|cx| {
            let mut input = InputState::new(window, cx);
            input.set_value(text.to_owned(), window, cx);
            input
        });
        let own = key.to_owned();
        let subscription = cx.subscribe(&input, move |this, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur)
                && let Some((_, followed, _)) = this.inputs.get_mut(&own)
                && let Some(text) = followed.left(&input.read(cx).value())
            {
                done(this, text, cx);
            }
        });
        self.inputs.insert(key.to_owned(), (input.clone(), Followed(text.to_owned()), subscription));
        input
    }

    fn question(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let cancel = |cx: &mut Context<Self>| ui::tool_button("question-cancel", tr("Cancel"), false, cx.listener(|this, _, _, cx| this.no_question(cx)));
        let yes = |id: &'static str, label: SharedString, color: u32| {
            div()
                .id(id)
                .px_3()
                .h(px(26.))
                .flex()
                .items_center()
                .rounded(px(3.))
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(0xffffff))
                .bg(rgb(color))
                .cursor_pointer()
                .hover(|this| this.opacity(0.88))
                .child(label)
        };
        let page = |text: String| {
            div().id("question-text").max_h(px(230.)).overflow_y_scrollbar().child(div().p_2().bg(rgb(ui::INPUT_BG)).rounded(px(3.)).font_family("Consolas").text_xs().child(text))
        };
        let mut card = div().w(px(560.)).flex().flex_col().gap_3().p_4().bg(rgb(0x262626)).border_1().border_color(rgb(0x4a4a4a)).rounded(px(6.)).shadow_lg();
        let title = |text: String| div().text_base().font_weight(FontWeight::SEMIBOLD).child(text);
        // What a program is, for who decides whether to let it in.
        let program = |card: Div, what: String, manifest: &Manifest, lines: Vec<(SharedString, String)>, license: Option<String>| {
            let publisher = if manifest.publisher.is_empty() { tr("Unknown").to_string() } else { manifest.publisher.clone() };
            let line = |(label, text): (SharedString, String)| div().flex().gap_2().text_xs().child(div().w(px(80.)).text_color(rgb(ui::TEXT_DIM)).child(label)).child(div().flex_1().child(text));
            card.child(title(what))
                .child(div().text_sm().child(manifest.description.clone()))
                .child(line((tr("Publisher"), publisher)))
                .children(lines.into_iter().map(line))
                .child(
                    div()
                        .p_2()
                        .rounded(px(3.))
                        .bg(rgb(0x3a3320))
                        .text_xs()
                        .child(tr("An add-on is a program that runs with your rights: it can read your files, use the network and start other programs. Install only those of people you trust.")),
                )
                .children(license.map(page))
        };
        card = match &self.question {
            Question::None => return None,
            Question::Address { input, .. } => card
                .child(title(tr("Install from an Address").to_string()))
                .child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr("The address of the release.json that the author of the add-on gives.")))
                .child(crate::material::fields::text_box(input))
                .child(div().flex().justify_end().gap_2().child(cancel(cx)).child(yes("address-ok", tr("Look"), 0x2f6fd0).on_click(cx.listener(|this, _, _, cx| {
                    if let Question::Address { input, .. } = &this.question {
                        let address = input.read(cx).value().trim().to_owned();
                        cx.defer(move |cx| ask_install(Origin::Address(address), cx));
                    }
                })))),
            Question::Preparing { what, received, .. } => {
                let received = received.load(Ordering::Relaxed);
                let text = if received == 0 { tr("Looking at the package…").to_string() } else { trf("{received} received", &[("received", &gigabytes(received))]) };
                card.child(title(what.clone())).child(div().text_xs().child(text)).child(super::view::bar(None)).child(div().flex().justify_end().child(cancel(cx)))
            }
            Question::Install(staged) => {
                let manifest = &staged.manifest;
                let what = match &staged.replaces {
                    Some(version) => trf("{name} {new} takes the place of {old}", &[("name", &manifest.name), ("new", &manifest.version), ("old", version)]),
                    None => trf("Install {name} {version}?", &[("name", &manifest.name), ("version", &manifest.version)]),
                };
                let lines = vec![(tr("From"), staged.origin.clone()), (tr("Size"), gigabytes(staged.size()))];
                program(card, what, manifest, lines, staged.license())
                    .child(div().flex().justify_end().gap_2().child(cancel(cx)).child(yes("install-ok", tr("Install"), crate::create_asset::GREEN).on_click(cx.listener(|this, _, _, cx| this.accept_install(cx)))))
            }
            Question::Link(link) => {
                let what = trf("Use {name} {version} from this folder?", &[("name", &link.manifest.name), ("version", &link.manifest.version)]);
                let mut lines = vec![(tr("Folder"), link.folder.display().to_string())];
                lines.extend(link.instead_of.as_ref().map(|old| (tr("Instead of"), old.display().to_string())));
                program(card, what, &link.manifest, lines, link.license.clone())
                    .child(div().flex().justify_end().gap_2().child(cancel(cx)).child(yes("link-ok", tr("Use It"), crate::create_asset::GREEN).on_click(cx.listener(|this, _, _, cx| this.accept_link(cx)))))
            }
            Question::Licenses { download, texts, room, .. } => {
                let room = room.map(|room| trf("{size} to download, {free} free on the disk", &[("size", &gigabytes(download.size())), ("free", &gigabytes(room))])).unwrap_or_default();
                let accept = if texts.is_empty() { tr("Download") } else { tr("Accept and Download") };
                card.child(title(download.name.clone()))
                    .child(div().text_sm().child(download.description.clone()))
                    .child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(room))
                    .children(texts.iter().enumerate().map(|(index, (license, text))| {
                        let url = license.url.clone();
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div().flex().items_center().gap_2().text_xs().font_weight(FontWeight::SEMIBOLD).child(license.name.clone()).when(oxide_protocol::addon::is_safe_address(&url), |this| {
                                    this.child(div().id(("license-url", index)).font_weight(FontWeight::NORMAL).text_color(rgb(0x7db3f0)).cursor_pointer().child(url.clone()).on_click(move |_, _, cx| cx.open_url(&url)))
                                }),
                            )
                            .child(div().id(("license", index)).max_h(px(if texts.len() > 1 { 130. } else { 230. })).overflow_y_scrollbar().child(div().p_2().bg(rgb(ui::INPUT_BG)).rounded(px(3.)).text_xs().child(text.clone())))
                    }))
                    .child(div().flex().justify_end().gap_2().child(cancel(cx)).child(yes("license-ok", accept, crate::create_asset::GREEN).on_click(cx.listener(|this, _, _, cx| this.accept_download(cx)))))
            }
            Question::Remove { name, data, .. } => {
                let text = if *data > 0 {
                    trf("Its data takes {size}: models, caches and settings. They can stay, for if it comes back.", &[("size", &gigabytes(*data))])
                } else {
                    tr("Its documents in the projects stay where they are.").to_string()
                };
                let mut row = div().flex().justify_end().gap_2().child(cancel(cx));
                if *data > 0 {
                    row = row.child(ui::tool_button("remove-keep", tr("Remove, Keep the Data"), false, cx.listener(|this, _, _, cx| this.accept_remove(false, cx))));
                }
                let label = if *data > 0 { tr("Remove Everything") } else { tr("Remove") };
                card.child(title(trf("Remove {name}?", &[("name", name)]))).child(div().text_sm().child(text)).child(
                    row.child(yes("remove-ok", label, 0xa03a3a).on_click(cx.listener(|this, _, _, cx| this.accept_remove(true, cx)))),
                )
            }
        };
        Some(
            div()
                .id("question-veil")
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(ui::with_alpha(0x000000, 0.45))
                .occlude()
                .child(card)
                .into_any_element(),
        )
    }

    fn menu(&self, cx: &mut Context<Self>) -> AnyElement {
        let host = cx.entity();
        Button::new("addons-install")
            .small()
            .label(SharedString::from(format!("{} ▾", tr("Install"))))
            .dropdown_menu(move |menu, _, _| {
                let address = host.clone();
                menu.item(PopupMenuItem::new(tr("From a File…")).on_click(|_, _, cx| pick_file(cx)))
                    .item(PopupMenuItem::new(tr("From an Address…")).on_click(move |_, window, cx| {
                        address.update(cx, |this, cx| {
                            let input = cx.new(|cx| {
                                let mut input = InputState::new(window, cx);
                                input.set_placeholder("https://…/release.json", window, cx);
                                input
                            });
                            input.update(cx, |input, cx| input.focus(window, cx));
                            let own = input.clone();
                            let subscription = cx.subscribe(&input, move |_, _, event: &InputEvent, cx| {
                                if matches!(event, InputEvent::PressEnter { .. }) {
                                    let address = own.read(cx).value().trim().to_owned();
                                    cx.defer(move |cx| ask_install(Origin::Address(address), cx));
                                }
                            });
                            this.question = Question::Address { input, _enter: subscription };
                            cx.notify();
                        });
                    }))
                    .item(PopupMenuItem::new(tr("Use a Folder, While Writing One…")).on_click(|_, _, cx| pick_link(cx)))
            })
            .into_any_element()
    }
}

fn health_text(health: &Health) -> (SharedString, u32) {
    match health {
        Health::Missing => (tr("Not installed"), ui::TEXT_DIM),
        Health::Off => (tr("Off"), ui::TEXT_DIM),
        Health::Broken(_) => (tr("Cannot be used"), ui::ERROR),
        Health::Idle => (tr("On, starts when it is needed"), ui::TEXT_DIM),
        Health::Starting => (tr("Starting…"), 0xe0b040),
        Health::Running => (tr("Running"), 0x4caf6a),
        Health::NotAnswering => (tr("Not answering"), 0xe0b040),
        Health::Stopped(_) => (tr("Stopped by itself"), ui::ERROR),
        Health::Halted => (tr("Stopped"), ui::TEXT_DIM),
    }
}

fn pick(options: PathPromptOptions, then: impl FnOnce(PathBuf, &mut App) + 'static, cx: &mut App) {
    let picked = cx.prompt_for_paths(options);
    cx.spawn(async move |cx| {
        if let Ok(Ok(Some(paths))) = picked.await
            && let Some(path) = paths.into_iter().next()
        {
            cx.update(|cx| then(path, cx));
        }
    })
    .detach();
}

fn pick_file(cx: &mut App) {
    let options = PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some(tr("Choose the zip of the add-on")) };
    pick(options, |path, cx| ask_install(Origin::File(path), cx), cx);
}

fn pick_link(cx: &mut App) {
    let options = PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some(tr("Choose the folder with the .oxideplugin file")) };
    pick(options, |path, cx| ask_link(&path, cx), cx);
}

fn pick_folder(id: String, download: String, cx: &mut App) {
    let options = PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some(tr("Choose the folder for the files")) };
    pick(
        options,
        move |path, cx| {
            let store = global(cx).read(cx).store().cloned();
            let changed = store.context("no folder for the add-ons").and_then(|store| store.change(&id, |entry| entry.downloads.entry(download.clone()).or_default().folder = Some(path)));
            match changed {
                // How it went in the other folder says nothing of this one.
                Ok(()) => super::forget_download(&id, &download, cx),
                Err(error) => drop(Toast::error(tr("Cannot change the folder")).text(format!("{error:#}")).show(cx)),
            }
            super::refresh(cx);
        },
        cx,
    );
}

impl Render for AddonsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        window.set_rem_size(px(crate::settings::Settings::global(cx).rem_size()));
        if matches!(self.question, Question::Preparing { .. }) {
            window.request_animation_frame();
        }
        let addons: Vec<(Addon, Health)> = {
            let hub = global(cx).read(cx);
            hub.list().iter().map(|addon| (addon.clone(), hub.health(&addon.id))).collect()
        };
        if self.chosen.as_ref().is_none_or(|chosen| !addons.iter().any(|(addon, _)| addon.id == *chosen)) {
            self.chosen = addons.first().map(|(addon, _)| addon.id.clone());
        }
        let mut list = div().id("addons-list").flex_1().min_h(px(0.)).overflow_y_scrollbar().flex().flex_col();
        for (addon, health) in &addons {
            list = list.child(self.row(addon, health, cx));
        }
        let chosen = addons.into_iter().find(|(addon, _)| Some(&addon.id) == self.chosen.as_ref());
        let details = match chosen {
            Some((addon, health)) => {
                let downloads = global(cx).read(cx).downloads(&addon.id);
                self.details(&addon, health, downloads, window, cx)
            }
            None => div()
                .p_4()
                .flex()
                .flex_col()
                .gap_2()
                .child(div().text_sm().child(tr("No add-ons yet")))
                .child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr("An add-on brings panels, commands and types of document into the editor. It is a program apart, that you install from a file or from an address.")))
                .into_any_element(),
        };
        let error = self.error.clone().map(|error| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .px_3()
                .py_1()
                .bg(rgb(0x402626))
                .text_xs()
                .child(div().flex_1().child(error))
                .child(ui::tool_button("addons-error", tr("Close"), false, cx.listener(|this, _, _, cx| {
                    this.error = None;
                    cx.notify();
                })))
        });
        div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(rgb(ui::PANEL_BG))
            .text_color(rgb(ui::TEXT))
            .font_family(crate::settings::ui_font(cx))
            .child(crate::help::header("add-on", tr("Add-ons"), "addons-drag", window))
            .children(error)
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h(px(0.))
                    .child(div().w(px(250.)).flex_none().flex().flex_col().border_r_1().border_color(rgb(ui::BORDER)).child(list).child(div().p_2().child(self.menu(cx))))
                    .child(div().flex_1().min_w(px(0.)).child(div().id("addon-details").size_full().overflow_y_scrollbar().child(details))),
            )
            .children(self.question(cx))
    }
}

// ---- Dialogs of the add-ons ------------------------------------------------------------

/// The panel of a dialog has a name that no manifest can give.
pub const DIALOG: &str = "dialog:";

struct OpenDialog(WindowHandle<Root>);
impl Global for OpenDialog {}

struct DialogView {
    addon: String,
    accept: SharedString,
    title: SharedString,
    spot: Spot,
    panel: Entity<AddonPanel>,
    answer: Option<Box<dyn FnOnce(Result<Value>, &mut App)>>,
}

impl DialogView {
    fn end(&mut self, accepted: bool, window: &mut Window, cx: &mut Context<Self>) {
        let values = accepted.then(|| global(cx).read(cx).view(&self.spot)).flatten().map_or(Value::Null, |view| Value::Object(values(&view)));
        if let Some(answer) = self.answer.take() {
            cx.defer(move |cx| answer(Ok(values), cx));
        }
        let spot = self.spot.clone();
        cx.defer(move |cx| global(cx).update(cx, |hub, _| hub.drop_view(&spot)));
        window.remove_window();
    }
}

impl Render for DialogView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        window.set_rem_size(px(crate::settings::Settings::global(cx).rem_size()));
        let icon = global(cx).read(cx).addon(&self.addon).and_then(Addon::active).map_or("add-on", |manifest| icon_name(&self.addon, &manifest.icon));
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(ui::PANEL_BG))
            .text_color(rgb(ui::TEXT))
            .font_family(crate::settings::ui_font(cx))
            .child(crate::help::header(icon, self.title.clone(), "dialog-drag", window))
            .child(div().flex_1().min_h(px(0.)).child(self.panel.clone()))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .p_3()
                    .border_t_1()
                    .border_color(rgb(ui::BORDER))
                    .child(ui::tool_button("dialog-cancel", tr("Cancel"), false, cx.listener(|this, _, window, cx| this.end(false, window, cx))))
                    .child(
                        div()
                            .id("dialog-accept")
                            .px_3()
                            .h(px(26.))
                            .flex()
                            .items_center()
                            .rounded(px(3.))
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(0xffffff))
                            .bg(rgb(crate::create_asset::GREEN))
                            .cursor_pointer()
                            .child(self.accept.clone())
                            .on_click(cx.listener(|this, _, window, cx| this.end(true, window, cx))),
                    ),
            )
    }
}

/// A small window with the elements of an add-on; `answer` has their values, or `null`.
pub fn dialog(id: &str, params: Value, answer: impl FnOnce(Result<Value>, &mut App) + 'static, cx: &mut App) {
    let text = |key: &str, or: SharedString| params.get(key).and_then(Value::as_str).map_or(or, |text| SharedString::from(global(cx).read(cx).word(id, text)));
    let (title, accept) = (text("title", tr("Add-on")), text("accept", tr("OK")));
    let element = match Element::read(params.get("view").unwrap_or(&Value::Null)) {
        Ok(element) => element,
        Err(error) => return answer(Err(anyhow::anyhow!("{error}")), cx),
    };
    let mut lines = 0;
    element.walk(&mut |element| lines += if element.children().is_empty() { 1 } else { 0 });
    let spot = global(cx).update(cx, |hub, _| hub.new_dialog(id, element));
    let options = crate::help::window_options(title.clone(), 460., (130. + lines as f32 * 34.).clamp(180., 640.), cx);
    let addon = id.to_owned();
    let made = spot.clone();
    let opened = cx.open_window(options, move |window, cx| {
        let panel = cx.new(|cx| AddonPanel::new(made.clone(), None, cx));
        let view = cx.new(|_| DialogView { addon, accept, title, spot: made, panel, answer: Some(Box::new(answer)) });
        let own = view.downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            let _ = own.update(cx, |view, cx| view.end(false, window, cx));
            false
        });
        cx.new(|cx| Root::new(view, window, cx))
    });
    match opened {
        Ok(handle) => cx.set_global(OpenDialog(handle)),
        Err(_) => global(cx).update(cx, |hub, _| hub.drop_view(&spot)),
    }
}

/// In a dialog the values stay here until it is accepted.
pub fn dialog_event(spot: &Spot, element: &str, value: Value, cx: &mut App) {
    global(cx).update(cx, |hub, cx| {
        if let Some(view) = hub.view(spot) {
            let mut view = view.to_value();
            set_value(&mut view, element, value);
            if let Ok(view) = Element::read(&view) {
                hub.put_view(spot.clone(), view);
                cx.notify();
            }
        }
    });
}

/// Puts a value in the element of a view with this id.
fn set_value(view: &mut Value, id: &str, value: Value) {
    if view.get("id").and_then(Value::as_str) == Some(id) {
        match (view["type"].as_str(), value) {
            (Some("save_as"), Value::Object(fields)) => {
                for (name, value) in fields {
                    view[name] = value;
                }
            }
            (Some("list"), value) => view["selected"] = value,
            (_, value) => view["value"] = value,
        }
        return;
    }
    if let Some(children) = view.get_mut("children").and_then(Value::as_array_mut) {
        for child in children {
            set_value(child, id, value.clone());
        }
    }
}

/// The values of a dialog, by element.
fn values(view: &Element) -> Map<String, Value> {
    let mut values = Map::new();
    view.walk(&mut |element| {
        let value = match element {
            Element::TextInput(input) => json!(input.value),
            Element::Number(number) => json!(number.value),
            Element::Toggle(toggle) => json!(toggle.value),
            Element::Choice(choice) => json!(choice.value),
            Element::Color(color) => json!(color.value),
            Element::Asset(asset) => json!(asset.value),
            Element::SaveAs(save) => json!({ "folder": save.folder, "name": save.name }),
            Element::List(list) => json!(list.selected),
            _ => return,
        };
        values.insert(element.id().to_owned(), value);
    });
    values
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_package_that_is_coming_is_a_question_already() {
        assert!(!Question::None.is_for_a_person());
        assert!(Question::Preparing { what: "a.zip".into(), received: Arc::default(), cancel: Arc::default() }.is_for_a_person());
        assert!(Question::Remove { addon: "acme.sway".into(), name: "Sway".into(), data: 0 }.is_for_a_person());
    }

    #[test]
    fn a_folder_is_asked_the_first_time_and_when_it_is_another() {
        let base = std::env::temp_dir().join(format!("oxide_addon_link_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let store = Store::new(oxide_addon_host::Folders::in_folder(&base.join("user")));
        let [first, second] = ["first", "second"].map(|name| {
            let folder = base.join(name);
            std::fs::create_dir_all(&folder).unwrap();
            let manifest = "id = \"acme.sway\"\nname = \"Sway\"\nversion = \"1.0.0\"\napi = 1\nprogram = \"a.exe\"\nlicense = \"license.txt\"\n";
            std::fs::write(folder.join("Sway.oxideplugin"), manifest).unwrap();
            std::fs::write(folder.join("license.txt"), "be good").unwrap();
            folder
        });
        let asked = Link::ask(&store, &first).unwrap().unwrap();
        assert_eq!((asked.manifest.name.as_str(), asked.license.as_deref(), &asked.instead_of), ("Sway", Some("be good"), &None));
        assert!(store.list().unwrap().is_empty(), "nothing is used before the user accepts");
        assert!(Question::Link(Box::new(asked)).is_for_a_person());
        store.link(&first).unwrap();
        assert!(Link::ask(&store, &first).unwrap().is_none());
        assert_eq!(Link::ask(&store, &second).unwrap().unwrap().instead_of, Some(first));
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_box_follows_its_setting_and_writes_only_what_is_typed() {
        let mut followed = Followed("5".into());
        assert_eq!(followed.left("5"), None, "left as it was");
        assert_eq!(followed.news("5", "8").as_deref(), Some("8"), "set by somebody else");
        assert_eq!(followed.left("8"), None);
        assert_eq!(followed.news("80", "9"), None, "the user is writing");
        assert_eq!(followed.left("80").as_deref(), Some("80"));
        // Out of its limits, and so refused: the box goes back.
        assert_eq!(followed.news("80", "9").as_deref(), Some("9"));
    }

    #[test]
    fn a_dialog_gives_back_what_was_chosen() {
        let mut view = json!({ "type": "column", "children": [
            { "type": "text_input", "id": "name", "label": "Name", "value": "" },
            { "type": "row", "children": [{ "type": "toggle", "id": "loop", "label": "Loop", "value": false }, { "type": "save_as", "id": "to", "folder": "a", "name": "b" }] },
        ] });
        set_value(&mut view, "name", json!("walk"));
        set_value(&mut view, "loop", json!(true));
        set_value(&mut view, "to", json!({ "folder": "clips", "name": "walk" }));
        let values = values(&Element::read(&view).unwrap());
        assert_eq!(Value::Object(values), json!({ "name": "walk", "loop": true, "to": { "folder": "clips", "name": "walk" } }));
    }
}
