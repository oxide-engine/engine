//! Contratto tra l'editor e il processo di gioco.
//!
//! Questo crate non dipende né da Bevy né da GPUI: è l'unica cosa che i due
//! processi condividono.

use serde::{Deserialize, Serialize};

pub mod devloop;

/// Va incrementato a ogni modifica incompatibile dei messaggi.
pub const PROTOCOL_VERSION: u32 = 1;

/// Porta BRP (HTTP su localhost) usata quando l'editor non ne indica una.
pub const DEFAULT_BRP_PORT: u16 = 15702;

/// Metodi BRP aggiunti da Oxide a quelli standard di `bevy_remote`.
pub mod methods {
    /// Nessun parametro. Risponde con [`super::Hello`].
    pub const HELLO: &str = "oxide.hello";
    /// Parametri: [`super::ViewportBounds`]. Sposta e ridimensiona la finestra
    /// di gioco dentro la finestra dell'editor.
    pub const VIEWPORT_SET_BOUNDS: &str = "oxide.viewport.set_bounds";
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Hello {
    pub protocol_version: u32,
}

/// Rettangolo del viewport in pixel fisici, relativo all'area client della
/// finestra dell'editor.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct ViewportBounds {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// Argomenti con cui l'editor avvia il processo di gioco.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LaunchArgs {
    /// HWND della finestra dell'editor che ospita il viewport.
    /// `None` quando il gioco parte da solo, con una finestra normale.
    pub parent_hwnd: Option<isize>,
    pub brp_port: Option<u16>,
}

const ARG_PARENT_HWND: &str = "--oxide-parent-hwnd";
const ARG_BRP_PORT: &str = "--oxide-brp-port";

impl LaunchArgs {
    pub fn to_args(&self) -> Vec<String> {
        let mut args = Vec::new();
        if let Some(hwnd) = self.parent_hwnd {
            args.push(ARG_PARENT_HWND.to_owned());
            args.push(hwnd.to_string());
        }
        if let Some(port) = self.brp_port {
            args.push(ARG_BRP_PORT.to_owned());
            args.push(port.to_string());
        }
        args
    }

    /// Gli argomenti sconosciuti o malformati vengono ignorati: appartengono al gioco.
    pub fn parse(args: impl IntoIterator<Item = String>) -> Self {
        let mut out = Self::default();
        let mut args = args.into_iter();
        while let Some(arg) = args.next() {
            match arg.as_str() {
                ARG_PARENT_HWND => out.parent_hwnd = args.next().and_then(|v| v.parse().ok()),
                ARG_BRP_PORT => out.brp_port = args.next().and_then(|v| v.parse().ok()),
                _ => {}
            }
        }
        out
    }

    pub fn from_env() -> Self {
        Self::parse(std::env::args().skip(1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_args_round_trip() {
        let args = LaunchArgs {
            parent_hwnd: Some(0x1234_5678),
            brp_port: Some(4242),
        };
        assert_eq!(LaunchArgs::parse(args.to_args()), args);
    }

    #[test]
    fn launch_args_ignore_unknown() {
        let parsed = LaunchArgs::parse(["--fullscreen".to_owned(), "--oxide-brp-port".to_owned(), "x".to_owned()]);
        assert_eq!(parsed, LaunchArgs::default());
    }
}
