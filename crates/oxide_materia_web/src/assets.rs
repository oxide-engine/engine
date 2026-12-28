//! What the desktop editor takes from its own resources: the icons the view uses and the
//! font. There are no fonts of the system here.

use gpui::{AssetSource, Result, SharedString};
use oxide_materia::icons::PREFIX;
use std::borrow::Cow;

pub const FONT: &str = "Lato";

pub fn fonts() -> Vec<Cow<'static, [u8]>> {
    vec![
        include_bytes!("../../oxide_editor/assets/fonts/Lato-Regular.ttf").as_slice().into(),
        include_bytes!("../../oxide_editor/assets/fonts/Lato-Bold.ttf").as_slice().into(),
        // The arrows and marks of the buttons: on a desktop they come from the fonts of the
        // system (assets/LICENSE-symbols.txt says where these come from).
        include_bytes!("../assets/symbols.ttf").as_slice().into(),
    ]
}

macro_rules! icons {
    ($($name:literal),* $(,)?) => {
        &[$(($name, include_bytes!(concat!("../../oxide_editor/assets/icons/", $name, ".svg")))),*]
    };
}

// A test of `oxide_materia` (`icons::tests`) compares them with those the view names.
const ICONS: &[(&str, &[u8])] = icons![
    "brick-texture",
    "checker-texture",
    "convert-constant",
    "create",
    "duplicate",
    "error",
    "eyedropper",
    "facet",
    "fx-wind",
    "group",
    "grunge-texture",
    "hdr",
    "lit",
    "materia",
    "material-function",
    "move",
    "noise-texture",
    "parallax-occlusion",
    "promote-parameter",
    "reset-default",
    "restart",
    "rotate",
    "save",
    "scale",
    "smooth-ramp",
    "stripes-texture",
    "texture",
    "trash",
    "unlit",
    "visualize",
    "voronoi-texture",
    "weather-dust",
    "weather-partly_cloudy",
    "weather-rain",
    "weather-snow",
];

// Those that the menus, the fields and the messages of `gpui-component` draw. Its own
// source would download them from another site, one by one.
gpui_kit_assets::icon_assets!(KitIcons, [
    Check, ChevronDown, ChevronLeft, ChevronRight, ChevronUp, CircleCheck, CircleX, Close, Copy, Delete, Info, Loader, Minus, Plus, Search, TriangleAlert,
]);

/// The icons of the view, then those of `gpui-component` (Lucide).
pub struct Icons;

impl AssetSource for Icons {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some(name) = path.strip_prefix(PREFIX).and_then(|rest| rest.strip_suffix(".svg")) {
            return Ok(ICONS.iter().find(|(icon, _)| *icon == name).map(|(_, bytes)| Cow::Borrowed(*bytes)));
        }
        KitIcons.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        KitIcons.list(path)
    }
}
