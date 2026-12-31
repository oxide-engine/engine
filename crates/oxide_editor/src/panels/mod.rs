//! The editor panels. Each exists only once: the dock moves it
//! between groups and windows, closing it removes it from the layout but does not destroy it,
//! and the Window menu puts it back.

use gpui::{App, AppContext as _, Bounds, Entity, Global, IntoElement, Pixels, Styled as _, Window, WindowId, canvas};
use gpui_component::dock::{BasePanelView, DockArea, PanelId, panel_handle, register_panel};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

pub mod anim_canvas;
pub mod anim_document;
pub mod anim_edit;
pub mod anim_inspector;
pub mod animation;
pub mod ai_debugger;
pub mod asset_document;
pub mod ui_editor;
pub mod audio_mixer;
pub mod console_variables;
pub mod content_browser;
pub mod details;
pub mod find_in_project;
pub mod import_settings;
pub mod landscape;
pub mod light_controls;
pub mod lights;
pub mod live;
pub mod outputs;
mod log_map;
pub mod outliner;
pub mod output_log;
pub mod particles;
pub mod players;
pub mod profiler;
pub mod reference_viewer;
pub mod render_settings;
pub mod track_timeline;
pub mod vertex_paint;
pub mod water;
pub mod large_world;
pub mod level_settings;
pub mod viewport;

pub use animation::AnimationPanel;
pub use ai_debugger::AiDebuggerPanel;
pub use audio_mixer::AudioMixerPanel;
pub use console_variables::ConsoleVariablesPanel;
pub use vertex_paint::VertexPaintPanel;
pub use water::WaterPanel;
pub use content_browser::ContentBrowserPanel;
pub use details::DetailsPanel;
pub use find_in_project::FindInProjectPanel;
pub use import_settings::ImportSettingsPanel;
pub use landscape::LandscapePanel;
pub use lights::LightsPanel;
pub use live::LivePanel;
pub use outputs::OutputsPanel;
pub use particles::ParticlesPanel;
pub use players::PlayersPanel;
pub use profiler::ProfilerPanel;
pub use reference_viewer::ReferenceViewerPanel;
pub use render_settings::RenderSettingsPanel;
pub use track_timeline::TrackTimelinePanel;
pub use large_world::LargeWorldPanel;
pub use level_settings::LevelSettingsPanel;
pub use outliner::OutlinerPanel;
pub use output_log::{LogView, OutputLogPanel};
pub use viewport::ViewportPanel;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PanelKind {
    Viewport,
    Outliner,
    Details,
    OutputLog,
    ContentBrowser,
    ImportSettings,
    RenderSettings,
    Lights,
    AudioMixer,
    Particles,
    Profiler,
    Animation,
    Landscape,
    ConsoleVariables,
    ReferenceViewer,
    Live,
    Outputs,
    FindInProject,
    TrackTimeline,
    LevelSettings,
    Water,
    VertexPaint,
    Players,
    AiDebugger,
    LargeWorld,
    /// Of an add-on, that describes it as data (`addons`).
    Addon(&'static AddonPanelDef),
}

/// A panel of an add-on. Two with the same name are the same panel.
#[derive(Debug, Clone, Copy)]
pub struct AddonPanelDef {
    /// `<add-on>/<panel>`, in the saved layouts.
    pub name: &'static str,
    pub title: &'static str,
    pub icon: &'static str,
    pub addon: &'static str,
    pub panel: &'static str,
    pub place: oxide_protocol::addon::Place,
    /// Of an add-on that is on, and has it. The others are only names in a saved layout.
    pub on: bool,
}

impl PartialEq for AddonPanelDef {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
    }
}

impl Eq for AddonPanelDef {}

impl std::hash::Hash for AddonPanelDef {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.name.hash(state);
    }
}

impl PanelKind {
    /// Those of the editor.
    pub const OWN: [PanelKind; 25] = [
        Self::Viewport,
        Self::Outliner,
        Self::Details,
        Self::OutputLog,
        Self::ContentBrowser,
        Self::ImportSettings,
        Self::RenderSettings,
        Self::Lights,
        Self::AudioMixer,
        Self::Particles,
        Self::Profiler,
        Self::Animation,
        Self::Landscape,
        Self::ConsoleVariables,
        Self::ReferenceViewer,
        Self::Live,
        Self::Outputs,
        Self::FindInProject,
        Self::TrackTimeline,
        Self::LevelSettings,
        Self::Water,
        Self::VertexPaint,
        Self::Players,
        Self::AiDebugger,
        Self::LargeWorld,
    ];

    /// Those of the editor, then those of the add-ons.
    pub fn all() -> impl Iterator<Item = PanelKind> {
        Self::OWN.into_iter().chain(Self::of_addons(false))
    }

    /// `on`: only those that can be used now.
    pub fn of_addons(on: bool) -> impl Iterator<Item = PanelKind> {
        crate::addons::panel_defs().into_iter().filter(move |def| def.on || !on).map(PanelKind::Addon)
    }

    /// Name in the saved layout. Once chosen it never changes.
    pub fn name(self) -> &'static str {
        match self {
            Self::Viewport => "oxide.viewport",
            Self::Outliner => "oxide.outliner",
            Self::Details => "oxide.details",
            Self::OutputLog => "oxide.output_log",
            Self::ContentBrowser => "oxide.content_browser",
            Self::ImportSettings => "oxide.import_settings",
            Self::RenderSettings => "oxide.render_settings",
            Self::Lights => "oxide.lights",
            Self::AudioMixer => "oxide.audio_mixer",
            Self::Particles => "oxide.particles",
            Self::Profiler => "oxide.profiler",
            Self::Animation => "oxide.animation",
            Self::Landscape => "oxide.landscape",
            Self::ConsoleVariables => "oxide.console_variables",
            Self::ReferenceViewer => "oxide.reference_viewer",
            Self::Live => "oxide.live",
            Self::Outputs => "oxide.outputs",
            Self::FindInProject => "oxide.find_in_project",
            Self::TrackTimeline => "oxide.track_timeline",
            Self::LevelSettings => "oxide.level_settings",
            Self::Water => "oxide.water",
            Self::VertexPaint => "oxide.vertex_paint",
            Self::Players => "oxide.players",
            Self::AiDebugger => "oxide.ai_debugger",
            Self::LargeWorld => "oxide.large_world",
            Self::Addon(def) => def.name,
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Viewport => "Viewport",
            Self::Outliner => "Outliner",
            Self::Details => "Details",
            Self::OutputLog => "Output Log",
            Self::ContentBrowser => "Content Browser",
            Self::ImportSettings => "Import Settings",
            Self::RenderSettings => "Render Settings",
            Self::Lights => "Lights",
            Self::AudioMixer => "Audio Mixer",
            Self::Particles => "Particles",
            Self::Profiler => "Profiler",
            Self::Animation => "Animation",
            Self::Landscape => "Landscape",
            Self::ConsoleVariables => "Console Variables",
            Self::ReferenceViewer => "Reference Viewer",
            Self::Live => "Live",
            Self::Outputs => "Outputs",
            Self::FindInProject => "Find in Project",
            Self::TrackTimeline => "Track Timeline",
            Self::LevelSettings => "Level Settings",
            Self::Water => "Water",
            Self::VertexPaint => "Vertex Paint",
            Self::Players => "Players",
            Self::AiDebugger => "AI Debugger",
            Self::LargeWorld => "Large World",
            Self::Addon(def) => def.title,
        }
    }

    /// The panel icon (tabs, Window menu), from `icons.rs`.
    pub fn icon(self) -> &'static str {
        match self {
            Self::Viewport => "viewport",
            Self::Outliner => "outliner",
            Self::Details => "details",
            Self::OutputLog => "output-log",
            Self::ContentBrowser => "content-browser",
            Self::ImportSettings => "import-settings",
            Self::RenderSettings => "render-settings",
            Self::Lights => "light-point",
            Self::AudioMixer => "audio-mixer",
            Self::Particles => "particles",
            Self::Profiler => "profiler",
            Self::Animation => "animation",
            Self::Landscape => "terrain",
            Self::ConsoleVariables => "console-variables",
            Self::ReferenceViewer => "references",
            Self::Live => "live",
            Self::Outputs => "outputs",
            Self::FindInProject => "find-in-project",
            Self::TrackTimeline => "track-timeline",
            Self::LevelSettings => "level-settings",
            Self::Water => "water-ocean",
            Self::VertexPaint => "vertex-paint",
            Self::Players => "players",
            Self::AiDebugger => "ai-debugger",
            Self::LargeWorld => "large-world",
            Self::Addon(def) => def.icon,
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::all().find(|kind| kind.name() == name)
    }
}

/// The panels, created once at startup.
pub struct Panels {
    pub viewport: Entity<ViewportPanel>,
    pub outliner: Entity<OutlinerPanel>,
    pub details: Entity<DetailsPanel>,
    pub output_log: Entity<OutputLogPanel>,
    pub content_browser: Entity<ContentBrowserPanel>,
    pub import_settings: Entity<ImportSettingsPanel>,
    pub render_settings: Entity<RenderSettingsPanel>,
    pub lights: Entity<LightsPanel>,
    pub audio_mixer: Entity<AudioMixerPanel>,
    pub particles: Entity<ParticlesPanel>,
    pub profiler: Entity<ProfilerPanel>,
    pub animation: Entity<AnimationPanel>,
    pub landscape: Entity<LandscapePanel>,
    pub console_variables: Entity<ConsoleVariablesPanel>,
    pub reference_viewer: Entity<ReferenceViewerPanel>,
    pub live: Entity<LivePanel>,
    pub outputs: Entity<OutputsPanel>,
    pub find_in_project: Entity<FindInProjectPanel>,
    pub track_timeline: Entity<TrackTimelinePanel>,
    pub level_settings: Entity<LevelSettingsPanel>,
    pub water: Entity<WaterPanel>,
    pub vertex_paint: Entity<VertexPaintPanel>,
    pub players: Entity<PlayersPanel>,
    pub ai_debugger: Entity<AiDebuggerPanel>,
    pub large_world: Entity<LargeWorldPanel>,
}

impl Global for Panels {}

impl Panels {
    pub fn init(cx: &mut App) {
        let panels = Panels {
            viewport: cx.new(ViewportPanel::new),
            outliner: cx.new(OutlinerPanel::new),
            details: cx.new(DetailsPanel::new),
            output_log: cx.new(OutputLogPanel::new),
            content_browser: cx.new(ContentBrowserPanel::new),
            import_settings: cx.new(ImportSettingsPanel::new),
            render_settings: cx.new(RenderSettingsPanel::new),
            lights: cx.new(LightsPanel::new),
            audio_mixer: cx.new(AudioMixerPanel::new),
            particles: cx.new(ParticlesPanel::new),
            profiler: cx.new(ProfilerPanel::new),
            animation: cx.new(AnimationPanel::new),
            landscape: cx.new(LandscapePanel::new),
            console_variables: cx.new(ConsoleVariablesPanel::new),
            reference_viewer: cx.new(ReferenceViewerPanel::new),
            live: cx.new(LivePanel::new),
            outputs: cx.new(OutputsPanel::new),
            find_in_project: cx.new(FindInProjectPanel::new),
            track_timeline: cx.new(TrackTimelinePanel::new),
            level_settings: cx.new(LevelSettingsPanel::new),
            water: cx.new(WaterPanel::new),
            vertex_paint: cx.new(VertexPaintPanel::new),
            players: cx.new(PlayersPanel::new),
            ai_debugger: cx.new(AiDebuggerPanel::new),
            large_world: cx.new(LargeWorldPanel::new),
        };
        cx.set_global(panels);
        cx.set_global(PanelBounds::default());
        // The dock rebuilds the panels of a saved layout by name: here
        // the "constructor" always returns the one instance.
        asset_document::register(cx);
        ui_editor::register(cx);
        for kind in PanelKind::OWN {
            register_panel(cx, kind.name(), move |_, _, cx| Panels::handle(kind, cx));
        }
    }

    pub fn handle(kind: PanelKind, cx: &App) -> Arc<dyn BasePanelView> {
        let panels = cx.global::<Panels>();
        match kind {
            PanelKind::Viewport => panel_handle(panels.viewport.clone()),
            PanelKind::Outliner => panel_handle(panels.outliner.clone()),
            PanelKind::Details => panel_handle(panels.details.clone()),
            PanelKind::OutputLog => panel_handle(panels.output_log.clone()),
            PanelKind::ContentBrowser => panel_handle(panels.content_browser.clone()),
            PanelKind::ImportSettings => panel_handle(panels.import_settings.clone()),
            PanelKind::RenderSettings => panel_handle(panels.render_settings.clone()),
            PanelKind::Lights => panel_handle(panels.lights.clone()),
            PanelKind::AudioMixer => panel_handle(panels.audio_mixer.clone()),
            PanelKind::Particles => panel_handle(panels.particles.clone()),
            PanelKind::Profiler => panel_handle(panels.profiler.clone()),
            PanelKind::Animation => panel_handle(panels.animation.clone()),
            PanelKind::Landscape => panel_handle(panels.landscape.clone()),
            PanelKind::ConsoleVariables => panel_handle(panels.console_variables.clone()),
            PanelKind::ReferenceViewer => panel_handle(panels.reference_viewer.clone()),
            PanelKind::Live => panel_handle(panels.live.clone()),
            PanelKind::Outputs => panel_handle(panels.outputs.clone()),
            PanelKind::FindInProject => panel_handle(panels.find_in_project.clone()),
            PanelKind::TrackTimeline => panel_handle(panels.track_timeline.clone()),
            PanelKind::LevelSettings => panel_handle(panels.level_settings.clone()),
            PanelKind::Water => panel_handle(panels.water.clone()),
            PanelKind::VertexPaint => panel_handle(panels.vertex_paint.clone()),
            PanelKind::Players => panel_handle(panels.players.clone()),
            PanelKind::AiDebugger => panel_handle(panels.ai_debugger.clone()),
            PanelKind::LargeWorld => panel_handle(panels.large_world.clone()),
            PanelKind::Addon(def) => panel_handle(crate::addons::panel_entity(def, cx)),
        }
    }

    pub fn id(kind: PanelKind, cx: &App) -> PanelId {
        let panels = cx.global::<Panels>();
        let entity_id = match kind {
            PanelKind::Viewport => panels.viewport.entity_id(),
            PanelKind::Outliner => panels.outliner.entity_id(),
            PanelKind::Details => panels.details.entity_id(),
            PanelKind::OutputLog => panels.output_log.entity_id(),
            PanelKind::ContentBrowser => panels.content_browser.entity_id(),
            PanelKind::ImportSettings => panels.import_settings.entity_id(),
            PanelKind::RenderSettings => panels.render_settings.entity_id(),
            PanelKind::Lights => panels.lights.entity_id(),
            PanelKind::AudioMixer => panels.audio_mixer.entity_id(),
            PanelKind::Particles => panels.particles.entity_id(),
            PanelKind::Profiler => panels.profiler.entity_id(),
            PanelKind::Animation => panels.animation.entity_id(),
            PanelKind::Landscape => panels.landscape.entity_id(),
            PanelKind::ConsoleVariables => panels.console_variables.entity_id(),
            PanelKind::ReferenceViewer => panels.reference_viewer.entity_id(),
            PanelKind::Live => panels.live.entity_id(),
            PanelKind::Outputs => panels.outputs.entity_id(),
            PanelKind::FindInProject => panels.find_in_project.entity_id(),
            PanelKind::TrackTimeline => panels.track_timeline.entity_id(),
            PanelKind::LevelSettings => panels.level_settings.entity_id(),
            PanelKind::Water => panels.water.entity_id(),
            PanelKind::VertexPaint => panels.vertex_paint.entity_id(),
            PanelKind::Players => panels.players.entity_id(),
            PanelKind::AiDebugger => panels.ai_debugger.entity_id(),
            PanelKind::LargeWorld => panels.large_world.entity_id(),
            PanelKind::Addon(def) => crate::addons::panel_entity(def, cx).entity_id(),
        };
        PanelId::from(entity_id)
    }

    pub fn kind_of(id: PanelId, cx: &App) -> Option<PanelKind> {
        PanelKind::all().find(|kind| Self::id(*kind, cx) == id)
    }

    /// Removes the panel from an area (which notifies it of the removal).
    pub fn remove_from(kind: PanelKind, area: &mut DockArea, window: &mut Window, cx: &mut gpui::Context<DockArea>) {
        let panels = cx.global::<Panels>();
        match kind {
            PanelKind::Viewport => {
                let panel = panels.viewport.clone();
                area.remove_panel(panel, window, cx)
            }
            PanelKind::Outliner => {
                let panel = panels.outliner.clone();
                area.remove_panel(panel, window, cx)
            }
            PanelKind::Details => {
                let panel = panels.details.clone();
                area.remove_panel(panel, window, cx)
            }
            PanelKind::OutputLog => {
                let panel = panels.output_log.clone();
                area.remove_panel(panel, window, cx)
            }
            PanelKind::ContentBrowser => {
                let panel = panels.content_browser.clone();
                area.remove_panel(panel, window, cx)
            }
            PanelKind::ImportSettings => {
                let panel = panels.import_settings.clone();
                area.remove_panel(panel, window, cx)
            }
            PanelKind::RenderSettings => {
                let panel = panels.render_settings.clone();
                area.remove_panel(panel, window, cx)
            }
            PanelKind::Lights => {
                let panel = panels.lights.clone();
                area.remove_panel(panel, window, cx)
            }
            PanelKind::AudioMixer => {
                let panel = panels.audio_mixer.clone();
                area.remove_panel(panel, window, cx)
            }
            PanelKind::Particles => {
                let panel = panels.particles.clone();
                area.remove_panel(panel, window, cx)
            }
            PanelKind::Profiler => {
                let panel = panels.profiler.clone();
                area.remove_panel(panel, window, cx)
            }
            PanelKind::Animation => {
                let panel = panels.animation.clone();
                area.remove_panel(panel, window, cx)
            }
            PanelKind::Landscape => {
                let panel = panels.landscape.clone();
                area.remove_panel(panel, window, cx)
            }
            PanelKind::ConsoleVariables => {
                let panel = panels.console_variables.clone();
                area.remove_panel(panel, window, cx)
            }
            PanelKind::ReferenceViewer => {
                let panel = panels.reference_viewer.clone();
                area.remove_panel(panel, window, cx)
            }
            PanelKind::Live => {
                let panel = panels.live.clone();
                area.remove_panel(panel, window, cx)
            }
            PanelKind::Outputs => {
                let panel = panels.outputs.clone();
                area.remove_panel(panel, window, cx)
            }
            PanelKind::FindInProject => {
                let panel = panels.find_in_project.clone();
                area.remove_panel(panel, window, cx)
            }
            PanelKind::TrackTimeline => {
                let panel = panels.track_timeline.clone();
                area.remove_panel(panel, window, cx)
            }
            PanelKind::LevelSettings => {
                let panel = panels.level_settings.clone();
                area.remove_panel(panel, window, cx)
            }
            PanelKind::Water => {
                let panel = panels.water.clone();
                area.remove_panel(panel, window, cx)
            }
            PanelKind::VertexPaint => {
                let panel = panels.vertex_paint.clone();
                area.remove_panel(panel, window, cx)
            }
            PanelKind::Players => {
                let panel = panels.players.clone();
                area.remove_panel(panel, window, cx)
            }
            PanelKind::AiDebugger => {
                let panel = panels.ai_debugger.clone();
                area.remove_panel(panel, window, cx)
            }
            PanelKind::LargeWorld => {
                let panel = panels.large_world.clone();
                area.remove_panel(panel, window, cx)
            }
            PanelKind::Addon(def) => {
                let panel = crate::addons::panel_entity(def, cx);
                area.remove_panel(panel, window, cx)
            }
        }
    }
}

/// Where the content of each panel was last drawn.
/// It is used to tell which panel a tab dragged from another
/// window lands on (GPUI does not deliver the drag to the destination window).
#[derive(Default)]
pub struct PanelBounds {
    entries: HashMap<PanelKind, (WindowId, Bounds<Pixels>, Instant)>,
}

impl Global for PanelBounds {}

impl PanelBounds {
    /// The most recently drawn panel under `point` in the window
    /// `window`. Inactive tabs are not drawn, so the visible
    /// one of the group wins.
    pub fn panel_at(cx: &App, window: WindowId, point: gpui::Point<Pixels>) -> Option<(PanelKind, Bounds<Pixels>)> {
        cx.global::<PanelBounds>()
            .entries
            .iter()
            .filter(|(_, (id, bounds, _))| *id == window && bounds.contains(&point))
            .max_by_key(|(_, (_, _, at))| *at)
            .map(|(kind, (_, bounds, _))| (*kind, *bounds))
    }

    pub fn of(cx: &App, kind: PanelKind) -> Option<(WindowId, Bounds<Pixels>)> {
        cx.global::<PanelBounds>().entries.get(&kind).map(|(window, bounds, _)| (*window, *bounds))
    }
}

/// The last read from the game did not arrive (slow or busy game): the
/// panel still shows the last valid state and retries by itself.
pub fn stale_badge() -> impl IntoElement {
    use gpui::{ParentElement as _, StatefulInteractiveElement as _, InteractiveElement as _};
    gpui::div()
        .id("stale-badge")
        .px_2()
        .py(gpui::px(1.))
        .text_xs()
        .text_color(gpui::rgb(crate::ui::TEXT_DIM))
        .child(crate::i18n::tr("Updating…"))
        .tooltip(crate::ui::tooltip(crate::i18n::tr(
            "The level is busy: the values shown are the last ones read.",
        )))
}

/// Invisible element that records the bounds of the panel that contains it.
pub fn bounds_tracker(kind: PanelKind) -> impl IntoElement {
    canvas(
        move |bounds, window, cx| {
            let window_id = window.window_handle().window_id();
            cx.global_mut::<PanelBounds>()
                .entries
                .insert(kind, (window_id, bounds, Instant::now()));
        },
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// Implements the presentation part shared by all panels.
macro_rules! panel_presentation {
    ($ty:ty, $kind:expr) => {
        impl gpui::EventEmitter<gpui_component::dock::PanelEvent> for $ty {}

        impl gpui::Focusable for $ty {
            fn focus_handle(&self, _: &gpui::App) -> gpui::FocusHandle {
                self.focus.clone()
            }
        }

        impl gpui_component::dock::Panel for $ty {
            fn tab_name(&self, _: &gpui::App) -> Option<gpui::SharedString> {
                Some($kind.title().into())
            }

            fn title(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
                $kind.title()
            }

            fn dropdown_menu(
                &mut self,
                menu: gpui_component::menu::PopupMenu,
                _: &mut gpui::Window,
                _: &mut gpui::Context<Self>,
            ) -> gpui_component::menu::PopupMenu {
                // A tool can become a top-level
                // document, next to the scene.
                let kind = $kind;
                if kind == crate::panels::PanelKind::Viewport {
                    return menu;
                }
                menu.separator().item(
                    gpui_component::menu::PopupMenuItem::new(crate::i18n::tr("Open as Document")).on_click(move |_, _, cx| {
                        let workspace = crate::workspace::Workspace::global(cx);
                        cx.defer(move |cx| {
                            workspace.update(cx, |workspace, cx| {
                                workspace.open_tool_document(kind, cx);
                            })
                        });
                    }),
                )
            }

            fn inner_padding(&self, _: &gpui::App) -> bool {
                false
            }
        }
    };
}

pub(crate) use panel_presentation;
