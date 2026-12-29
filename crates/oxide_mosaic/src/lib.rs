//! Large worlds (`docs/large-worlds.md`), the part that does not need the game: the files of a
//! level, one object at a time ([`text`]), what is known of every object without loading it
//! ([`index`]), which file each is written in ([`files`]), which cells to load and in which
//! order ([`plan`]), and the level as a packaged game has it ([`ready`]).
//!
//! The import, the packaging and the editor use it too, and none of them links Bevy.

pub mod files;
pub mod grid;
pub mod index;
pub mod plan;
pub mod ready;
pub mod text;

pub use files::{Changes, Files, Layout, Whole};
pub use grid::{Cell, Tile};
pub use index::{Index, Object, actor_in};
