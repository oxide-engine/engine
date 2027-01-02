//! Oxide: the submission of a frame, on a thread of its own.
//!
//! wgpu goes through everything a frame uses when it is submitted, and then the frame is
//! presented: one or two milliseconds in which the render world only waited. Here they are done
//! by a thread that does nothing else, while the next frame is extracted and begins to be
//! prepared.
//!
//! What must come after the submission waits for it without knowing: [`RenderQueue`] does
//! whenever it is used in the render world (a buffer written too early would change the frame
//! before), so do [`BufferSlice::map_async`] and the windows before they take the next image.
//! Who maps a `wgpu::Buffer` directly must call [`wait`] first, or ask for it with
//! `CommandEncoder::map_buffer_on_submit`, which is better anyway.
//!
//! The queue waits only until the driver has the frame, and `wgpu-hal` says when
//! (`third_party/wgpu-hal/OXIDE.md`). A submission ends with the callbacks of the buffers that
//! were mapped, and one of them may want a lock that a system keeps while it writes a buffer:
//! waiting for the callbacks too, the two waited for each other.
//!
//! [`RenderQueue`]: super::RenderQueue
//! [`BufferSlice::map_async`]: crate::render_resource::BufferSlice::map_async

use bevy_tasks::{TaskPool, TaskPoolBuilder};
use core::cell::Cell;
use std::any::Any;
use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock, PoisonError};

type Job = Box<dyn FnOnce() + Send>;

/// Jobs given and not finished.
static PENDING: AtomicUsize = AtomicUsize::new(0);
/// Frames given that the driver does not have.
static NOT_SUBMITTED: AtomicUsize = AtomicUsize::new(0);
/// What a job panicked with, for who waits for it.
static PANIC: Mutex<Option<Box<dyn Any + Send>>> = Mutex::new(None);
static DONE: Condvar = Condvar::new();

std::thread_local! {
    static HERE: Cell<bool> = const { Cell::new(false) };
    /// The job in progress has a frame to give to the driver.
    static SUBMITTING: Cell<bool> = const { Cell::new(false) };
}

/// Does `job` on the thread of the submissions, after those given before.
pub(crate) fn aside(job: impl FnOnce() + Send + 'static) {
    static JOBS: OnceLock<Sender<Job>> = OnceLock::new();
    let jobs = JOBS.get_or_init(|| {
        let (sender, jobs) = channel::<Job>();
        std::thread::Builder::new()
            .name("Submission".into())
            .spawn(move || {
                HERE.set(true);
                for job in jobs {
                    let outcome = catch_unwind(AssertUnwindSafe(job));
                    let mut panic = PANIC.lock().unwrap_or_else(PoisonError::into_inner);
                    if let Err(payload) = outcome {
                        *panic = Some(payload);
                    }
                    PENDING.fetch_sub(1, Ordering::AcqRel);
                    DONE.notify_all();
                }
            })
            .expect("the thread of the submissions cannot be started");
        sender
    });
    PENDING.fetch_add(1, Ordering::AcqRel);
    let _ = jobs.send(Box::new(job));
}

/// The same, for a job that submits a frame, once.
pub(crate) fn submit(job: impl FnOnce() + Send + 'static) {
    static HOOK: std::sync::Once = std::sync::Once::new();
    HOOK.call_once(|| {
        // Where there may be Vulkan: without it, the end of the job counts.
        #[cfg(not(target_vendor = "apple"))]
        let _ = wgpu::hal::vulkan::AFTER_SUBMIT.set(submitted);
    });
    NOT_SUBMITTED.fetch_add(1, Ordering::AcqRel);
    aside(move || {
        // Whatever happens: an error, a panic, another graphics API.
        struct End;
        impl Drop for End {
            fn drop(&mut self) {
                submitted();
            }
        }
        SUBMITTING.set(true);
        let _end = End;
        job();
    });
}

/// The driver has the commands that this thread submitted.
fn submitted() {
    if SUBMITTING.replace(false) {
        let _panic = PANIC.lock().unwrap_or_else(PoisonError::into_inner);
        NOT_SUBMITTED.fetch_sub(1, Ordering::AcqRel);
        DONE.notify_all();
    }
}

/// Whether a frame is being submitted or presented.
pub(crate) fn is_pending() -> bool {
    PENDING.load(Ordering::Acquire) > 0
}

/// Waits until everything that was submitted is done, and presented.
#[inline]
pub fn wait() {
    if is_pending() && !HERE.get() {
        wait_for(&PENDING);
    }
}

/// Waits until the driver has everything that was submitted.
#[inline]
pub(crate) fn wait_for_the_driver() {
    if NOT_SUBMITTED.load(Ordering::Acquire) > 0 && !HERE.get() {
        wait_for(&NOT_SUBMITTED);
    }
}

/// The same for who is being dropped, maybe because of a panic: it does not panic. What a job
/// panicked with is left for the next who waits.
pub(crate) fn settle() {
    if is_pending() && !HERE.try_with(Cell::get).unwrap_or(false) {
        drop(wait_quietly(&PENDING));
    }
}

fn wait_quietly(jobs: &AtomicUsize) -> MutexGuard<'static, Option<Box<dyn Any + Send>>> {
    let mut panic = PANIC.lock().unwrap_or_else(PoisonError::into_inner);
    while jobs.load(Ordering::Acquire) > 0 {
        panic = DONE.wait(panic).unwrap_or_else(PoisonError::into_inner);
    }
    panic
}

#[cold]
fn wait_for(jobs: &AtomicUsize) {
    let mut panic = wait_quietly(jobs);
    if let Some(payload) = panic.take() {
        drop(panic);
        resume_unwind(payload);
    }
}

/// The threads that turn encoders into command buffers. Not those of the systems: one that
/// waits for a submission would keep the thread the submission waits for.
pub(crate) fn encoding() -> &'static TaskPool {
    static ENCODING: OnceLock<TaskPool> = OnceLock::new();
    ENCODING.get_or_init(|| {
        TaskPoolBuilder::new()
            .num_threads(3)
            .thread_name("Encoding".into())
            .build()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn who_waits_finds_it_done_and_nobody_waits_forever() {
        let done = Arc::new(Mutex::new(Vec::new()));
        for n in 0..50 {
            let done = done.clone();
            aside(move || {
                // A callback of the driver may use the queue from there.
                wait();
                done.lock().unwrap().push(n);
            });
        }
        wait();
        assert_eq!(*done.lock().unwrap(), (0..50).collect::<Vec<_>>());
        // Who keeps a lock that a callback at the end of a submission wants can use the queue.
        let lock = Arc::new(Mutex::new(()));
        let held = lock.lock().unwrap();
        let wanted = lock.clone();
        submit(move || {
            submitted();
            drop(wanted.lock().unwrap());
        });
        wait_for_the_driver();
        assert!(is_pending());
        drop(held);
        wait();
        // Without the driver saying it, the end of the job counts.
        submit(|| {});
        wait_for_the_driver();
        // A panic reaches who waits, once.
        aside(|| panic!("lost"));
        // Who is being dropped does not panic, and does not hide it.
        settle();
        assert!(!is_pending());
        aside(|| {});
        assert!(catch_unwind(wait).is_err());
        wait();
    }
}
