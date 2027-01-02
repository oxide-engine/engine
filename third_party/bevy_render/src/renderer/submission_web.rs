//! Oxide: the submission of a frame in a browser. There is one thread, and WebGPU gives the work
//! to another process by itself: everything is done at once, as in Bevy, and there is nothing to
//! wait for. Elsewhere: `submission.rs`.

/// Does `job`.
pub(crate) fn aside(job: impl FnOnce()) {
    job();
}

pub(crate) fn is_pending() -> bool {
    false
}

#[inline]
pub fn wait() {}

#[inline]
pub(crate) fn settle() {}

#[inline]
pub(crate) fn wait_for_the_driver() {}
