//! How an icon is drawn. The SVGs belong to the program: it serves them with its
//! `AssetSource`, at [`path`].

use gpui::{IntoElement, SharedString, Styled as _, px, rgb, svg};

pub const PREFIX: &str = "icons/oxide/";

/// The path of an icon for the resource source.
pub fn path(name: &str) -> SharedString {
    SharedString::from(format!("{PREFIX}{name}.svg"))
}

/// A colored icon, `size` logical pixels per side.
pub fn icon(name: &str, color: u32, size: f32) -> impl IntoElement {
    svg().path(path(name)).size(px(size)).flex_none().text_color(rgb(color))
}

/// An icon with its colors (Move/Rotate/Scale, with the axes): drawn
/// as an image, not as a mask.
pub fn image(name: &str, size: f32) -> impl IntoElement {
    gpui::img(path(name)).size(px(size)).flex_none()
}

/// The icon for the `gpui-component` components (menus, buttons).
pub fn component(name: &str) -> gpui_component::Icon {
    gpui_component::Icon::default().path(path(name))
}

/// The colored icons: the others are single-color masks.
pub fn is_colored(name: &str) -> bool {
    matches!(name, "move" | "rotate" | "scale")
}
