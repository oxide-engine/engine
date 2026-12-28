//! Where there is no Spout: it shares textures of Direct3D, so it is only on Windows. The same
//! types as `spout`; whoever asks for a sender or an input is told.

use bevy::prelude::*;

use super::Frame;

const ONLY_ON_WINDOWS: &str = "sharing pictures with Spout works only on Windows";

pub fn senders() -> Result<Vec<oxide_protocol::outputs::SpoutSender>, String> {
    Err(ONLY_ON_WINDOWS.into())
}

/// There is never one.
pub struct Sender(Never);

enum Never {}

impl Sender {
    pub fn new(_: &str) -> Result<Self, String> {
        Err(ONLY_ON_WINDOWS.into())
    }

    pub fn name(&self) -> &str {
        match self.0 {}
    }

    pub fn send(&mut self, _: Frame) {
        match self.0 {}
    }

    pub fn fps(&self) -> f32 {
        match self.0 {}
    }
}

#[derive(Resource, Default)]
pub struct Receivers;

impl Receivers {
    pub fn picture(&mut self, _: &str, _: &mut Assets<Image>) -> Result<(Handle<Image>, UVec2, String), String> {
        Err(ONLY_ON_WINDOWS.into())
    }

    pub fn forget_unused(&mut self) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whoever_asks_is_told() {
        assert!(senders().is_err());
        assert!(Sender::new("Left wall").is_err());
        assert!(Receivers.picture("", &mut Assets::default()).is_err());
    }
}
