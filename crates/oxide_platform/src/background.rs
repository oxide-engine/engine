//! Work away from the frame.
//!
//! On the desktop it is done by threads. A browser gives a program one thread, that draws the
//! page too: there the work is done between a frame and the next, a few milliseconds at a time.
//! One piece of work is never interrupted, so the pieces must be small, or long ones must
//! [`breathe`](self::breathe).
//!
//! Nobody waits: whoever gave some work looks every frame whether it is done. The exception is
//! [`Pending::wait`], which in a browser does the work itself.
//!
//! - [`Workers`]: jobs of one kind, one after the other, as the pages of a file to read;
//! - [`Pool`]: heavy work that splits itself with rayon;
//! - [`spawn`]: one thing, on a thread of its own.

use std::io;

#[cfg(target_arch = "wasm32")]
use browser as system;
#[cfg(not(target_arch = "wasm32"))]
use desktop as system;

#[cfg(target_arch = "wasm32")]
pub use browser::breathe;

/// Who does jobs of one kind, in the order they are given. It ends when this goes away.
pub struct Workers<Job, Done>(system::Workers<Job, Done>);

impl<Job: Send + 'static, Done: Send + 'static> Workers<Job, Done> {
    /// `threads` threads, called `name-0`, `name-1` and so on. An error if none can start.
    pub fn new(name: &str, threads: usize, work: impl Fn(Job) -> Done + Send + Sync + 'static) -> io::Result<Self> {
        system::Workers::new(name, threads, work).map(Self)
    }

    /// Whether somebody will do it: not when the work panicked on every thread.
    pub fn give(&self, job: Job) -> bool {
        self.0.give(job)
    }

    /// What was done since the last time, without waiting.
    pub fn done(&self) -> Vec<Done> {
        self.0.done()
    }
}

/// The threads of some heavy work, apart from those of the frame.
pub struct Pool(system::Pool);

impl Pool {
    /// `threads` threads, called `name-0`, `name-1` and so on.
    pub fn new(name: &'static str, threads: usize) -> io::Result<Self> {
        system::Pool::new(name, threads).map(Self)
    }

    /// The parallel iterators of rayon inside `work` use the threads of this pool. At most as
    /// many pieces of work as there are threads are open at once, the others wait in the order
    /// they were given.
    pub fn spawn<T: Send + 'static>(&self, work: impl FnOnce() -> T + Send + 'static) -> Pending<T> {
        Pending(self.0.spawn(work))
    }
}

/// Does one thing on a thread of its own.
pub fn spawn<T: Send + 'static>(name: &str, work: impl FnOnce() -> T + Send + 'static) -> io::Result<Pending<T>> {
    system::spawn(name, work).map(Pending)
}

/// Something that is being done in the background.
pub struct Pending<T>(system::Pending<T>);

/// The work ended without a result: it panicked, or the result was already taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lost;

impl<T> Pending<T> {
    /// The result, once, when there is one. None while the work goes on.
    pub fn poll(&mut self) -> Option<Result<T, Lost>> {
        self.0.poll()
    }

    /// Waits for the result. In a browser, where nobody can wait, the work is done here and now
    /// if it was not done yet.
    pub fn wait(self) -> Result<T, Lost> {
        self.0.wait()
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod desktop {
    use super::Lost;
    use std::collections::VecDeque;
    use std::io;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
    use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

    pub(super) struct Workers<Job, Done> {
        jobs: Sender<Job>,
        /// In a lock only because whoever keeps it may have to be `Sync`.
        done: Mutex<Receiver<Done>>,
    }

    impl<Job: Send + 'static, Done: Send + 'static> Workers<Job, Done> {
        pub(super) fn new(name: &str, threads: usize, work: impl Fn(Job) -> Done + Send + Sync + 'static) -> io::Result<Self> {
            let (jobs, queue) = channel::<Job>();
            let (results, done) = channel();
            let shared = Arc::new((Mutex::new(queue), work));
            let mut started = 0;
            let mut refused = None;
            for k in 0..threads.max(1) {
                let (shared, results) = (shared.clone(), results.clone());
                // The threads end when the `Workers`, and with it `jobs`, goes away.
                let thread = std::thread::Builder::new().name(format!("{name}-{k}")).spawn(move || {
                    let (queue, work) = &*shared;
                    loop {
                        let job = queue.lock().map_err(|_| ()).and_then(|queue| queue.recv().map_err(|_| ()));
                        let Ok(job) = job else { break };
                        if results.send(work(job)).is_err() {
                            break;
                        }
                    }
                });
                match thread {
                    Ok(_) => started += 1,
                    Err(error) => refused = Some(error),
                }
            }
            match refused {
                Some(error) if started == 0 => Err(error),
                _ => Ok(Self { jobs, done: Mutex::new(done) }),
            }
        }

        pub(super) fn give(&self, job: Job) -> bool {
            self.jobs.send(job).is_ok()
        }

        pub(super) fn done(&self) -> Vec<Done> {
            self.done.lock().unwrap_or_else(PoisonError::into_inner).try_iter().collect()
        }
    }

    /// The stack of a thread of a [`Pool`].
    ///
    /// Inside rayon a thread that waits for the parts of its work does other work in the
    /// meantime, on top of its own stack: that of the pieces open at once, at most as many as
    /// the threads. Only what is touched takes memory.
    const POOL_STACK: usize = 8 << 20;

    pub(super) struct Pool(Arc<Crew>);

    struct Crew {
        threads: rayon::ThreadPool,
        turns: Mutex<Turns>,
    }

    /// Who waits for a turn, and how many are at work.
    ///
    /// They wait here and not in the queue of rayon: from there a thread that waits for its own
    /// parts would take whole pieces of work, one inside the other, until its stack is full.
    #[derive(Default)]
    struct Turns {
        waiting: VecDeque<Box<dyn FnOnce() + Send>>,
        working: usize,
    }

    impl Crew {
        fn turns(&self) -> MutexGuard<'_, Turns> {
            self.turns.lock().unwrap_or_else(PoisonError::into_inner)
        }

        /// Gives a turn to who waits, as long as there is a thread for it.
        fn next(self: &Arc<Self>) {
            let mut turns = self.turns();
            while turns.working < self.threads.current_num_threads() {
                let Some(work) = turns.waiting.pop_front() else { break };
                turns.working += 1;
                let crew = self.clone();
                self.threads.spawn(move || {
                    // Work that panics is lost, and only that: rayon would close the program.
                    let _ = catch_unwind(AssertUnwindSafe(work));
                    crew.turns().working -= 1;
                    crew.next();
                });
            }
        }
    }

    impl Pool {
        pub(super) fn new(name: &'static str, threads: usize) -> io::Result<Self> {
            let threads = rayon::ThreadPoolBuilder::new().num_threads(threads).stack_size(POOL_STACK).thread_name(move |k| format!("{name}-{k}"));
            Ok(Self(Arc::new(Crew { threads: threads.build().map_err(io::Error::other)?, turns: Mutex::default() })))
        }

        pub(super) fn spawn<T: Send + 'static>(&self, work: impl FnOnce() -> T + Send + 'static) -> Pending<T> {
            let (sender, receiver) = channel();
            self.0.turns().waiting.push_back(Box::new(move || {
                let _ = sender.send(work());
            }));
            self.0.next();
            Pending(Mutex::new(receiver))
        }
    }

    pub(super) fn spawn<T: Send + 'static>(name: &str, work: impl FnOnce() -> T + Send + 'static) -> io::Result<Pending<T>> {
        let (sender, receiver) = channel();
        std::thread::Builder::new().name(name.into()).spawn(move || {
            let _ = sender.send(work());
        })?;
        Ok(Pending(Mutex::new(receiver)))
    }

    pub(super) struct Pending<T>(Mutex<Receiver<T>>);

    impl<T> Pending<T> {
        pub(super) fn poll(&mut self) -> Option<Result<T, Lost>> {
            match self.0.get_mut().unwrap_or_else(PoisonError::into_inner).try_recv() {
                Ok(result) => Some(Ok(result)),
                Err(TryRecvError::Disconnected) => Some(Err(Lost)),
                Err(TryRecvError::Empty) => None,
            }
        }

        pub(super) fn wait(self) -> Result<T, Lost> {
            self.0.into_inner().unwrap_or_else(PoisonError::into_inner).recv().map_err(|_| Lost)
        }
    }
}

#[cfg(target_arch = "wasm32")]
mod browser {
    use super::Lost;
    use crate::time::{Duration, Instant};
    use std::cell::{Cell, RefCell};
    use std::collections::VecDeque;
    use std::io;
    use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
    use std::task::{Poll, Waker};
    use wasm_bindgen::prelude::*;

    /// After this long the page has its turn: a frame at 60 a second is 16 milliseconds.
    const TURN: Duration = Duration::from_millis(4);

    #[wasm_bindgen]
    extern "C" {
        #[wasm_bindgen(js_name = setTimeout)]
        fn set_timeout(handler: &JsValue, milliseconds: i32) -> JsValue;
    }

    thread_local! {
        static WAITING: RefCell<VecDeque<Box<dyn FnOnce()>>> = const { RefCell::new(VecDeque::new()) };
        /// Somebody will look at `WAITING`.
        static ASKED: Cell<bool> = const { Cell::new(false) };
    }

    /// Does this later, after what is already waiting.
    fn later(work: impl FnOnce() + 'static) {
        WAITING.with_borrow_mut(|waiting| waiting.push_back(Box::new(work)));
        ask();
    }

    fn ask() {
        if !ASKED.replace(true) {
            set_timeout(&Closure::once_into_js(turn), 0);
        }
    }

    fn turn() {
        let start = Instant::now();
        // The list is free while the work is done: it may give some more.
        while let Some(work) = WAITING.with_borrow_mut(VecDeque::pop_front) {
            work();
            if start.elapsed() > TURN {
                break;
            }
        }
        ASKED.set(false);
        if WAITING.with_borrow(|waiting| !waiting.is_empty()) {
            ask();
        }
    }

    /// Lets the page draw and answer before going on with something long.
    pub async fn breathe() {
        #[derive(Default)]
        struct State {
            passed: bool,
            waker: Option<Waker>,
        }
        let state = Arc::new(Mutex::new(State::default()));
        let shared = state.clone();
        later(move || {
            let waker = {
                let mut state = lock(&shared);
                state.passed = true;
                state.waker.take()
            };
            if let Some(waker) = waker {
                waker.wake();
            }
        });
        std::future::poll_fn(|context| {
            let mut state = lock(&state);
            if state.passed {
                return Poll::Ready(());
            }
            state.waker = Some(context.waker().clone());
            Poll::Pending
        })
        .await;
    }

    fn lock<T>(it: &Mutex<T>) -> MutexGuard<'_, T> {
        it.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) struct Workers<Job, Done> {
        work: Arc<dyn Fn(Job) -> Done + Send + Sync>,
        done: Arc<Mutex<Vec<Done>>>,
    }

    impl<Job: Send + 'static, Done: Send + 'static> Workers<Job, Done> {
        pub(super) fn new(_name: &str, _threads: usize, work: impl Fn(Job) -> Done + Send + Sync + 'static) -> io::Result<Self> {
            Ok(Self { work: Arc::new(work), done: Arc::default() })
        }

        pub(super) fn give(&self, job: Job) -> bool {
            // Who gave the jobs may go away before they are done: then nobody wants them.
            let (work, done) = (self.work.clone(), Arc::downgrade(&self.done));
            later(move || {
                if let Some(done) = done.upgrade() {
                    let result = work(job);
                    lock(&done).push(result);
                }
            });
            true
        }

        pub(super) fn done(&self) -> Vec<Done> {
            std::mem::take(&mut *lock(&self.done))
        }
    }

    pub(super) struct Pool;

    impl Pool {
        pub(super) fn new(_name: &'static str, _threads: usize) -> io::Result<Self> {
            Ok(Self)
        }

        /// Rayon by itself goes on with the only thread there is.
        pub(super) fn spawn<T: Send + 'static>(&self, work: impl FnOnce() -> T + Send + 'static) -> Pending<T> {
            Pending::new(work)
        }
    }

    pub(super) fn spawn<T: Send + 'static>(_name: &str, work: impl FnOnce() -> T + Send + 'static) -> io::Result<Pending<T>> {
        Ok(Pending::new(work))
    }

    enum Stage<T> {
        ToDo(Box<dyn FnOnce() -> T + Send>),
        Doing,
        Done(T),
        Taken,
    }

    pub(super) struct Pending<T>(Arc<Mutex<Stage<T>>>);

    impl<T: Send + 'static> Pending<T> {
        fn new(work: impl FnOnce() -> T + Send + 'static) -> Self {
            let stage = Arc::new(Mutex::new(Stage::ToDo(Box::new(work))));
            let shared = stage.clone();
            later(move || advance(&shared));
            Self(stage)
        }
    }

    /// Does the work, if nobody did.
    fn advance<T>(stage: &Mutex<Stage<T>>) {
        let work = {
            let mut stage = lock(stage);
            match std::mem::replace(&mut *stage, Stage::Doing) {
                Stage::ToDo(work) => work,
                other => {
                    *stage = other;
                    return;
                }
            }
        };
        let result = work();
        *lock(stage) = Stage::Done(result);
    }

    impl<T> Pending<T> {
        pub(super) fn poll(&mut self) -> Option<Result<T, Lost>> {
            let mut stage = lock(&self.0);
            match std::mem::replace(&mut *stage, Stage::Taken) {
                Stage::Done(result) => Some(Ok(result)),
                Stage::Taken => Some(Err(Lost)),
                other => {
                    *stage = other;
                    None
                }
            }
        }

        pub(super) fn wait(mut self) -> Result<T, Lost> {
            advance(&self.0);
            self.poll().unwrap_or(Err(Lost))
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    /// Looks as a system does, every frame.
    fn until<T>(mut look: impl FnMut() -> Option<T>) -> T {
        for _ in 0..2000 {
            if let Some(found) = look() {
                return found;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        panic!("it never ended");
    }

    #[test]
    fn workers_do_all_the_jobs_on_their_threads() {
        let name = || std::thread::current().name().unwrap_or_default().to_owned();
        let workers = Workers::new("test-io", 2, move |job: u32| (job * 2, name())).unwrap();
        assert!((0..100).all(|job| workers.give(job)));
        let mut all = Vec::new();
        until(|| {
            all.extend(workers.done());
            (all.len() == 100).then_some(())
        });
        all.sort();
        assert!(all.iter().map(|(result, _)| *result).eq((0..100).map(|job| job * 2)));
        assert!(all.iter().all(|(_, thread)| thread == "test-io-0" || thread == "test-io-1"), "{all:?}");
    }

    #[test]
    fn the_threads_end_with_the_workers() {
        let alive = std::sync::Arc::new(());
        let seen = std::sync::Arc::downgrade(&alive);
        let workers = Workers::new("test-end", 3, move |_: ()| drop(alive.clone())).unwrap();
        workers.give(());
        drop(workers);
        until(|| seen.upgrade().is_none().then_some(()));
    }

    #[test]
    fn a_result_arrives_once() {
        let mut pending = spawn("test-one", || 7).unwrap();
        assert_eq!(until(|| pending.poll()), Ok(7));
        assert_eq!(until(|| pending.poll()), Err(Lost));
        assert_eq!(spawn("test-wait", || 8).unwrap().wait(), Ok(8));
    }

    #[test]
    fn work_that_panics_is_lost() {
        let mut pending = spawn("test-panic", || panic!("on purpose")).unwrap();
        assert_eq!(until(|| pending.poll()), Err::<(), _>(Lost));
    }

    #[test]
    fn a_pool_keeps_the_parallel_work_on_its_threads() {
        use rayon::prelude::*;
        let pool = Pool::new("test-pool", 2).unwrap();
        let names = pool.spawn(|| {
            let name = |_| std::thread::current().name().unwrap_or_default().to_owned();
            (0..64).into_par_iter().map(name).collect::<Vec<_>>()
        });
        let names = names.wait().unwrap();
        assert!(names.iter().all(|name| name.starts_with("test-pool-")), "{names:?}");
    }

    /// A thread that waits for the parts of its work does other work meanwhile, on the same
    /// stack: a level with thousands of meshes filled it, and closed the game (#154).
    #[test]
    fn much_work_does_not_pile_up_on_one_thread() {
        use rayon::prelude::*;
        use std::cell::Cell;
        use std::sync::atomic::{AtomicUsize, Ordering};
        thread_local!(static OPEN: Cell<usize> = const { Cell::new(0) });
        const THREADS: usize = 4;
        let deepest = std::sync::Arc::new(AtomicUsize::new(0));
        let pool = Pool::new("test-pile", THREADS).unwrap();
        let work: Vec<_> = (0..2000)
            .map(|job| {
                let deepest = deepest.clone();
                pool.spawn(move || {
                    OPEN.set(OPEN.get() + 1);
                    deepest.fetch_max(OPEN.get(), Ordering::Relaxed);
                    let sum: u64 = (0..64u64).into_par_iter().map(|k| (0..500).fold(k, |a, b| std::hint::black_box(a ^ b))).sum();
                    OPEN.set(OPEN.get() - 1);
                    std::hint::black_box(sum);
                    job
                })
            })
            .collect();
        assert!(work.into_iter().map(|work| work.wait().unwrap()).eq(0..2000));
        let deepest = deepest.load(Ordering::Relaxed);
        assert!((1..=THREADS).contains(&deepest), "{deepest} one inside the other");
    }

    #[test]
    fn work_that_panics_in_a_pool_does_not_stop_the_others() {
        let pool = Pool::new("test-pool-panic", 1).unwrap();
        let (bad, good) = (pool.spawn(|| -> u32 { panic!("on purpose") }), pool.spawn(|| 3));
        assert_eq!((bad.wait(), good.wait()), (Err(Lost), Ok(3)));
    }
}

#[cfg(all(test, target_arch = "wasm32"))]
mod browser_tests {
    use super::*;
    use crate::time::{Duration, Instant};
    use wasm_bindgen_test::wasm_bindgen_test;

    async fn until<T>(mut look: impl FnMut() -> Option<T>) -> T {
        for _ in 0..2000 {
            if let Some(found) = look() {
                return found;
            }
            breathe().await;
        }
        panic!("it never ended");
    }

    /// The page draws, behind the work that waits: a timer of its own.
    async fn next_turn() {
        #[wasm_bindgen::prelude::wasm_bindgen(inline_js = "export const next_turn = () => new Promise(done => setTimeout(done, 0));")]
        extern "C" {
            async fn next_turn();
        }
        next_turn().await;
    }

    #[wasm_bindgen_test]
    async fn the_jobs_are_done_in_order_and_never_at_once() {
        let workers = Workers::new("test", 2, |job: u32| job * 2).unwrap();
        assert!((0..100).all(|job| workers.give(job)));
        assert!(workers.done().is_empty(), "whoever gives a job goes on first");
        let mut all = Vec::new();
        until(|| {
            all.extend(workers.done());
            (all.len() == 100).then_some(())
        })
        .await;
        assert!(all.into_iter().eq((0..100).map(|job| job * 2)));
    }

    #[wasm_bindgen_test]
    async fn long_work_leaves_the_page_its_turns() {
        let busy = |_: ()| {
            let start = Instant::now();
            while start.elapsed() < Duration::from_millis(5) {}
        };
        let workers = Workers::new("test", 1, busy).unwrap();
        assert!((0..10).all(|_| workers.give(())));
        // Each job is longer than a turn of the page: they arrive in several.
        let mut turns = Vec::new();
        while turns.iter().sum::<usize>() < 10 {
            next_turn().await;
            turns.push(workers.done().len());
        }
        assert!(turns.iter().all(|done| *done <= 1), "{turns:?}");
    }

    #[wasm_bindgen_test]
    async fn nobody_does_the_jobs_of_who_went_away() {
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let seen = done.clone();
        let workers = Workers::new("test", 1, move |_: ()| seen.store(true, std::sync::atomic::Ordering::Relaxed)).unwrap();
        workers.give(());
        drop(workers);
        breathe().await;
        breathe().await;
        assert!(!done.load(std::sync::atomic::Ordering::Relaxed));
    }

    #[wasm_bindgen_test]
    async fn a_result_arrives_once_and_who_waits_makes_it() {
        let mut pending = spawn("test", || 7).unwrap();
        assert_eq!(pending.poll(), None);
        assert_eq!(until(|| pending.poll()).await, Ok(7));
        assert_eq!(pending.poll(), Some(Err(Lost)));
        assert_eq!(spawn("test", || 8).unwrap().wait(), Ok(8));
        assert_eq!(Pool::new("test", 4).unwrap().spawn(|| 9).wait(), Ok(9));
    }

    #[wasm_bindgen_test]
    async fn breathing_lets_the_others_run() {
        let mut pending = spawn("test", || 7).unwrap();
        breathe().await;
        assert_eq!(pending.poll(), Some(Ok(7)));
    }
}
