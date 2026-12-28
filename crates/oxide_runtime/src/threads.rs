//! One thread or many, for each group of systems.
//!
//! Bevy gives every system to the threads of a pool. It is the best thing for the long ones,
//! and the worst for hundreds that take a microsecond each: waking a thread takes longer, and
//! in a level at rest a good part of the frame was that. Which of the two a schedule is depends
//! on the game, on the level and on the machine, so it is measured: now and then the two ways
//! take turns for some frames, and the faster one stays.

use oxide_platform::time::{Duration, Instant};

use bevy::app::{FixedMainScheduleOrder, MainScheduleOrder};
use bevy::ecs::error::{BevyError, ErrorContext};
use bevy::ecs::schedule::{FixedBitSet, ScheduleLabel, MultiThreadedExecutor, SingleThreadedExecutor, SystemExecutor, SystemSchedule};
use bevy::prelude::*;

pub(crate) struct ThreadsPlugin;

impl Plugin for ThreadsPlugin {
    fn build(&self, _: &mut App) {}

    // Every plugin has added its schedules.
    fn finish(&self, app: &mut App) {
        // A server has only one (`server.rs`).
        if app.is_plugin_added::<crate::server::ServerPlugin>() {
            return;
        }
        let world = app.world();
        let mut labels = world.resource::<MainScheduleOrder>().labels.clone();
        labels.extend(world.get_resource::<FixedMainScheduleOrder>().into_iter().flat_map(|order| order.labels.iter().copied()));
        for (index, label) in labels.into_iter().enumerate() {
            // Those that only run other schedules have one already.
            if label != RunFixedMainLoop.intern() {
                app.edit_schedule(label, |schedule| {
                    schedule.set_executor(Measured::new(index as u32));
                });
            }
        }
    }
}

/// How many runs a trial lasts, half in each way.
const TRIAL: u32 = 32;
/// Runs between a trial and the next, the first time.
const PAUSE: u32 = 1_000;
/// Between trials that keep saying the same.
const LONGEST_PAUSE: u32 = 64_000;
/// The first runs of a game are not like the others.
const FIRST_PAUSE: u32 = 120;
/// The way that is not in use must be faster than this part of the other to take its place.
const BETTER: f32 = 0.95;

/// What to do, from the times: kept apart from the executors to try it.
#[derive(Debug)]
struct Choice {
    many: bool,
    /// Runs before the next trial.
    left: u32,
    pause: u32,
    /// The times of the trial in progress, one thread and many.
    times: [Vec<Duration>; 2],
}

impl Choice {
    /// `turn`: the schedules do not make their trials in the same frame.
    fn new(turn: u32) -> Self {
        Self { many: true, left: FIRST_PAUSE + turn * TRIAL, pause: PAUSE, times: Default::default() }
    }

    /// Whether the next run is on many threads.
    fn next(&self) -> bool {
        if self.left > 0 { self.many } else { self.times[1].len() <= self.times[0].len() }
    }

    fn took(&mut self, many: bool, time: Duration) {
        if self.left > 0 {
            self.left -= 1;
            return;
        }
        self.times[usize::from(many)].push(time);
        let [one, all] = self.times.each_ref().map(|times| median(times));
        let (Some(one), Some(all)) = (one, all) else { return };
        let (used, other) = if self.many { (all, one) } else { (one, all) };
        let runs = self.times[0].len() + self.times[1].len();
        // The other way is far slower: nobody has to see the rest of the trial.
        let hopeless = runs >= 6 && other > used * 3 / 2;
        if runs < TRIAL as usize && !hopeless {
            return;
        }
        if other.as_secs_f32() < used.as_secs_f32() * BETTER {
            self.many = !self.many;
            self.pause = PAUSE;
        } else {
            self.pause = (self.pause * 2).min(LONGEST_PAUSE);
        }
        self.left = self.pause;
        self.times.iter_mut().for_each(Vec::clear);
    }
}

fn median(times: &[Duration]) -> Option<Duration> {
    let mut times = times.to_vec();
    times.sort_unstable();
    times.get(times.len() / 2).copied()
}

struct Measured {
    one: SingleThreadedExecutor,
    many: MultiThreadedExecutor,
    choice: Choice,
}

impl Measured {
    fn new(turn: u32) -> Self {
        Self { one: SingleThreadedExecutor::new(), many: MultiThreadedExecutor::new(), choice: Choice::new(turn) }
    }
}

impl SystemExecutor for Measured {
    fn init(&mut self, schedule: &SystemSchedule) {
        self.one.init(schedule);
        self.many.init(schedule);
    }

    fn run(&mut self, schedule: &mut SystemSchedule, world: &mut World, skip: Option<&FixedBitSet>, error_handler: fn(BevyError, ErrorContext)) {
        let many = self.choice.next();
        let start = Instant::now();
        if many {
            self.many.run(schedule, world, skip, error_handler);
        } else {
            self.one.run(schedule, world, skip, error_handler);
        }
        self.choice.took(many, start.elapsed());
    }

    fn set_apply_final_deferred(&mut self, value: bool) {
        self.one.set_apply_final_deferred(value);
        self.many.set_apply_final_deferred(value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs `count` times something that takes these microseconds on one thread and on many:
    /// how many of them on one.
    fn play(choice: &mut Choice, count: u32, [one, many]: [u64; 2]) -> u32 {
        let mut on_one = 0;
        for _ in 0..count {
            let next = choice.next();
            on_one += u32::from(!next);
            choice.took(next, Duration::from_micros(if next { many } else { one }));
        }
        on_one
    }

    #[test]
    fn the_faster_way_stays() {
        let mut choice = Choice::new(0);
        play(&mut choice, FIRST_PAUSE + TRIAL, [50, 200]);
        assert!(!choice.many);
        assert_eq!(play(&mut choice, 500, [50, 200]), 500);
        // The level changes, and there is a lot to do.
        play(&mut choice, 2 * PAUSE, [5000, 900]);
        assert!(choice.many);
    }

    #[test]
    fn what_is_slower_is_tried_little() {
        let mut choice = Choice::new(3);
        assert!(play(&mut choice, 20_000, [5000, 900]) <= 15, "three frames at a time, less and less often");
        assert!(choice.many);
        // Almost the same: nothing changes.
        let mut choice = Choice::new(0);
        play(&mut choice, 20_000, [98, 100]);
        assert!(choice.many);
    }

    #[derive(Resource, Default)]
    struct Order(Vec<u32>);

    #[test]
    fn systems_run_in_order_in_both_ways() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins).init_resource::<Order>();
        app.edit_schedule(Update, |schedule| {
            schedule.set_executor(Measured::new(0));
        });
        let write = |n: u32| move |mut order: ResMut<Order>, mut commands: Commands| {
            order.0.push(n);
            commands.spawn(Name::new(n.to_string()));
        };
        app.add_systems(Update, (write(0), write(1), write(2)).chain());
        let frames = FIRST_PAUSE + TRIAL + 10;
        (0..frames).for_each(|_| app.update());
        let order = &app.world().resource::<Order>().0;
        assert_eq!(order.len() as u32, frames * 3);
        assert!(order.chunks(3).all(|frame| frame == [0, 1, 2]));
        assert_eq!(app.world_mut().query::<&Name>().iter(app.world()).count() as u32, frames * 3);
    }
}
