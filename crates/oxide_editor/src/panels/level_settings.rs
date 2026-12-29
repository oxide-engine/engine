//! Level Settings, as the World Settings of another engine: what belongs to the open
//! level rather than to one of its objects.
//!
//! - Music: the `LevelMusic` of the level's settings entity, edited as in
//!   Details (the entity itself is not in the Outliner: its Level row opens
//!   this panel).
//! - Scripts: what runs in this level without being on an object (Tarsia
//!   systems, `@persistent` patches, the level patches it chooses) and the
//!   scripts its objects run.
//!
//! The patches come from the game (`oxide.live.state`, about once a second
//! while the panel is drawn); the declarations from the `.ox` files
//! ([`crate::level_scripts`]).

use super::{DetailsPanel, PanelKind, bounds_tracker, panel_presentation};
use crate::i18n::{tr, trf};
use crate::icons::EntityIcon;
use crate::level_scripts::{self, ItemKind};
use crate::session::Session;
use crate::ui;
use gpui::{App, Context, Entity, FocusHandle, Render, SharedString, Window, div, prelude::*, px, rgb};
use gpui_component::Sizable as _;
use gpui_component::dock::BasePanel;
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::switch::Switch;
use oxide_protocol::editing::EntityKind;
use oxide_protocol::live::{self as live, LiveState};
use std::time::{Duration, Instant};

/// How often the patches are read from the game.
const REFRESH: Duration = Duration::from_millis(1000);

pub struct LevelSettingsPanel {
    focus: FocusHandle,
    music: Entity<DetailsPanel>,
    state: Option<LiveState>,
    /// The game has no Live module: no patches to show.
    without_live: bool,
    in_flight: bool,
    last: Option<Instant>,
}

/// The entity that holds the level's settings, if the level has one.
pub fn settings_entity(cx: &App) -> Option<u64> {
    Session::global(cx).read(cx).entities.iter().find(|row| row.kinds.contains(&EntityIcon::LevelSettings)).map(|row| row.id)
}

/// The name of the open level (`night_away` for `levels/night_away.scn.ron`).
pub fn level_name(cx: &App) -> Option<String> {
    let path = Session::global(cx).read(cx).scene_path.clone()?;
    let file = path.file_name()?.to_string_lossy().to_string();
    Some(file.strip_suffix(".scn.ron").unwrap_or(&file).to_owned())
}

/// Shows the panel (Window › Level Settings, the Level row of the Outliner).
pub fn show(cx: &mut App) {
    if let Some(workspace) = crate::workspace::Workspace::try_global(cx) {
        workspace.update(cx, |workspace, cx| workspace.show_panel(PanelKind::LevelSettings, cx));
    }
}

impl LevelSettingsPanel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let session = Session::global(cx);
        cx.observe(&session, |_, _, cx| cx.notify()).detach();
        let music = cx.new(|cx| DetailsPanel::pinned(&[live::LEVEL_MUSIC_COMPONENT], tr("This level has no music of its own."), cx));
        Self { focus: cx.focus_handle(), music, state: None, without_live: false, in_flight: false, last: None }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.without_live || self.in_flight || self.last.is_some_and(|t| t.elapsed() < REFRESH) {
            return;
        }
        let Some(client) = Session::global(cx).read(cx).client() else {
            self.state = None;
            return;
        };
        self.in_flight = true;
        self.last = Some(Instant::now());
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { client.call(live::methods::STATE, None).and_then(|value| Ok(serde_json::from_value::<LiveState>(value)?)) })
                .await;
            this.update(cx, |this, cx| {
                this.in_flight = false;
                match result {
                    Ok(state) => this.state = Some(state),
                    Err(err) => {
                        let text = format!("{err:#}");
                        if text.contains("not found") || text.contains("Method") {
                            this.without_live = true;
                            this.state = None;
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(REFRESH).await;
            this.update(cx, |_, cx| cx.notify()).ok();
        })
        .detach();
    }

    /// Creates the settings entity (or adds the music to it).
    fn add_music(&mut self, entity: Option<u64>, cx: &mut Context<Self>) {
        Session::global(cx).update(cx, |session, cx| match entity {
            Some(entity) => session.add_component(entity, live::LEVEL_MUSIC_COMPONENT.to_owned(), cx),
            None => session.create_entity(EntityKind::LevelSettings, None, None, cx),
        });
    }
}

panel_presentation!(LevelSettingsPanel, PanelKind::LevelSettings);

impl BasePanel for LevelSettingsPanel {
    fn panel_name(&self) -> &'static str {
        PanelKind::LevelSettings.name()
    }
}

/// The title of a section: bold white on a lighter band, as in the Live panel.
fn section(title: SharedString) -> gpui::Div {
    div()
        .mt_3()
        .px_2()
        .py(px(3.))
        .bg(rgb(ui::SECTION_BG))
        .border_t_1()
        .border_b_1()
        .border_color(rgb(0x3a3a3a))
        .text_xs()
        .font_weight(gpui::FontWeight::BOLD)
        .text_color(rgb(0xffffff))
        .child(title)
}

fn badge(text: SharedString, color: u32) -> gpui::Div {
    div().px_1().rounded(px(3.)).border_1().border_color(rgb(ui::BORDER)).text_xs().text_color(rgb(color)).child(text)
}

/// A row for a declaration: icon, name, what it is, its file (a click opens it).
fn item_row(id: SharedString, icon: &'static str, color: u32, name: String, path: String, doc: Option<String>) -> gpui::Stateful<gpui::Div> {
    let open = path.clone();
    div()
        .id(id)
        .flex()
        .items_center()
        .gap_2()
        .px_2()
        .min_h(px(22.))
        .text_sm()
        .cursor_pointer()
        .hover(|style| style.bg(rgb(ui::ROW_HOVER)))
        .child(crate::icons::icon(icon, color, 13.))
        .child(name)
        .children(doc.map(|doc| div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis().text_xs().text_color(rgb(ui::TEXT_DIM)).child(doc)))
        .child(div().flex_1())
        .child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(path))
        .tooltip(ui::tooltip(tr("Open the script")))
        .on_click(move |_, _, cx| {
            let path = open.clone();
            if let Some(workspace) = crate::workspace::Workspace::try_global(cx) {
                workspace.update(cx, |workspace, cx| {
                    workspace.open_asset_document(path, cx);
                });
            }
        })
}

impl Render for LevelSettingsPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.refresh(cx);
        let connected = Session::global(cx).read(cx).client().is_some();
        let entity = settings_entity(cx);
        self.music.update(cx, |music, cx| music.set_pinned_entity(entity, cx));
        let level = level_name(cx).unwrap_or_else(|| tr("Untitled level").to_string());

        let header = div()
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .py_2()
            .bg(rgb(ui::HEADER_BG))
            .border_b_1()
            .border_color(rgb(ui::BORDER))
            .child(crate::icons::icon("level-settings", crate::icons::SCENE_COLOR, 16.))
            .child(div().text_sm().font_weight(gpui::FontWeight::BOLD).text_color(rgb(crate::icons::SCENE_COLOR)).child(level))
            .children(Session::global(cx).read(cx).scene_path.as_ref().map(|path| {
                div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis().text_xs().text_color(rgb(ui::TEXT_DIM)).child(path.display().to_string())
            }));

        if !connected {
            return div()
                .track_focus(&self.focus)
                .size_full()
                .flex()
                .flex_col()
                .bg(rgb(ui::PANEL_BG))
                .text_color(rgb(ui::TEXT))
                .child(bounds_tracker(PanelKind::LevelSettings))
                .child(header)
                .child(div().p_3().text_sm().text_color(rgb(ui::TEXT_DIM)).child(tr("Loading level…")));
        }

        let mut body = div().id("level-settings-body").size_full().flex().flex_col().pb_3();

        // Large World.
        let large = super::large_world::settings_entity(cx).is_some();
        body = body.child(section(tr("Large World"))).child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .pt_2()
                .child(
                    Switch::new("level-large-world")
                        .checked(large)
                        .label(tr("Load only what is around the player"))
                        .small()
                        .tooltip(tr("For levels of kilometres, with many thousands of objects. On disk the level becomes many small files, at the next save"))
                        .on_click(|checked: &bool, _, cx| if *checked { super::large_world::turn_on(cx) } else { super::large_world::turn_off(cx) }),
                )
                .child(div().flex_1())
                .children(super::large_world::loaded_text(cx).filter(|_| large).map(|text| div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(text)))
                .child(ui::icon_button("level-large-world-map", "large-world", Some(tr("Map")), false, |_, _, cx| super::large_world::show(cx)).tooltip(ui::tooltip(tr("The level seen from above, with what of it is loaded")))),
        );

        // Music.
        let has_music = Session::global(cx).read(cx).entities.iter().any(|row| Some(row.id) == entity) && self.music_present(cx);
        body = body.child(section(tr("Music")));
        if has_music {
            body = body.child(div().px_1().child(self.music.clone()));
        } else {
            body = body.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .pt_2()
                    .text_xs()
                    .text_color(rgb(ui::TEXT_DIM))
                    .child(tr("No music of its own: what plays goes on when this level opens."))
                    .child(div().flex_1())
                    .child(
                        ui::icon_button("level-add-music", "audio", Some(tr("Add Level Music")), false, cx.listener(move |this, _, _, cx| this.add_music(entity, cx)))
                            .tooltip(ui::tooltip(tr("A track that starts when this level does, crossfading from what plays"))),
                    ),
            );
        }

        // What runs here without being on an object.
        let items = level_scripts::scan(cx);
        let systems: Vec<_> = items.iter().filter(|item| item.kind == ItemKind::System).cloned().collect();
        body = body.child(section(tr("Runs in every level")));
        let mut always = 0;
        for item in &systems {
            always += 1;
            body = body.child(
                item_row(SharedString::from(format!("level-system-{}", item.name)), "code", crate::icons::SCRIPT_COLOR, item.name.clone(), item.path.clone(), item.doc.clone())
                    .child(badge(tr("system"), ui::TEXT_DIM)),
            );
        }
        let patches = self.state.as_ref().map(|state| state.patches.clone()).unwrap_or_default();
        for patch in patches.iter().filter(|patch| patch.persistent) {
            always += 1;
            let doc = items.iter().find(|item| item.name == patch.name).and_then(|item| item.doc.clone());
            body = body.child(
                item_row(SharedString::from(format!("level-persistent-{}", patch.name)), "live", 0x4fc3f7, patch.name.clone(), patch.script.clone(), doc)
                    .child(badge(tr("persistent patch"), ui::TEXT_DIM)),
            );
        }
        if always == 0 {
            body = body.child(div().px_2().pt_1().text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr("No Tarsia systems or persistent patches in the project.")));
        }

        // The level patches: all of them, or the ones this level chooses.
        if !self.without_live {
            let level_patches: Vec<_> = patches.iter().filter(|patch| !patch.persistent).cloned().collect();
            body = body.child(section(tr("Level patches")));
            if level_patches.is_empty() {
                body = body.child(div().px_2().pt_1().text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr("No level patches in the project.")));
            } else {
                let every = self.state.as_ref().and_then(|state| state.level_patches.as_ref()).is_none_or(|chosen| chosen.patches.is_empty());
                let names: Vec<String> = level_patches.iter().map(|patch| patch.name.clone()).collect();
                body = body.child(
                    div().px_2().pt_2().child(
                        Switch::new("level-every-patch")
                            .checked(every)
                            .label(tr("Every patch runs in this level"))
                            .small()
                            .tooltip(tr("On: every level patch runs here. Off: choose them below (saved with the level)"))
                            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                let list = if *checked { Vec::new() } else { names.clone() };
                                Session::global(cx).update(cx, |session, cx| session.set_level_patches(list, cx));
                                this.last = None;
                            })),
                    ),
                );
                let chosen: Vec<String> = level_patches.iter().filter(|patch| patch.in_level).map(|patch| patch.name.clone()).collect();
                for patch in &level_patches {
                    let doc = items.iter().find(|item| item.name == patch.name).and_then(|item| item.doc.clone());
                    let in_level = patch.in_level;
                    let (name, chosen) = (patch.name.clone(), chosen.clone());
                    let mut row = item_row(SharedString::from(format!("level-patch-{}", patch.name)), "live", if in_level { 0x4fc3f7 } else { ui::TEXT_DIM }, patch.name.clone(), patch.script.clone(), doc);
                    if !every {
                        row = row.child(
                            Switch::new(SharedString::from(format!("level-patch-in-{}", patch.name)))
                                .checked(in_level)
                                .xsmall()
                                .tooltip(if in_level { tr("Runs in this level: switch off to leave it out") } else { tr("Not in this level: switch on to run it here") })
                                .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                    let mut list: Vec<String> = chosen.iter().filter(|other| **other != name).cloned().collect();
                                    if *checked {
                                        list.push(name.clone());
                                    }
                                    list.sort();
                                    if list.is_empty() {
                                        crate::toasts::Toast::info(tr("A level runs at least one level patch: switch on \"Every patch runs in this level\" to run them all.")).show(cx);
                                        return;
                                    }
                                    Session::global(cx).update(cx, |session, cx| session.set_level_patches(list, cx));
                                    this.last = None;
                                })),
                        );
                    }
                    body = body.child(row);
                }
            }
        }

        // The scripts on the objects of the level.
        let mut attached: Vec<(String, Vec<(u64, String)>)> = Vec::new();
        for row in Session::global(cx).read(cx).entities.iter() {
            let Some(script) = row.script.clone() else { continue };
            let script = script.trim_start_matches('/').to_owned();
            let name = row.name.clone().unwrap_or_else(|| format!("Entity {}", row.id));
            match attached.iter_mut().find(|(path, _)| *path == script) {
                Some((_, entities)) => entities.push((row.id, name)),
                None => attached.push((script, vec![(row.id, name)])),
            }
        }
        attached.sort_by(|a, b| a.0.cmp(&b.0));
        body = body.child(section(tr("Scripts on objects of this level")));
        if attached.is_empty() {
            body = body.child(div().px_2().pt_1().text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr("No object of this level runs a script.")));
        }
        for (index, (path, entities)) in attached.into_iter().enumerate() {
            let first = entities.first().map(|(id, _)| *id);
            let names: Vec<String> = entities.into_iter().map(|(_, name)| name).collect();
            body = body.child(
                item_row(SharedString::from(format!("level-attached-{index}")), "script", crate::icons::SCRIPT_COLOR, path.rsplit('/').next().unwrap_or(&path).trim_end_matches(".ox").to_owned(), path.clone(), None).child(
                    div()
                        .id(SharedString::from(format!("level-attached-on-{index}")))
                        .text_xs()
                        .text_color(rgb(ui::TEXT_DIM))
                        .child(trf("on {names}", &[("names", &names.join(", "))]))
                        .tooltip(ui::tooltip(tr("Select the object in the Outliner")))
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            if let Some(entity) = first {
                                super::OutlinerPanel::reveal(entity, cx);
                            }
                        }),
                ),
            );
        }

        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(ui::PANEL_BG))
            .text_color(rgb(ui::TEXT))
            .child(bounds_tracker(PanelKind::LevelSettings))
            .child(header)
            .child(div().flex().flex_1().min_h(px(0.)).child(body.pr(px(14.)).overflow_y_scrollbar()))
    }
}

impl LevelSettingsPanel {
    /// The settings entity has a `LevelMusic` (it may hold only the level
    /// patches).
    fn music_present(&self, cx: &App) -> bool {
        self.music.read(cx).pinned_has_data()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_level_entity_kind_has_a_key() {
        assert_eq!(EntityKind::from_key("level_settings"), Some(EntityKind::LevelSettings));
    }
}
