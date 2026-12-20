//! The weather for the other shaders, as text: its types and its functions
//! (`types.wgsl`, `functions.wgsl`), with the bindings of whoever includes them.
//!
//! The surface pass, the far rain and the materials with Weather nodes share one
//! source, so a wet stone is the same wet stone whoever wets it. No Bevy here: the
//! material graph uses this from the editor too.

/// `OxwData` and `OxwMap`.
pub const TYPES: &str = include_str!("types.wgsl");
/// What the weather does to a surface; it reads `oxw_data`, `oxw_map` and `oxw_map_depth`.
pub const FUNCTIONS: &str = include_str!("functions.wgsl");

/// The line of a shader that becomes [`TYPES`] and [`FUNCTIONS`].
pub const MARKER: &str = "//<weather>";

/// The source of a pass with the shared code in place of its [`MARKER`].
pub fn with_weather(source: &str) -> String {
    assert!(source.contains(MARKER), "the shader has no {MARKER} line");
    source.replacen(MARKER, &format!("{TYPES}\n{FUNCTIONS}"), 1)
}
