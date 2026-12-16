//! Game build for distribution.
//!
//! It does not depend on Bevy: it drives cargo and the Windows tools as
//! external processes. All the packaging lives in [`package`]; Phase 2 adds
//! the asset import next to it.

pub mod package;
