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

#[cfg(test)]
mod tests {
    use std::path::Path;

    /// A browser gets only the icons in the list of `oxide_materia_web`, and one that is
    /// not there leaves an empty space, without an error.
    #[test]
    fn the_web_page_has_every_icon_the_view_names() {
        let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let assets = std::fs::read_to_string(crates.join("oxide_materia_web/src/assets.rs")).unwrap();
        let mut missing = Vec::new();
        for folder in ["oxide_materia/src", "oxide_material/src"] {
            for file in std::fs::read_dir(crates.join(folder)).unwrap() {
                let file = file.unwrap().path();
                if file.extension().is_none_or(|extension| extension != "rs") {
                    continue;
                }
                let source = std::fs::read_to_string(&file).unwrap();
                // Any short text with the name of an icon counts as one: a few too many cost nothing.
                for name in source.split('"').filter(|text| !text.is_empty() && text.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')) {
                    if crates.join(format!("oxide_editor/assets/icons/{name}.svg")).is_file() && !assets.contains(&format!("\"{name}\",")) {
                        missing.push(format!("{name} ({})", file.file_name().unwrap().to_string_lossy()));
                    }
                }
            }
        }
        missing.sort();
        missing.dedup();
        assert!(missing.is_empty(), "add to ICONS in oxide_materia_web/src/assets.rs: {missing:?}");
    }
}
