//! Where outputs cannot be recorded: the encoder is the one of Windows. The same type as
//! `record`; a recording does not start, and whoever asks is told.

use std::path::Path;

use super::Frame;

/// There is never one.
pub struct Recorder(Never);

enum Never {}

impl Recorder {
    pub fn start(_: &Path, _: f64) -> Result<Self, String> {
        Err("recording an output to a video works only on Windows".into())
    }

    pub fn path(&self) -> &Path {
        match self.0 {}
    }

    pub fn push(&mut self, _: Frame, _: f64) {
        match self.0 {}
    }

    pub fn row(&self) -> oxide_protocol::outputs::RecordingRow {
        match self.0 {}
    }

    pub fn error(&self) -> Option<String> {
        match self.0 {}
    }

    pub fn finish(self) -> Option<String> {
        match self.0 {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whoever_asks_is_told() {
        assert!(Recorder::start(Path::new("show.mp4"), 0.0).is_err());
    }
}
