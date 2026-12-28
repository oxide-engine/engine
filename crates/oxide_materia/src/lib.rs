//! The Materia Editor, without the program around it: the node editor of a graph material
//! ([`editor::MaterialEditor`]), its document, the preview, the colour picker, and the
//! pieces of interface they share with the other editors (node canvas, numeric fields,
//! small elements, icons, translations).
//!
//! What it needs from the program (files, the game that draws the preview, preferences, the
//! eyedropper) goes through [`host::Host`]. There are two: the desktop editor, and the
//! page of `materia.oxideengine.com`.

pub mod actions;
pub mod canvas;
pub mod clipboard;
pub mod document;
pub mod editor;
pub mod fields;
pub mod files;
pub mod host;
pub mod i18n;
pub mod icons;
pub mod layout;
pub mod node_canvas;
pub mod number_box;
pub mod number_expr;
pub mod picker;
pub mod placement;
pub mod preview;
pub mod promote;
pub mod ramp;
pub mod ui;

pub use editor::MaterialEditor;

/// The name of a file, from its path in the Content.
pub fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// `1234567` as `1,234,567`.
pub fn thousands(value: u64) -> String {
    let digits = value.to_string();
    let mut out = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            out.push(',');
        }
        out.push(digit);
    }
    out
}
