//! How much of a package is done and how much is left.
//!
//! Counting crates is no help: of the first package of a game nine in ten are compiled in a
//! tenth of the time, and more than half of it goes in the last one, the program, where the
//! whole game and the engine are optimized together. So the work is measured on a package
//! that was timed ([`STARTS`]): when one of those crates starts, what comes before it is done
//! (they need each other, in that order), and how long it took says how fast this computer is.
//!
//! - **The last package** of the same project and configuration, when there is one, says how
//!   long the program and the rest take here, and counts most at the start ([`blend`]).
//! - **Without one** nothing is said until something was measured. A game whose engine was
//!   compiled already has nothing to measure: then the step says what it is and for how long
//!   it has been going on, not when it ends.
//! - An estimate that turns out too short is not followed by "a few seconds left": it is over.
//!
//! The bar follows the same work. Inside a long step it goes on with the time, slower and
//! slower past the point where the step was expected to end, and never to the end of it.
//!
//! Times are seconds from the start of the package, so the tests can play back a real one.

use serde::{Deserialize, Serialize};
use std::time::Duration;

/// When the crates on the way to the program start, in seconds from the start of the first
/// Shipping package of a small game (595 crates, 32 threads). The seconds are the measure of
/// the work: what counts is their ratio. No crate with a build script: cargo names those when
/// the script starts, long before the crate.
const STARTS: [(&str, f32); 12] = [
    ("bevy_ecs", 56.),
    ("bevy_app", 78.),
    ("bevy_asset", 99.),
    ("bevy_render", 126.),
    ("bevy_core_pipeline", 144.),
    ("bevy_pbr", 153.),
    ("bevy_internal", 200.),
    ("bevy", 208.),
    ("oxide_render", 217.),
    ("oxide_gameplay", 243.),
    ("oxide_ui", 278.),
    ("oxide_runtime", 316.),
];
/// When the program started, and how long it took: thin LTO of everything, and the link.
const PROGRAM_STARTS: f32 = 865.;
const PROGRAM: f32 = 1125.;
/// The program of a Development package, in the same measure: one crate and the link.
const LINK: f32 = 60.;
/// The work of one of the many small crates before the first of [`STARTS`].
const SMALL_CRATE: f32 = STARTS[0].1 / 500.;
/// The work to see done before saying how fast the computer is; that of the small crates alone,
/// many at a time and each its own size, says little.
const MEASURED: f32 = 60.;
/// How much of the bar is the compilation.
pub const COMPILING: f32 = 0.9;

/// How long a package took, for the next one of the same project and configuration.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Times {
    pub total: f32,
    /// The last step of the compilation: none if the program was ready.
    pub program: Option<f32>,
    /// What comes after the compilation.
    pub rest: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Left {
    Unknown,
    /// About this much.
    About(Duration),
    /// Of a step that says nothing else: how long it has been going on.
    SoFar(Duration),
}

#[derive(Clone, Debug)]
pub struct Estimate {
    /// The work of the program.
    program: f32,
    previous: Option<Times>,
    /// When the compilation started.
    since: Option<f32>,
    /// The crates compiled before the first of [`STARTS`].
    small: u32,
    /// Where on the way to the program this compilation started: the rest was ready.
    from: f32,
    /// The last place reached for certain, and when.
    reached: f32,
    reached_at: f32,
    program_since: Option<f32>,
    rest_since: Option<f32>,
    /// What the bar showed last: it never goes back.
    fraction: f32,
}

impl Estimate {
    /// `whole_program`: whether the configuration optimizes the whole game together.
    pub fn new(whole_program: bool, previous: Option<Times>) -> Self {
        Self {
            program: if whole_program { PROGRAM } else { LINK },
            previous,
            since: None,
            small: 0,
            from: 0.,
            reached: 0.,
            reached_at: 0.,
            program_since: None,
            rest_since: None,
            fraction: 0.,
        }
    }

    /// The compilation starts.
    pub fn compile(&mut self, at: f32) {
        self.since = Some(at);
        self.reached_at = at;
    }

    /// Cargo starts a crate.
    pub fn starts(&mut self, name: &str, at: f32) {
        if self.program_since.is_some() {
            return;
        }
        let first = self.reached < STARTS[0].1;
        match STARTS.iter().find(|(known, _)| *known == name) {
            Some(&(_, place)) if place > self.reached => {
                if first {
                    // What was not compiled before it was ready.
                    self.from = (place - self.small as f32 * SMALL_CRATE).max(0.);
                }
                self.reached = place;
                self.reached_at = at;
            }
            None if first => {
                self.small += 1;
                self.reached = (self.small as f32 * SMALL_CRATE).min(STARTS[0].1 - 1.);
                self.reached_at = at;
            }
            _ => {}
        }
    }

    /// The count of cargo. With one left, it is the program.
    pub fn units(&mut self, done: u32, total: u32, at: f32) {
        if self.since.is_none() || self.program_since.is_some() || self.rest_since.is_some() || done + 1 < total {
            return;
        }
        if self.reached < STARTS[0].1 {
            // Nothing of the engine was compiled.
            self.from = PROGRAM_STARTS;
        }
        self.reached = PROGRAM_STARTS;
        self.reached_at = at;
        self.program_since = Some(at);
    }

    /// A step after the compilation starts, that begins at `fraction` of the bar.
    pub fn rest(&mut self, fraction: f32, at: f32) {
        self.rest_since.get_or_insert(at);
        self.fraction = self.fraction.max(fraction);
    }

    /// Whether the program is being made.
    pub fn in_program(&self) -> bool {
        self.program_since.is_some() && self.rest_since.is_none()
    }

    /// How long this package took, for the next one.
    pub fn times(&self, at: f32) -> Times {
        let rest = self.rest_since.unwrap_or(at);
        // A program that was ready says nothing of how long it takes to make it.
        let program = self.program_since.map(|since| rest - since).filter(|took| *took > 5.);
        Times { total: at, program: program.or(self.previous.and_then(|times| times.program)), rest: at - rest }
    }

    /// The next place on the way to the program.
    fn next(&self) -> f32 {
        STARTS.iter().map(|(_, place)| *place).find(|place| *place > self.reached).unwrap_or(PROGRAM_STARTS)
    }

    /// How much work this computer does in a second, when enough was seen of it.
    fn speed(&self, at: f32) -> Option<f32> {
        let since = self.since?;
        let done = self.reached - self.from;
        let seen = self.reached >= STARTS[0].1 && done >= MEASURED;
        let speed = seen.then(|| done / (self.reached_at - since).max(1.))?;
        // The next place is not reached yet: the speed is at most the one that gets there now.
        let most = (self.next() - self.from) / (at - since).max(1.);
        Some(if self.reached < PROGRAM_STARTS { speed.min(most) } else { speed })
    }

    /// How long the program takes: as the last time, or at the speed of this compilation.
    fn program_takes(&self, at: f32) -> Option<f32> {
        self.previous.and_then(|times| times.program).or_else(|| Some(self.program / self.speed(at)?))
    }

    /// How much is done, from 0 to 1.
    pub fn fraction(&mut self, at: f32) -> f32 {
        if self.rest_since.is_none() && self.since.is_some() {
            let done = match self.program_since {
                Some(since) => self.program * eased((at - since) / self.program_takes(at).unwrap_or(self.program)),
                None => {
                    let gap = self.next() - self.reached;
                    gap * eased(self.speed(at).unwrap_or(1.) * (at - self.reached_at) / gap)
                }
            };
            let (from, work) = (self.from.min(self.reached), self.program + PROGRAM_STARTS);
            self.fraction = self.fraction.max(COMPILING * (self.reached - from + done) / (work - from));
        }
        self.fraction
    }

    /// How much is left.
    pub fn left(&self, at: f32) -> Left {
        let about = |seconds: f32| Left::About(Duration::from_secs_f32(seconds.max(0.)));
        let rest = self.previous.map_or(0., |times| times.rest);
        if let Some(since) = self.rest_since {
            return if self.previous.is_some() && at - since < rest { about(rest - (at - since)) } else { Left::Unknown };
        }
        if let Some(since) = self.program_since {
            let so_far = at - since;
            return match self.program_takes(at) {
                // The last moments of an estimate are not worth a word: they are often wrong.
                Some(takes) if so_far < 0.95 * takes => about(takes - so_far + rest),
                _ => Left::SoFar(Duration::from_secs_f32(so_far.max(0.))),
            };
        }
        let from_work = self.speed(at).and_then(|speed| {
            let to_program = (self.next() - self.reached - speed * (at - self.reached_at)).max(0.) + PROGRAM_STARTS - self.next();
            Some(to_program / speed + self.program_takes(at)? + rest)
        });
        blend(from_work, self.previous.map(|times| times.total), at, self.fraction).map_or(Left::Unknown, about)
    }
}

/// How far into a step one is after `part` of the time it should take: the same up to seven
/// tenths, then slower and slower.
fn eased(part: f32) -> f32 {
    const EVEN: f32 = 0.7;
    const SLOW: f32 = 0.28;
    if part <= EVEN { part.max(0.) } else { EVEN + SLOW * (1. - (-(part - EVEN) / SLOW).exp()) }
}

/// How much is missing, combining the last package (which counts more at the start) and how
/// this one is going (which counts more as it goes on).
fn blend(from_work: Option<f32>, previous: Option<f32>, elapsed: f32, done: f32) -> Option<f32> {
    // Of the last one the remaining part counts: with the compilation already done (the
    // cargo cache) it gets to the end right away. When this one lasts longer
    // than the other, the other no longer says anything.
    let from_history = previous.map(|total| (total - elapsed).min(total * (1. - done).clamp(0., 1.))).filter(|left| *left > 0.);
    match (from_work, from_history) {
        (Some(work), Some(history)) => {
            let weight = done.clamp(0., 1.);
            Some(history * (1. - weight) + work * weight)
        }
        (work, history) => work.or(history),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Copy)]
    enum Event {
        Starts(&'static str),
        Units(u32, u32),
        Rest(f32),
        End,
    }

    /// The first Shipping package of a small game, as the editor saw it: nothing was ready.
    /// `slower` is how many times longer the crates and the program take.
    fn first_package(slower: [f32; 2]) -> Vec<(f32, Event)> {
        let mut events = Vec::new();
        // How many crates had started by then, before the first that counts.
        let small = [(0., 0), (3., 50), (6., 100), (9., 150), (12., 200), (15., 250), (18., 300), (22., 350), (27., 400), (32., 450), (37., 475), (50., 498)];
        for pair in small.windows(2) {
            for index in pair[0].1..pair[1].1 {
                let part = (index - pair[0].1) as f32 / (pair[1].1 - pair[0].1) as f32;
                events.push((pair[0].0 + part * (pair[1].0 - pair[0].0), Event::Starts("small")));
            }
        }
        let named = [
            (56., "bevy_ecs"), (56., "bevy_math"), (78., "bevy_app"), (98., "wgpu-hal"), (99., "bevy_asset"), (106., "bevy_image"), (117., "wgpu"),
            (126., "bevy_render"), (126., "bevy_light"), (144., "bevy_core_pipeline"), (153., "bevy_pbr"), (200., "bevy_internal"), (208., "bevy"),
            (208., "bevy_rapier3d"), (217., "oxide_render"), (232., "oxide_physics"), (243., "oxide_gameplay"), (278., "oxide_ui"), (316., "oxide_terrain"),
            (316., "oxide_runtime"),
        ];
        events.extend(named.map(|(at, name)| (at, Event::Starts(name))));
        // The count of cargo, with the build scripts: nine in ten are done after 200 seconds.
        events.extend([(1., Event::Units(0, 1190)), (30., Event::Units(700, 1190)), (200., Event::Units(1100, 1190)), (400., Event::Units(1180, 1190))]);
        events.iter_mut().for_each(|(at, _)| *at *= slower[0]);
        let starts = 865. * slower[0];
        let ends = starts + 1125. * slower[1];
        events.extend([(starts, Event::Units(1189, 1190)), (starts, Event::Starts("game")), (ends, Event::Rest(0.9)), (ends + 1., Event::Rest(0.91)), (ends + 17., Event::End)]);
        events.sort_by(|a, b| a.0.total_cmp(&b.0));
        events
    }

    /// Only the game changed, or only the configuration had been compiled before.
    fn only_the_program() -> Vec<(f32, Event)> {
        vec![(0.5, Event::Units(0, 1190)), (1., Event::Units(1189, 1190)), (1., Event::Starts("game")), (1114., Event::Rest(0.9)), (1118., Event::End)]
    }

    /// Plays a package back, and every ten seconds says what the editor shows: how much really
    /// is left, what is said, and the bar.
    fn play(mut estimate: Estimate, events: &[(f32, Event)]) -> (Vec<(f32, f32, Left, f32)>, Times) {
        let end = events.last().unwrap().0;
        let mut said = Vec::new();
        let mut next = 0;
        estimate.compile(0.);
        for second in 0..end as u32 {
            let at = second as f32;
            while let Some(&(when, event)) = events.get(next).filter(|(when, _)| *when <= at) {
                match event {
                    Event::Starts(name) => estimate.starts(name, when),
                    Event::Units(done, total) => estimate.units(done, total, when),
                    Event::Rest(fraction) => estimate.rest(fraction, when),
                    Event::End => {}
                }
                next += 1;
            }
            let fraction = estimate.fraction(at);
            if second % 10 == 0 {
                said.push((at, end - at, estimate.left(at), fraction));
            }
        }
        (said, estimate.times(end))
    }

    fn whole(previous: Option<Times>) -> Estimate {
        Estimate::new(true, previous)
    }

    /// Every time that is said is off by at most `part` of the whole package, or half a minute.
    /// Gives how many were said.
    fn honest(said: &[(f32, f32, Left, f32)], part: f32) -> usize {
        let whole = said[0].1;
        let times = said.iter().filter_map(|(at, real, left, _)| if let Left::About(left) = left { Some((at, real, left.as_secs_f32())) } else { None });
        times.inspect(|(at, real, left)| assert!((left - *real).abs() <= (part * whole).max(30.), "at {at} s: {left} s said, {real} s left")).count()
    }

    /// The bar never stands still for a minute, never goes back, and has room until the end.
    fn moves(said: &[(f32, f32, Left, f32)]) {
        for pair in said.windows(2) {
            assert!(pair[1].3 >= pair[0].3, "at {} s the bar goes back", pair[1].0);
        }
        for minute in said.windows(7) {
            assert!(minute[6].3 > minute[0].3 || minute[6].1 < 30., "at {} s the bar is at {} for a minute", minute[0].0, minute[0].3);
        }
    }

    #[test]
    fn the_first_package_says_a_time_when_it_has_one() {
        // On the computer of the measure, on one three times slower, and where the many threads
        // of the last step count for more or for less.
        for (slower, part) in [([1., 1.], 0.02), ([3., 3.], 0.02), ([2., 1.5], 0.2), ([1., 1.4], 0.2)] {
            let (said, _) = play(whole(None), &first_package(slower));
            let times = honest(&said, part);
            assert!(times > said.len() * 3 / 4, "{times} of {}", said.len());
            moves(&said);
            // Nothing in the first moments, when nine crates in ten go by.
            assert!(said.iter().take_while(|(at, ..)| *at < 50. * slower[0]).all(|(_, _, left, _)| *left == Left::Unknown));
        }
    }

    #[test]
    fn a_long_last_step_says_how_long_it_has_been() {
        let (said, _) = play(whole(None), &only_the_program());
        assert_eq!(honest(&said, 0.), 0, "nothing was measured");
        let (at, _, left, _) = said[60];
        assert_eq!(left, Left::SoFar(Duration::from_secs_f32(at - 1.)));
        moves(&said);
        // Twice as long as it seemed: from then on no time is said, and the bar waits its end.
        let (said, _) = play(whole(None), &first_package([1., 2.]));
        let program: Vec<_> = said.iter().filter(|(at, real, ..)| *at > 865. && *real > 20.).collect();
        assert!(program.iter().all(|(at, _, left, _)| matches!(left, Left::About(_)) == (*at < 865. + 0.95 * 1125.)));
        assert!(program.iter().all(|(.., fraction)| *fraction < COMPILING));
        moves(&said);
    }

    #[test]
    fn the_last_package_says_how_long_the_program_takes() {
        let (_, times) = play(whole(None), &first_package([2., 1.4]));
        assert_eq!((times.program.map(f32::round), times.rest.round()), (Some(1575.), 17.));
        // All of it again, and then the game alone.
        let (said, _) = play(whole(Some(times)), &first_package([2., 1.4]));
        honest(&said, 0.15);
        moves(&said);
        let (said, again) = play(whole(Some(Times { program: Some(1113.), ..times })), &only_the_program());
        honest(&said[1..], 0.05);
        moves(&said);
        assert_eq!(again.program.map(f32::round), Some(1113.));
        // A program that was ready leaves what was known of it.
        let ready = [(1., Event::Units(1190, 1190)), (2., Event::Rest(0.9)), (6., Event::End)];
        assert_eq!(play(whole(Some(again)), &ready).1, Times { total: 6., rest: 4., ..again });
    }

    /// Stopped after the small crates and started again, or with the engine half ready.
    #[test]
    fn what_was_ready_is_not_speed() {
        let all = first_package([1., 1.]);
        let from = |time: f32| -> Vec<(f32, Event)> { all.iter().filter(|(at, _)| *at >= time).map(|(at, event)| (at - time, *event)).collect() };
        for start in [20., 55., 150., 216., 300.] {
            let (said, _) = play(whole(None), &from(start));
            honest(&said, 0.25);
            moves(&said);
        }
    }

    #[test]
    fn development_ends_with_a_link() {
        let mut events = first_package([0.5, 0.03]);
        let (said, _) = play(Estimate::new(false, None), &events);
        honest(&said, 0.1);
        moves(&said);
        events.truncate(5);
        assert!(!play(Estimate::new(false, None), &events).1.total.is_nan());
    }

    #[test]
    fn the_last_package_counts_most_at_the_start() {
        // Only the last package: 10 minutes, one has passed.
        assert_eq!(blend(None, Some(600.), 60., 0.), Some(540.));
        // Halfway they are worth the same.
        assert_eq!(blend(Some(100.), Some(600.), 300., 0.5), Some(200.));
        // This one already lasts longer than the last: only the progress counts.
        assert_eq!(blend(Some(30.), Some(600.), 700., 0.2), Some(30.));
        assert_eq!(blend(None, None, 5., 0.), None);
        // Compilation already cached: at 90% after a few seconds a tenth of the last remains.
        assert_eq!(blend(None, Some(460.), 4., 0.9).map(f32::round), Some(46.));
    }

    #[test]
    fn times_are_kept_as_json() {
        let times = Times { total: 1970., program: Some(1125.), rest: 17. };
        assert_eq!(serde_json::from_value::<Times>(serde_json::to_value(times).unwrap()).unwrap(), times);
    }
}
