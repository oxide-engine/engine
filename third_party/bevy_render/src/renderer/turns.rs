//! Oxide: who submits and who compacts a ray tracing structure, one or the other.
//!
//! In wgpu-core 30.0.2 a submission takes `Device::command_indices` and then
//! `Queue::pending_writes`, and `Queue::compact_blas` takes them the other way round
//! (`src/device/queue.rs`). One in each, and neither goes on: the game freezes for good. It
//! happens while a level loads, when textures are streamed from one thread and meshes are
//! compacted in another.
//!
//! Here submissions [`share`] and a compaction is [`alone`]. So does all that submits without
//! the name: the four who call `allocate_submission` in wgpu-core are `Queue::submit`,
//! `Queue::present`, `Queue::on_submitted_work_done` and `Buffer::map_async`. Nobody else takes
//! both locks, and only the compaction takes them in the wrong order.
//!
//! A submission ends with the callbacks of the buffers that were mapped, and one of them may
//! want a lock that a system keeps while it submits. So a compaction that waits must not stop
//! the submissions that come after it, as the writer of an ordinary `RwLock` does: it goes in
//! when there are none, and they only wait for one that is in progress. For the same reason a
//! callback may submit. It must not compact: it would wait for its own submission.
//!
//! [`RenderQueue`] and `BufferSlice::map_async` do it by themselves. Who calls `wgpu::Queue` or
//! `wgpu::Buffer` directly goes around it.
//!
//! [`RenderQueue`]: super::RenderQueue

use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};

/// One for the program: who maps a buffer does not know its queue.
static TURNS: Turns = Turns::new();

/// For who submits. Take it after what may wait for another submission, never before.
pub(crate) fn share() -> Shared<'static> {
    TURNS.share()
}

/// For who compacts, only as long as the call.
pub(crate) fn alone() -> Alone<'static> {
    TURNS.alone()
}

enum Now {
    /// So many submissions are in progress.
    Shared(usize),
    Alone,
}

struct Turns {
    now: Mutex<Now>,
    changed: Condvar,
}

impl Turns {
    const fn new() -> Self {
        Self { now: Mutex::new(Now::Shared(0)), changed: Condvar::new() }
    }

    /// A panic in wgpu ends the turn of who had it, and leaves the count right.
    fn now(&self) -> MutexGuard<'_, Now> {
        self.now.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn share(&self) -> Shared<'_> {
        let mut now = self.now();
        loop {
            match &mut *now {
                Now::Shared(count) => {
                    *count += 1;
                    return Shared(self);
                }
                Now::Alone => now = self.changed.wait(now).unwrap_or_else(PoisonError::into_inner),
            }
        }
    }

    fn alone(&self) -> Alone<'_> {
        let mut now = self.now();
        while !matches!(*now, Now::Shared(0)) {
            now = self.changed.wait(now).unwrap_or_else(PoisonError::into_inner);
        }
        *now = Now::Alone;
        Alone(self)
    }
}

#[must_use]
pub(crate) struct Shared<'a>(&'a Turns);

impl Drop for Shared<'_> {
    fn drop(&mut self) {
        let mut now = self.0.now();
        if let Now::Shared(count) = &mut *now {
            *count -= 1;
            if *count == 0 {
                self.0.changed.notify_all();
            }
        }
    }
}

#[must_use]
pub(crate) struct Alone<'a>(&'a Turns);

impl Drop for Alone<'_> {
    fn drop(&mut self) {
        *self.0.now() = Now::Shared(0);
        self.0.changed.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
    use std::sync::mpsc::{channel, Receiver};
    use std::sync::Arc;
    use std::thread;
    use std::time::Duration;

    /// A deadlock is a failure, not a test that never ends.
    fn soon<T>(done: &Receiver<T>) -> T {
        done.recv_timeout(Duration::from_secs(60)).expect("they wait for each other")
    }

    /// The two locks of wgpu-core, taken in its order by each.
    #[test]
    fn submissions_and_compactions_never_wait_for_each_other() {
        let (end, ended) = channel();
        thread::spawn(move || {
            let (turns, indices, writes) = (Turns::new(), Mutex::new(0u32), Mutex::new(0u32));
            thread::scope(|scope| {
                for _ in 0..3 {
                    scope.spawn(|| {
                        for _ in 0..2_000 {
                            let _turn = turns.share();
                            let mut indices = indices.lock().unwrap();
                            thread::yield_now();
                            *writes.lock().unwrap() += 1;
                            *indices += 1;
                        }
                    });
                }
                scope.spawn(|| {
                    for _ in 0..500 {
                        let _turn = turns.alone();
                        let mut writes = writes.lock().unwrap();
                        thread::yield_now();
                        *indices.lock().unwrap() += 1;
                        *writes += 1;
                    }
                });
            });
            let counts = (*indices.lock().unwrap(), *writes.lock().unwrap());
            end.send(counts).unwrap();
        });
        assert_eq!(soon(&ended), (6_500, 6_500));
    }

    #[test]
    fn a_compaction_is_alone() {
        let (turns, compacting, submitting) = (Turns::new(), AtomicBool::new(false), AtomicUsize::new(0));
        thread::scope(|scope| {
            for _ in 0..3 {
                scope.spawn(|| {
                    for _ in 0..1_000 {
                        let _turn = turns.share();
                        submitting.fetch_add(1, SeqCst);
                        assert!(!compacting.load(SeqCst));
                        submitting.fetch_sub(1, SeqCst);
                    }
                });
            }
            for _ in 0..2 {
                scope.spawn(|| {
                    for _ in 0..500 {
                        let _turn = turns.alone();
                        assert!(!compacting.swap(true, SeqCst));
                        assert_eq!(submitting.load(SeqCst), 0);
                        compacting.store(false, SeqCst);
                    }
                });
            }
        });
    }

    /// The callback of a submission wants a lock, and who has it submits before giving it back,
    /// while a compaction waits for both. Then the callback submits too.
    #[test]
    fn a_compaction_that_waits_stops_no_submission() {
        let turns = Arc::new(Turns::new());
        let lock = Arc::new(Mutex::new(()));
        let (end, ended) = channel();
        let held = lock.lock().unwrap();

        let (in_callback, callback) = channel();
        let first = thread::spawn({
            let (turns, lock, end) = (turns.clone(), lock.clone(), end.clone());
            move || {
                let _turn = turns.share();
                in_callback.send(()).unwrap();
                drop(lock.lock().unwrap());
                drop(turns.share());
                end.send("submission").unwrap();
            }
        });
        soon(&callback);
        let compaction = thread::spawn({
            let (turns, end) = (turns.clone(), end.clone());
            move || {
                let _turn = turns.alone();
                end.send("compaction").unwrap();
            }
        });
        // Long enough for the compaction to be waiting.
        thread::sleep(Duration::from_millis(50));
        let (submitted, second) = channel();
        thread::spawn({
            let turns = turns.clone();
            move || {
                drop(turns.share());
                submitted.send(()).unwrap();
            }
        });
        soon(&second);
        assert!(ended.try_recv().is_err());
        drop(held);
        assert_eq!([soon(&ended), soon(&ended)], ["submission", "compaction"]);
        first.join().unwrap();
        compaction.join().unwrap();
    }

    #[test]
    fn a_panic_gives_the_turn_back() {
        let turns = Arc::new(Turns::new());
        for alone in [true, false] {
            let turns = turns.clone();
            let lost = thread::spawn(move || {
                let _turn = if alone { (Some(turns.alone()), None) } else { (None, Some(turns.share())) };
                panic!("lost");
            });
            assert!(lost.join().is_err());
        }
        drop(turns.alone());
        drop(turns.share());
    }

    /// A system that has a `Res<RenderQueue>` gets these, not those of `wgpu::Queue` behind it,
    /// as long as they are there: one that goes away leaves everything compiling.
    #[test]
    fn the_queue_of_the_renderer_has_the_methods_that_take_a_turn() {
        use crate::renderer::RenderQueue;
        let _: fn(&RenderQueue, [wgpu::CommandBuffer; 1]) -> wgpu::SubmissionIndex = RenderQueue::submit;
        let _: fn(&RenderQueue, wgpu::SurfaceTexture) = RenderQueue::present;
        let _: fn(&RenderQueue, fn()) = RenderQueue::on_submitted_work_done;
        let _: fn(&RenderQueue, &wgpu::Blas) -> wgpu::Blas = RenderQueue::compact_blas;
    }
}
