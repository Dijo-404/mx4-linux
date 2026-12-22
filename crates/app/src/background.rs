//! How work leaves the main thread and how its results come back.
//!
//! Everything of GTK, the window and the controller lives on the main thread. Three things cross
//! threads, and only these: a [`Flag`] to cancel work, a [`Worker`] job, and [`Mailbox`] messages.

use std::cell::Cell;
use std::collections::VecDeque;
use std::future::poll_fn;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Poll, Waker};
use std::thread::{self, JoinHandle};

use anyhow::{Context as _, Result, anyhow, bail};
use gtk::glib;

/// A cancellation shared with a worker thread. It is set once and never cleared.
///
/// It replaces the counters of 0.2: where Python did `epoch += 1; event.set()` and later compared
/// a captured epoch, the owner cancels its flag and installs a fresh one ([`Epoch::renew`]).
#[derive(Clone, Default)]
pub struct Flag(Arc<AtomicBool>);

impl Flag {
    pub fn set(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub fn is_set(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }

    /// Whether both are the same cancellation, not only in the same state.
    pub fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// The owner's side of a [`Flag`]: everything started before [`Self::renew`] is stale after it.
#[derive(Default)]
pub struct Epoch(std::cell::RefCell<Flag>);

impl Epoch {
    /// The flag to capture in work that belongs to the present state.
    pub fn flag(&self) -> Flag {
        self.0.borrow().clone()
    }

    /// Cancel everything that captured the present flag.
    pub fn renew(&self) {
        self.0.take().set();
    }
}

/// The threads that wait for the jobs of dropped workers.
static ENDING: Mutex<Vec<JoinHandle<()>>> = Mutex::new(Vec::new());

/// Wait for the jobs of all dropped workers, so that the exit of the process loses no save.
///
/// Call it when the application has given up its name: a hung job must not hold up its successor.
pub fn finish() {
    let ending = std::mem::take(&mut *ENDING.lock().unwrap_or_else(PoisonError::into_inner));
    for thread in ending {
        // It only drops a pool, whose jobs catch their own panics.
        let _ = thread.join();
    }
}

/// One background thread that runs its jobs in order.
///
/// Dropping it does not wait. Jobs that still run or wait are completed, see [`finish`], unless
/// the worker was closed.
pub struct Worker {
    /// `None` only while it is dropped.
    pool: Option<glib::ThreadPool>,
    closed: Flag,
}

impl Drop for Worker {
    fn drop(&mut self) {
        // The pool joins its thread when it is dropped, which may take as long as a hung mouse.
        let pool = self.pool.take();
        if let Ok(thread) = thread::Builder::new().spawn(move || drop(pool)) {
            let mut ending = ENDING.lock().unwrap_or_else(PoisonError::into_inner);
            ending.retain(|thread| !thread.is_finished());
            ending.push(thread);
        }
    }
}

impl Worker {
    pub fn new() -> Result<Self> {
        Ok(Self {
            pool: Some(glib::ThreadPool::exclusive(1)?),
            closed: Flag::default(),
        })
    }

    /// Let the running job end, but fail every job that has not started.
    pub fn close(&self) {
        self.closed.set();
    }

    /// Run `work` after all earlier jobs, then `done` on the main thread.
    ///
    /// `done` is called exactly once and never from inside this function, also when the thread
    /// could not start or `work` panicked, so no caller can stay busy forever. It must check for
    /// itself whether its owner still exists.
    pub fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> Result<T> + Send + 'static,
        done: impl FnOnce(Result<T>) + 'static,
    ) {
        let closed = self.closed.clone();
        let work = move || {
            if closed.is_set() {
                bail!("The application is closing.");
            }
            work()
        };
        let pool = self.pool.as_ref().context("The worker has ended.");
        let job = pool.and_then(|pool| Ok(pool.push_future(work)?));
        glib::spawn_future_local(async move {
            done(match job {
                Ok(job) => job.await.unwrap_or_else(|_| {
                    Err(anyhow!("The background operation stopped unexpectedly."))
                }),
                Err(error) => Err(error),
            });
        });
    }
}

/// A queue from any thread to one task on the main thread, which gets everything queued at once.
///
/// A burst of mouse motion therefore costs one wakeup, and messages keep their order.
pub struct Mailbox<T>(Mutex<Letters<T>>);

struct Letters<T> {
    queue: VecDeque<T>,
    waker: Option<Waker>,
    closed: bool,
}

impl<T> Default for Mailbox<T> {
    fn default() -> Self {
        Self(Mutex::new(Letters {
            queue: VecDeque::new(),
            waker: None,
            closed: false,
        }))
    }
}

impl<T> Mailbox<T> {
    fn letters(&self) -> MutexGuard<'_, Letters<T>> {
        // No code of ours runs under this lock, so a poisoned queue is still consistent.
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Queue a message; after [`Self::close`] it is dropped.
    pub fn push(&self, message: T) {
        let waker = {
            let mut letters = self.letters();
            if letters.closed {
                return;
            }
            letters.queue.push_back(message);
            letters.waker.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.letters().queue.is_empty()
    }

    /// All messages queued so far, waiting for the first; `None` after [`Self::close`].
    pub async fn next(&self) -> Option<Vec<T>> {
        poll_fn(|context| {
            let mut letters = self.letters();
            if letters.closed {
                Poll::Ready(None)
            } else if letters.queue.is_empty() {
                letters.waker = Some(context.waker().clone());
                Poll::Pending
            } else {
                Poll::Ready(Some(letters.queue.drain(..).collect()))
            }
        })
        .await
    }

    /// Drop everything queued and end the task that reads.
    pub fn close(&self) {
        let waker = {
            let mut letters = self.letters();
            letters.closed = true;
            letters.queue.clear();
            letters.waker.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

/// A counter whose captured values become stale, for callbacks that stay on the main thread.
#[derive(Default)]
pub struct Token(Cell<u64>);

impl Token {
    pub fn get(&self) -> u64 {
        self.0.get()
    }

    /// Make every captured value stale and return the new one.
    pub fn renew(&self) -> u64 {
        self.0.set(self.0.get() + 1);
        self.0.get()
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::sync::mpsc;

    use super::*;
    use crate::testing::main_loop;

    #[test]
    fn jobs_run_in_order_and_report_every_outcome() {
        main_loop(|context| {
            let worker = Worker::new().unwrap();
            let results = Rc::new(RefCell::new(Vec::new()));
            let (release, wait) = mpsc::channel::<()>();
            let report = |results: &Rc<RefCell<Vec<String>>>| {
                let results = results.clone();
                move |result: Result<&'static str>| {
                    results
                        .borrow_mut()
                        .push(result.map_or_else(|error| error.to_string(), str::to_owned));
                }
            };
            worker.run(
                move || {
                    wait.recv()?;
                    Ok("first")
                },
                report(&results),
            );
            worker.run(|| Err(anyhow!("second failed")), report(&results));
            worker.run(|| panic!("a bug in a job"), report(&results));
            worker.run(|| Ok("last"), report(&results));
            assert!(results.borrow().is_empty());
            release.send(()).unwrap();
            while results.borrow().len() < 4 {
                context.iteration(true);
            }
            assert_eq!(
                *results.borrow(),
                [
                    "first",
                    "second failed",
                    "The background operation stopped unexpectedly.",
                    "last"
                ]
            );
        });
    }

    #[test]
    fn dropping_a_worker_waits_for_nothing_and_a_closed_one_skips_its_queue() {
        main_loop(|context| {
            for closed in [false, true] {
                let results = Rc::new(RefCell::new(Vec::new()));
                let (started, running) = mpsc::channel();
                let (release, wait) = mpsc::channel::<()>();
                let worker = Worker::new().unwrap();
                let report = |results: &Rc<RefCell<Vec<bool>>>| {
                    let results = results.clone();
                    move |result: Result<()>| results.borrow_mut().push(result.is_ok())
                };
                worker.run(
                    move || {
                        started.send(())?;
                        Ok(wait.recv()?)
                    },
                    report(&results),
                );
                worker.run(|| Ok(()), report(&results));
                running.recv().unwrap();
                if closed {
                    worker.close();
                }
                // It would never return if it waited for the running job.
                drop(worker);
                release.send(()).unwrap();
                finish();
                while results.borrow().len() < 2 {
                    context.iteration(true);
                }
                assert_eq!(*results.borrow(), [true, !closed]);
            }
        });
    }

    #[test]
    fn a_burst_arrives_in_one_batch_and_later_messages_in_the_next() {
        main_loop(|context| {
            let mailbox = Arc::new(Mailbox::default());
            let batches = Rc::new(RefCell::new(Vec::new()));
            glib::spawn_future_local({
                let (mailbox, batches) = (mailbox.clone(), batches.clone());
                async move {
                    while let Some(batch) = mailbox.next().await {
                        if batch == [1, 2, 3] {
                            mailbox.push(4);
                        }
                        batches.borrow_mut().push(batch);
                    }
                    batches.borrow_mut().push(Vec::new());
                }
            });
            let sender = mailbox.clone();
            std::thread::spawn(move || (1..=3).for_each(|number| sender.push(number)))
                .join()
                .unwrap();
            while batches.borrow().len() < 2 {
                context.iteration(true);
            }
            assert_eq!(*batches.borrow(), [vec![1, 2, 3], vec![4]]);
            mailbox.push(5);
            mailbox.close();
            mailbox.push(6);
            while batches.borrow().len() < 3 {
                context.iteration(true);
            }
            assert_eq!(batches.borrow().last(), Some(&Vec::new()));
        });
    }

    #[test]
    fn a_renewed_epoch_cancels_only_earlier_work() {
        let epoch = Epoch::default();
        let before = epoch.flag();
        assert!(before.same(&epoch.flag()));
        epoch.renew();
        assert!(before.is_set() && !epoch.flag().is_set() && !before.same(&epoch.flag()));
    }
}
