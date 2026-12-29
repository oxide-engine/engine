//! How much of each frame goes to what arrives and leaves.
//!
//! An object costs the rest of the frame (its model, its collisions, the lights, the graphics
//! card) several times what it costs to put it in the world, and how many depends on the level
//! and on the machine. So it is the length of the frames that says: as long as they are close to
//! what they are when almost nothing arrives there is a little more in each. When they are not it
//! begins again from the least, and the frames that follow show how long they are without.

/// The most that a frame gives (ms).
const MOST: f32 = 8.0;
/// Frames that still pay for the last arrival.
const AFTER: u32 = 10;

pub(super) struct Pace {
    /// How long a frame is when almost nothing arrives or leaves (ms).
    calm: f32,
    /// For how many frames nothing has.
    still: u32,
    now: f32,
}

impl Default for Pace {
    fn default() -> Self {
        Self { calm: 1000.0 / 60.0, still: 0, now: 0.0 }
    }
}

impl Pace {
    /// Milliseconds for this frame, after one that took `frame` and in which something arrived
    /// or left (`works`), or not. Never less than `least`: the world must not stay behind who
    /// walks in it because of something else that is slow.
    pub fn next(&mut self, frame: f32, works: bool, least: f32) -> f32 {
        self.still = if works { 0 } else { self.still.saturating_add(1) };
        // While something arrives the shortest frames are the ones that say. Longer ones become
        // the usual ones in some seconds: there is more to see where one is now.
        let weight = if self.still > AFTER || frame < self.calm { 0.05 } else { 0.002 };
        self.calm += (frame.min(100.0) - self.calm) * weight;
        let fine = frame <= self.calm * 1.5 + 2.0;
        // What comes next may cost more than what came last: it begins from the least too.
        self.now = if works && fine { (self.now * 1.02).clamp(least, MOST.max(least)) } else { least };
        self.now
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A machine that takes `calm` ms for a frame and `cost` for each ms given to the world: the
    /// longest frame and what is given on average, in the last 500 of `frames`.
    fn run(pace: &mut Pace, calm: f32, cost: f32, frames: usize) -> (f32, f32) {
        let (mut frame, mut longest, mut sum) = (calm, 0.0f32, 0.0);
        for _ in 0..200 {
            assert_eq!(pace.next(calm, false, 1.0), 1.0, "nothing arrives");
        }
        for index in 0..frames {
            let given = pace.next(frame, true, 1.0);
            frame = calm + given * cost;
            if index + 500 >= frames {
                longest = longest.max(frame);
                sum += given / 500.0;
            }
        }
        (longest, sum)
    }

    #[test]
    fn frames_stay_close_to_what_they_were() {
        let mut pace = Pace::default();
        // Where an arrival costs little there is a lot of it in each frame.
        let (longest, given) = run(&mut pace, 12.0, 1.0, 2000);
        assert!(given > 5.0 && longest < 22.0, "{given} ms, up to {longest}");
        // Where it costs a lot there is little, also when it never ends.
        for frames in [500, 5000] {
            let (longest, given) = run(&mut pace, 12.0, 4.0, frames);
            assert!((1.2..3.0).contains(&given) && longest < 30.0, "{given} ms, up to {longest}");
        }
        let (_, given) = run(&mut pace, 12.0, 100.0, 500);
        assert!((0.99..1.3).contains(&given), "{given}: never less than what was asked for");
    }

    #[test]
    fn long_frames_become_usual() {
        let mut pace = Pace::default();
        run(&mut pace, 5.0, 0.1, 500);
        (0..30).for_each(|_| assert_eq!(pace.next(20.0, true, 1.0), 1.0, "at first something seems to be wrong"));
        let given = (0..2000).map(|_| pace.next(20.0, true, 1.0)).last();
        assert_eq!(given, Some(MOST), "it is just another place");
    }
}
