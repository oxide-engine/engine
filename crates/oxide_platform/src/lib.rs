//! What changes from a system to another, in one place.
//!
//! The runtime runs on Windows and Linux, and its renderer also in a browser. There the
//! clock of the standard library panics, there is one thread, nobody can wait for another
//! and there are no folders. The crates of the runtime take these from here:
//!
//! - [`time`]: the clock;
//! - [`background`]: work away from the frame, on threads or between a frame and the next;
//! - [`folders`]: where the data of who uses this machine are kept;
//! - [`zstandard`]: the compression of the files.
//!
//! No Bevy and no GPUI: anybody can use it.

pub mod background;
pub mod folders;
pub mod time;
pub mod zstandard;

/// The number of this process, for the names of what two games open together must not share. In
/// a browser, which has no processes, it is 0: the one of the standard library panics there.
pub fn process_id() -> u32 {
    if cfg!(target_arch = "wasm32") { 0 } else { std::process::id() }
}
