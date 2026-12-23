//! The window of a game started on its own (`oxide.window`).

use serde::{Deserialize, Serialize};

pub mod methods {
    /// Optional parameters: [`super::WindowChange`]. Changes the window of the game and
    /// replies with [`super::WindowState`]; without parameters it only replies. Inside
    /// the editor the window is the viewport, and a change is an error.
    pub const WINDOW: &str = "oxide.window";
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowModeName {
    /// Without borders, on the whole monitor the window is on.
    Fullscreen,
    Windowed,
    /// The other one.
    Toggle,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WindowChange {
    pub mode: Option<WindowModeName>,
    /// In physical pixels, both or neither. Without a `mode` the game goes back to a window.
    pub width: Option<u32>,
    pub height: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowState {
    pub fullscreen: bool,
    /// In physical pixels.
    pub width: u32,
    pub height: u32,
    pub focused: bool,
}
