//! Contract of the development loop (hot-restart): the orchestrator saves the
//! state of the game, rebuilds it, restarts it and has it restore the state.
//!
//! The snapshot is JSON, opaque to the orchestrator: only the runtime produces
//! and consumes it, so its format can change without touching this crate.

use serde::{Deserialize, Serialize};

/// BRP methods of the development loop.
pub mod methods {
    /// No parameters. Replies with the snapshot of the world (opaque JSON).
    pub const SNAPSHOT: &str = "oxide.snapshot";
    /// Parameters: a snapshot produced by [`SNAPSHOT`]. Replies with
    /// [`super::RestoreReport`].
    pub const RESTORE: &str = "oxide.restore";
    /// No parameters. Replies with the [`super::RestoreReport`] of the
    /// restore done at startup, or `null` if there was none.
    pub const RESTORE_REPORT: &str = "oxide.restore.report";
}

/// Environment variable with the path of a snapshot to restore at startup,
/// right after `Startup` and before the first frame.
pub const ENV_RESTORE_SNAPSHOT: &str = "OXIDE_RESTORE_SNAPSHOT";

/// Outcome of a restore.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct RestoreReport {
    /// Entities of the snapshot found again in the new world.
    pub matched_entities: u32,
    /// Entities of the snapshot that the new code no longer creates.
    pub missing_entities: Vec<String>,
    /// Components and resources applied again.
    pub restored_values: u32,
    /// Values discarded, with the reason (type removed or changed, etc.).
    pub skipped: Vec<String>,
}
