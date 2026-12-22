use std::cell::Cell;
use std::ops::ControlFlow;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk::glib;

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

pub fn now() -> Instant {
    #[cfg(test)]
    if let Some(now) = virtual_time::now() {
        return now;
    }
    Instant::now()
}

#[derive(Default)]
pub struct Timer(Rc<Slot>);

#[derive(Default)]
struct Slot {
    armed: Cell<bool>,
    generation: Cell<u64>,
}

impl Timer {
    pub fn is_set(&self) -> bool {
        self.0.armed.get()
    }

    pub fn cancel(&self) {
        self.0.arm(false);
    }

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
            let Some(slot) = current() else { return };
            match flow {
                ControlFlow::Continue(()) => Self::tick(&slot, generation, interval, callback),
                ControlFlow::Break(()) => slot.armed.set(false),
            }
        });
    }
}

#[cfg(test)]
pub mod virtual_time {
    use super::*;
    use std::cell::RefCell;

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
            drop(CLOCK.take());
        }
    }

    pub(super) fn now() -> Option<Instant> {
        CLOCK.with_borrow(|clock| clock.as_ref().map(|clock| clock.base + clock.elapsed))
    }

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
