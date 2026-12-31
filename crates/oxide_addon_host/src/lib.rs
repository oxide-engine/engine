//! The add-ons of this computer (`docs/addons.md`), without their interface: the editor and
//! the `oxide` command line both use it.
//!
//! - [`store`]: what is installed or linked, on or off, its settings; packages in and out;
//! - [`program`]: an add-on that runs, with its pipes;
//! - [`fetch`]: its large files, with licences and checksums;
//! - [`download`]: a file from a server that breaks (also the updates of the editor);
//! - [`lock`]: one at a time, among the editors that are open.

pub mod download;
pub mod fetch;
pub mod lock;
pub mod program;
pub mod store;

pub use program::{Event, Program};
pub use store::{Addon, Entry, Folders, Staged, Store};
