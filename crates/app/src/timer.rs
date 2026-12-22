//! Main-loop timers and the monotonic clock, both replaceable in tests.

use std::cell::Cell;
use std::ops::ControlFlow;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk::glib;

/// Run `callback` once on the main thread after `delay`. It cannot be cancelled: check a token.
pub fn after(delay: Duration, callback: impl FnOnce() + 'static) {
    #[cfg(test)]
    let Some(callback) = virtual_time::schedule(delay, callback) else {
        return;
    };
    glib::spawn_future_local(async move {
        glib::timeout_future(delay).await;
        callback();
    });
}

/// The monotonic clock. Use it wherever 0.2 used `time.monotonic()` next to a timer.
pub fn now() -> Instant {
    #[cfg(test)]
    if let Some(now) = virtual_time::now() {
        return now;
    }
    Instant::now()
}

/// A slot for at most one pending timer, like the `*_source` attributes of 0.2.
///
/// Starting it again replaces the pending timer; dropping it cancels.
#[derive(Default)]
pub struct Timer(Rc<Slot>);

#[derive(Default)]
struct Slot {
    armed: Cell<bool>,
    generation: Cell<u64>,
}

impl Timer {
    /// Whether a timer is pending. Inside a one-shot callback this is already false.
    pub fn is_set(&self) -> bool {
        self.0.armed.get()
    }

    pub fn cancel(&self) {
        self.0.arm(false);
    }

    /// Run `callback` once after `delay`.
    pub fn start(&self, delay: Duration, callback: impl FnOnce() + 'static) {
        let generation = self.0.arm(true);
        let slot = Rc::downgrade(&self.0);
        after(delay, move || {
            if let Some(slot) = slot.upgrade()
                && slot.generation.get() == generation
            {
                slot.armed.set(false);
                callback();
            }
        });
    }

    /// Run `callback` every `interval` until it breaks. The slot stays set while it runs.
    pub fn repeat(&self, interval: Duration, callback: impl FnMut() -> ControlFlow<()> + 'static) {
        let generation = self.0.arm(true);
        Slot::tick(&self.0, generation, interval, callback);
    }
}

impl Slot {
    fn arm(&self, armed: bool) -> u64 {
        self.armed.set(armed);
        self.generation.set(self.generation.get() + 1);
        self.generation.get()
    }

    fn tick(
        slot: &Rc<Self>,
        generation: u64,
        interval: Duration,
        mut callback: impl FnMut() -> ControlFlow<()> + 'static,
    ) {
        let slot = Rc::downgrade(slot);
        after(interval, move || {
            let current = || {
                slot.upgrade()
                    .filter(|slot| slot.generation.get() == generation)
            };
            if current().is_none() {
                return;
            }
            let flow = callback();
            // The callback may have cancelled or restarted this very slot.
            let Some(slot) = current() else { return };
            match flow {
                ControlFlow::Continue(()) => Self::tick(&slot, generation, interval, callback),
                ControlFlow::Break(()) => slot.armed.set(false),
            }
        });
    }
}

/// Timers under the control of a test: nothing fires until the test advances the clock.
#[cfg(test)]
pub mod virtual_time {
    use super::*;
    use std::cell::RefCell;

    /// When it is due, its number and what to call.
    type Scheduled = (Duration, u64, Box<dyn FnOnce()>);

    struct Clock {
        base: Instant,
        elapsed: Duration,
        scheduled: u64,
        pending: Vec<Scheduled>,
    }

    thread_local! {
        static CLOCK: RefCell<Option<Clock>> = const { RefCell::new(None) };
    }

    /// Virtual time on this thread for as long as the guard lives.
    pub struct VirtualTime(());

    impl VirtualTime {
        #[allow(clippy::new_without_default)]
        pub fn new() -> Self {
            CLOCK.set(Some(Clock {
                base: Instant::now(),
                elapsed: Duration::ZERO,
                scheduled: 0,
                pending: Vec::new(),
            }));
            Self(())
        }

        /// The remaining delays of all scheduled callbacks, cancelled ones included.
        pub fn pending(&self) -> Vec<Duration> {
            CLOCK.with_borrow(|clock| {
                let clock = clock.as_ref().unwrap();
                clock
                    .pending
                    .iter()
                    .map(|(due, ..)| *due - clock.elapsed)
                    .collect()
            })
        }

        /// Move the clock and run everything that falls due, in order.
        pub fn advance(&self, by: Duration) {
            let end = CLOCK.with_borrow(|clock| clock.as_ref().unwrap().elapsed) + by;
            loop {
                let next = CLOCK.with_borrow_mut(|clock| {
                    let clock = clock.as_mut().unwrap();
                    let index = (0..clock.pending.len())
                        .filter(|&index| clock.pending[index].0 <= end)
                        .min_by_key(|&index| (clock.pending[index].0, clock.pending[index].1))?;
                    let (due, _, callback) = clock.pending.swap_remove(index);
                    clock.elapsed = due;
                    Some(callback)
                });
                match next {
                    Some(callback) => callback(),
                    None => break,
                }
            }
            CLOCK.with_borrow_mut(|clock| clock.as_mut().unwrap().elapsed = end);
        }
    }

    impl Drop for VirtualTime {
        fn drop(&mut self) {
            // Taken out first: a dropped callback may own something that touches the clock.
            drop(CLOCK.take());
        }
    }

    pub(super) fn now() -> Option<Instant> {
        CLOCK.with_borrow(|clock| clock.as_ref().map(|clock| clock.base + clock.elapsed))
    }

    /// Take over the callback in virtual time; give it back in real time.
    pub(super) fn schedule<F: FnOnce() + 'static>(delay: Duration, callback: F) -> Option<F> {
        CLOCK.with_borrow_mut(|clock| {
            let Some(clock) = clock else {
                return Some(callback);
            };
            clock.scheduled += 1;
            clock
                .pending
                .push((clock.elapsed + delay, clock.scheduled, Box::new(callback)));
            None
        })
    }
}

#[cfg(test)]
mod tests {
    use super::virtual_time::VirtualTime;
    use super::*;
    use crate::testing::main_loop;

    const SECOND: Duration = Duration::from_secs(1);

    fn counter() -> (Rc<Cell<u32>>, impl Fn() + Clone + 'static) {
        let count = Rc::new(Cell::new(0));
        let inner = count.clone();
        (count, move || inner.set(inner.get() + 1))
    }

    #[test]
    fn a_slot_holds_one_timer_and_cancels_when_dropped() {
        let time = VirtualTime::new();
        let (count, hit) = counter();
        let timer = Timer::default();
        timer.start(SECOND, hit.clone());
        timer.start(2 * SECOND, hit.clone());
        time.advance(SECOND);
        assert!(timer.is_set() && count.get() == 0);
        time.advance(SECOND);
        assert!(!timer.is_set() && count.get() == 1);
        timer.start(SECOND, hit.clone());
        timer.cancel();
        time.advance(SECOND);
        timer.start(SECOND, hit);
        drop(timer);
        time.advance(SECOND);
        assert_eq!(count.get(), 1);
    }

    #[test]
    fn a_repeating_timer_ends_when_told_or_replaced() {
        let time = VirtualTime::new();
        let timer = Rc::new(Timer::default());
        let count = Rc::new(Cell::new(0));
        timer.repeat(SECOND, {
            let count = count.clone();
            move || {
                count.set(count.get() + 1);
                if count.get() == 3 {
                    ControlFlow::Break(())
                } else {
                    ControlFlow::Continue(())
                }
            }
        });
        time.advance(2 * SECOND);
        assert!(timer.is_set() && count.get() == 2);
        time.advance(10 * SECOND);
        assert!(!timer.is_set() && count.get() == 3);
        let (once, hit) = counter();
        timer.repeat(SECOND, {
            let timer = Rc::downgrade(&timer);
            move || {
                timer.upgrade().unwrap().start(SECOND, hit.clone());
                ControlFlow::Continue(())
            }
        });
        time.advance(10 * SECOND);
        assert!(!timer.is_set() && once.get() == 1);
    }

    #[test]
    fn real_timers_run_on_the_main_loop() {
        main_loop(|context| {
            let (count, hit) = counter();
            after(Duration::from_millis(1), hit);
            while count.get() == 0 {
                context.iteration(true);
            }
        });
    }
}
