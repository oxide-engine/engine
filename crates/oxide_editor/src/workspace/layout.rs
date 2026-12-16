//! The layout saved on disk and the geometry of drops between windows. Nothing
//! here touches GPUI at runtime: it can all be checked with normal tests.

use gpui::{Bounds, Pixels, Point, point, px, size};
use gpui_component::Placement;
use gpui_component::dock::{DockAreaState, PanelInfo, PanelState};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::PathBuf;

/// Changes when the file format is no longer readable by the
/// previous version: a file with another version is ignored.
pub const LAYOUT_VERSION: u32 = 1;
/// Version passed to the `DockArea`s (their internal serialization).
pub const DOCK_VERSION: usize = 1;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LayoutFile {
    pub version: u32,
    pub main: WindowLayout,
    #[serde(default)]
    pub floating: Vec<WindowLayout>,
    /// The open documents, in the order of the bar.
    #[serde(default)]
    pub documents: Vec<SavedDocument>,
}

/// An open document, to reopen at the next start.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SavedDocument {
    /// `asset` (path in the Content) or `tool` (panel name).
    pub kind: String,
    pub key: String,
    /// The window of its own, if it was detached.
    #[serde(default)]
    pub bounds: Option<SavedBounds>,
    #[serde(default)]
    pub active: bool,
    #[serde(default)]
    pub origin: Option<ToolOrigin>,
}

/// Where a tool was in the dock before becoming a document: it
/// returns there when the document closes.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct ToolOrigin {
    /// Another panel of the same tab group, and the position of the tab.
    #[serde(default)]
    pub sibling: Option<String>,
    #[serde(default)]
    pub index: usize,
    /// If it was alone in the group: a panel of the neighboring group, the side
    /// (`left`, `right`, `top`, `bottom`) and the size.
    #[serde(default)]
    pub neighbor: Option<String>,
    #[serde(default)]
    pub placement: Option<String>,
    #[serde(default)]
    pub size: Option<f32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WindowLayout {
    /// Position and size in logical pixels of the screen.
    pub bounds: Option<SavedBounds>,
    #[serde(default)]
    pub maximized: bool,
    pub dock: DockAreaState,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct SavedBounds {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl SavedBounds {
    pub fn from_bounds(bounds: Bounds<Pixels>) -> Self {
        Self {
            x: f32::from(bounds.origin.x),
            y: f32::from(bounds.origin.y),
            width: f32::from(bounds.size.width),
            height: f32::from(bounds.size.height),
        }
    }

    pub fn to_bounds(self) -> Bounds<Pixels> {
        Bounds::new(
            point(px(self.x), px(self.y)),
            size(px(self.width.max(200.)), px(self.height.max(150.))),
        )
    }
}

/// `%APPDATA%\OxideEngine\editor_layout.json`.
pub fn layout_path() -> Option<PathBuf> {
    Some(crate::settings::config_dir()?.join("editor_layout.json"))
}

pub fn read_layout() -> Option<LayoutFile> {
    let path = layout_path()?;
    let text = std::fs::read_to_string(path).ok()?;
    let layout: LayoutFile = serde_json::from_str(&text).ok()?;
    (layout.version == LAYOUT_VERSION).then_some(layout)
}

pub fn write_layout(text: &str) -> std::io::Result<()> {
    let Some(path) = layout_path() else {
        return Ok(());
    };
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // First to a temporary file, then rename: a crash halfway through writing
    // does not leave a truncated layout.
    let temp = path.with_extension("json.tmp");
    std::fs::write(&temp, text)?;
    std::fs::rename(temp, path)
}

/// The names of the panels (leaves) present in a saved tree.
pub fn panel_names(state: &PanelState) -> Vec<String> {
    let mut names = Vec::new();
    collect_names(state, &mut names);
    names
}

fn collect_names(state: &PanelState, out: &mut Vec<String>) {
    match state.info {
        PanelInfo::Panel(_) => out.push(state.panel_name.clone()),
        _ => state.children.iter().for_each(|child| collect_names(child, out)),
    }
}

/// Removes the leaves whose name is already in `seen` (or is not accepted by
/// `known`) and adds to `seen` those that remain. Every panel exists
/// only once: a hand-edited or badly written file must not make it
/// appear in two places.
pub fn dedup_panels(state: &mut PanelState, seen: &mut HashSet<String>, known: &dyn Fn(&str) -> bool) {
    state.children.retain_mut(|child| match child.info {
        PanelInfo::Panel(_) => known(&child.panel_name) && seen.insert(child.panel_name.clone()),
        _ => {
            dedup_panels(child, seen, known);
            !panel_names(child).is_empty()
        }
    });
    // The sizes of a split follow the remaining children.
    if let PanelInfo::Stack { sizes, .. } = &mut state.info {
        sizes.truncate(state.children.len());
    }
}

/// Where a tab dropped over a panel lands: on an edge it creates a
/// split on that side, in the center it joins its tabs (`None`).
pub fn drop_zone(bounds: Bounds<Pixels>, at: Point<Pixels>) -> Option<Placement> {
    let width = f32::from(bounds.size.width).max(1.0);
    let height = f32::from(bounds.size.height).max(1.0);
    let x = (f32::from(at.x - bounds.origin.x) / width).clamp(0.0, 1.0);
    let y = (f32::from(at.y - bounds.origin.y) / height).clamp(0.0, 1.0);
    const EDGE: f32 = 0.25;
    let candidates = [
        (x, Placement::Left),
        (1.0 - x, Placement::Right),
        (y, Placement::Top),
        (1.0 - y, Placement::Bottom),
    ];
    candidates
        .into_iter()
        .filter(|(distance, _)| *distance < EDGE)
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, placement)| placement)
}

/// Moves (and if needed shrinks) a window so that it fits entirely inside
/// the `area`. All in logical pixels.
pub fn fit_inside(bounds: Bounds<Pixels>, area: Bounds<Pixels>) -> Bounds<Pixels> {
    let width = bounds.size.width.min(area.size.width);
    let height = bounds.size.height.min(area.size.height);
    let max_x = area.origin.x + area.size.width - width;
    let max_y = area.origin.y + area.size.height - height;
    let x = bounds.origin.x.max(area.origin.x).min(max_x);
    let y = bounds.origin.y.max(area.origin.y).min(max_y);
    Bounds::new(point(x, y), size(width, height))
}

/// The rectangle to highlight for a drop zone.
pub fn zone_rect(bounds: Bounds<Pixels>, zone: Option<Placement>) -> Bounds<Pixels> {
    let half_w = bounds.size.width / 2.;
    let half_h = bounds.size.height / 2.;
    match zone {
        None => bounds,
        Some(Placement::Left) => Bounds::new(bounds.origin, size(half_w, bounds.size.height)),
        Some(Placement::Right) => Bounds::new(point(bounds.origin.x + half_w, bounds.origin.y), size(half_w, bounds.size.height)),
        Some(Placement::Top) => Bounds::new(bounds.origin, size(bounds.size.width, half_h)),
        Some(Placement::Bottom) => Bounds::new(point(bounds.origin.x, bounds.origin.y + half_h), size(bounds.size.width, half_h)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn leaf(name: &str) -> PanelState {
        PanelState {
            panel_name: name.into(),
            children: vec![],
            info: PanelInfo::Panel(serde_json::Value::Null),
        }
    }

    fn tabs(children: Vec<PanelState>) -> PanelState {
        PanelState {
            panel_name: "TabPanel".into(),
            children,
            info: PanelInfo::tabs(0),
        }
    }

    #[test]
    fn duplicate_and_unknown_panels_are_dropped() {
        let mut first = PanelState {
            panel_name: "StackPanel".into(),
            children: vec![tabs(vec![leaf("a"), leaf("b")]), tabs(vec![leaf("a")]), tabs(vec![leaf("zzz")])],
            info: PanelInfo::stack(vec![px(100.), px(100.), px(100.)], gpui::Axis::Horizontal),
        };
        let mut seen = HashSet::new();
        let known = |name: &str| name != "zzz";
        dedup_panels(&mut first, &mut seen, &known);
        assert_eq!(panel_names(&first), ["a", "b"]);
        assert_eq!(first.children.len(), 1, "groups left empty disappear");
        assert_eq!(first.info.sizes().unwrap().len(), 1);

        let mut second = tabs(vec![leaf("b"), leaf("c")]);
        dedup_panels(&mut second, &mut seen, &known);
        assert_eq!(panel_names(&second), ["c"]);
    }

    #[test]
    fn layout_file_round_trips() {
        let layout = LayoutFile {
            version: LAYOUT_VERSION,
            main: WindowLayout {
                bounds: Some(SavedBounds { x: 10., y: 20., width: 1280., height: 800. }),
                maximized: false,
                dock: DockAreaState {
                    version: Some(DOCK_VERSION),
                    center: tabs(vec![leaf("oxide.viewport")]),
                    ..Default::default()
                },
            },
            documents: Vec::new(),
            floating: vec![],
        };
        let text = serde_json::to_string(&layout).unwrap();
        assert_eq!(serde_json::from_str::<LayoutFile>(&text).unwrap(), layout);
    }

    #[test]
    fn windows_are_kept_inside_the_screen() {
        let screen = Bounds::new(point(px(0.), px(0.)), size(px(1000.), px(800.)));
        // It sticks out to the right and bottom: it is moved.
        let moved = fit_inside(Bounds::new(point(px(900.), px(700.)), size(px(300.), px(200.))), screen);
        assert_eq!(moved, Bounds::new(point(px(700.), px(600.)), size(px(300.), px(200.))));
        // Bigger than the screen: it is shrunk.
        let shrunk = fit_inside(Bounds::new(point(px(-50.), px(10.)), size(px(1200.), px(300.))), screen);
        assert_eq!(shrunk, Bounds::new(point(px(0.), px(10.)), size(px(1000.), px(300.))));
    }

    #[test]
    fn drop_zones_follow_the_nearest_edge() {
        let bounds = Bounds::new(point(px(100.), px(100.)), size(px(400.), px(200.)));
        assert_eq!(drop_zone(bounds, point(px(110.), px(200.))), Some(Placement::Left));
        assert_eq!(drop_zone(bounds, point(px(490.), px(200.))), Some(Placement::Right));
        assert_eq!(drop_zone(bounds, point(px(300.), px(110.))), Some(Placement::Top));
        assert_eq!(drop_zone(bounds, point(px(300.), px(290.))), Some(Placement::Bottom));
        assert_eq!(drop_zone(bounds, point(px(300.), px(200.))), None);
        let right = zone_rect(bounds, Some(Placement::Right));
        assert_eq!(right.origin.x, px(300.));
        assert_eq!(right.size.width, px(200.));
    }
}
