use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gdk, glib};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use mx4_core::ring_model::Point;

const TIMEOUT: Duration = Duration::from_millis(100);

pub fn ring_origin(pointer: Point, center: Point, radius: f64, output: (i32, i32)) -> Point {
    let origin = |pointer: f64, center: f64, limit: i32| {
        let limit = f64::from(limit);
        let position = if limit < radius * 2.0 {
            limit / 2.0
        } else {
            pointer.clamp(radius, limit - radius)
        };
        position.round_ties_even() - center
    };
    (
        origin(pointer.0, center.0, output.0),
        origin(pointer.1, center.1, output.1),
    )
}

pub type Pointer = (gdk::Monitor, f64, f64);

pub struct PointerLocator(Rc<RefCell<Option<Probe>>>);

struct Probe {
    windows: Vec<gtk::Window>,
    timeout: Option<glib::SourceId>,
    found: Box<dyn FnOnce(Option<Pointer>)>,
}

impl PointerLocator {
    pub fn locate(display: &gdk::Display, found: impl FnOnce(Option<Pointer>) + 'static) -> Self {
        let locator = Self::new(found);
        let windows: Vec<gtk::Window> = display
            .monitors()
            .iter::<gdk::Monitor>()
            .flatten()
            .map(|monitor| locator.probe_window(monitor))
            .collect();
        if let Some(probe) = locator.0.borrow_mut().as_mut() {
            probe.windows = windows.clone();
        }
        for window in windows {
            window.present();
        }
        // Last, because the first window initialises the renderer, which can outlast the wait.
        locator.arm(TIMEOUT);
        locator
    }

    fn new(found: impl FnOnce(Option<Pointer>) + 'static) -> Self {
        Self(Rc::new(RefCell::new(Some(Probe {
            windows: Vec::new(),
            timeout: None,
            found: Box::new(found),
        }))))
    }

    fn arm(&self, timeout: Duration) {
        let mut slot = self.0.borrow_mut();
        let Some(probe) = slot.as_mut() else {
            return;
        };
        let weak = Rc::downgrade(&self.0);
        probe.timeout = Some(glib::timeout_add_local_once(timeout, move || {
            if let Some(slot) = weak.upgrade() {
                // GLib panics when a running source is removed.
                if let Some(probe) = slot.borrow_mut().as_mut() {
                    probe.timeout = None;
                }
                finish(&slot, None);
            }
        }));
    }

    fn probe_window(&self, monitor: gdk::Monitor) -> gtk::Window {
        // Opposite anchors stretch only a resizable window.
        let window = gtk::Window::builder().decorated(false).build();
        window.add_css_class("mx4-ring");
        window.init_layer_shell();
        window.set_namespace(Some("mx4-ring-pointer"));
        window.set_monitor(Some(&monitor));
        window.set_layer(Layer::Overlay);
        window.set_keyboard_mode(KeyboardMode::None);
        // -1 also covers panels, so that coordinates start at the corner of the output.
        window.set_exclusive_zone(-1);
        for edge in [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom] {
            window.set_anchor(edge, true);
        }
        let area = gtk::DrawingArea::new();
        area.set_draw_func(|_, cr, _, _| {
            // A widget that paints nothing may commit no buffer, and then receives no enter event.
            cr.set_source_rgba(0.0, 0.0, 0.0, 0.0);
            let _ = cr.paint();
        });
        window.set_child(Some(&area));
        let motion = gtk::EventControllerMotion::new();
        let weak = Rc::downgrade(&self.0);
        motion.connect_enter(move |_, x, y| {
            if let Some(slot) = weak.upgrade() {
                finish(&slot, Some((monitor.clone(), x, y)));
            }
        });
        window.add_controller(motion);
        window
    }
}

impl Drop for PointerLocator {
    fn drop(&mut self) {
        close(&self.0);
    }
}

fn close(slot: &RefCell<Option<Probe>>) -> Option<Box<dyn FnOnce(Option<Pointer>)>> {
    let probe = slot.take()?;
    if let Some(timeout) = probe.timeout {
        timeout.remove();
    }
    for window in probe.windows {
        window.destroy();
    }
    Some(probe.found)
}

fn finish(slot: &RefCell<Option<Probe>>, pointer: Option<Pointer>) {
    if let Some(found) = close(slot) {
        found(pointer);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn origin_clamps_visible_faces_instead_of_transparent_padding() {
        for (pointer, center, radius, output, expected) in [
            (
                (1000.0, 600.0),
                (390.0, 220.0),
                96.0,
                (2560, 1440),
                (610.0, 380.0),
            ),
            (
                (325.13, 633.79),
                (390.0, 220.0),
                96.0,
                (1440, 900),
                (-65.0, 414.0),
            ),
            (
                (900.0, 600.0),
                (585.0, 330.0),
                144.0,
                (1440, 900),
                (315.0, 270.0),
            ),
            (
                (0.0, 0.0),
                (390.0, 220.0),
                96.0,
                (2560, 1440),
                (-294.0, -124.0),
            ),
            (
                (2559.0, 1439.0),
                (390.0, 220.0),
                96.0,
                (2560, 1440),
                (2074.0, 1124.0),
            ),
            (
                (200.0, 200.0),
                (585.0, 330.0),
                144.0,
                (800, 600),
                (-385.0, -130.0),
            ),
            (
                (0.0, 0.0),
                (390.0, 220.0),
                96.0,
                (100, 80),
                (-340.0, -180.0),
            ),
        ] {
            assert_eq!(ring_origin(pointer, center, radius, output), expected);
        }
    }

    #[test]
    fn the_wait_starts_only_when_armed_and_never_after_an_answer() {
        crate::testing::main_loop(|context| {
            let answers = Rc::new(Cell::new(0));
            let count = answers.clone();
            let locator = PointerLocator::new(move |_| count.set(count.get() + 1));
            let waits = |locator: &PointerLocator| {
                let slot = locator.0.borrow();
                slot.as_ref().is_some_and(|probe| probe.timeout.is_some())
            };
            assert!(!waits(&locator));
            finish(&locator.0, None);
            locator.arm(Duration::ZERO);
            context.iteration(false);
            assert!(!waits(&locator) && answers.get() == 1);
        });
    }

    fn probe(timeout: Duration) -> (PointerLocator, Rc<Cell<u32>>, Vec<gtk::Window>) {
        let answers = Rc::new(Cell::new(0));
        let count = answers.clone();
        let locator = PointerLocator::new(move |pointer| {
            assert!(pointer.is_none());
            count.set(count.get() + 1);
        });
        let windows = vec![gtk::Window::new(), gtk::Window::new()];
        locator.0.borrow_mut().as_mut().unwrap().windows = windows.clone();
        locator.arm(timeout);
        (locator, answers, windows)
    }

    fn open(windows: &[gtk::Window]) -> usize {
        let open = gtk::Window::list_toplevels();
        let is_open = |window: &&gtk::Window| open.contains(window.upcast_ref());
        windows.iter().filter(is_open).count()
    }

    #[gtk::test]
    #[ignore = "needs a display"]
    fn an_answer_closes_every_layer_and_comes_once() {
        let (locator, answers, windows) = probe(TIMEOUT);
        assert_eq!(open(&windows), 2);
        finish(&locator.0, None);
        finish(&locator.0, None);
        assert_eq!((answers.get(), open(&windows)), (1, 0));
    }

    #[gtk::test]
    #[ignore = "needs a display"]
    fn a_silent_pointer_times_out_once() {
        let (locator, answers, windows) = probe(Duration::from_millis(5));
        while answers.get() == 0 {
            glib::MainContext::default().iteration(true);
        }
        finish(&locator.0, None);
        assert_eq!((answers.get(), open(&windows)), (1, 0));
    }

    #[gtk::test]
    #[ignore = "needs a display"]
    fn dropping_the_locator_closes_the_layers_without_an_answer() {
        let (locator, answers, windows) = probe(TIMEOUT);
        let slot = locator.0.clone();
        drop(locator);
        finish(&slot, None);
        assert_eq!((answers.get(), open(&windows)), (0, 0));
    }
}
