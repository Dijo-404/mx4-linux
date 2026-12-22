//! Native interaction tests. They need a display; a private one is enough:
//!
//! ```sh
//! gtk4-broadwayd :7 &
//! GDK_BACKEND=broadway BROADWAY_DISPLAY=:7 cargo test -p mx4-linux ring -- --ignored
//! ```

use super::*;
use fixture::*;
use mx4_core::config::{Adjustment, Step, default_config};

/// Small helpers, so that the cases below read like the interaction they test.
mod fixture {
    use super::*;

    type Log<T> = Rc<RefCell<Vec<T>>>;

    pub struct Fixture {
        pub ring: Rc<ActionsRing>,
        pub selected: Log<String>,
        pub dismissed: Rc<Cell<u32>>,
        pub adjusted: Log<Direction>,
        pub accept: Rc<Cell<bool>>,
    }

    impl std::ops::Deref for Fixture {
        type Target = ActionsRing;
        fn deref(&self) -> &ActionsRing {
            &self.ring
        }
    }

    impl Fixture {
        pub fn new() -> Self {
            set_animations(true);
            let selected = Log::default();
            let dismissed = Rc::new(Cell::new(0));
            let adjusted = Log::default();
            let accept = Rc::new(Cell::new(true));
            let callbacks = RingCallbacks {
                selected: Box::new({
                    let log = selected.clone();
                    move |id| log.borrow_mut().push(id.to_owned())
                }),
                dismissed: Box::new({
                    let count = dismissed.clone();
                    move || count.set(count.get() + 1)
                }),
                hovered: Box::new(|| {}),
                adjusted: Box::new({
                    let (log, accept) = (adjusted.clone(), accept.clone());
                    move |id, direction| {
                        assert_eq!(id, "copy");
                        log.borrow_mut().push(direction);
                        accept.get()
                    }
                }),
            };
            let fixture = Self {
                ring: ActionsRing::new(None, callbacks),
                selected,
                dismissed,
                adjusted,
                accept,
            };
            fixture.show(default_config());
            fixture
        }

        /// Show a preview, at rest.
        pub fn show(&self, config: Config) {
            self.show_ring(config, false, true).unwrap();
            self.settle();
        }

        /// Show for real, at rest.
        pub fn show_live(&self, config: Config, held: bool) {
            self.show_ring(config, held, false).unwrap();
            self.settle();
        }

        /// Finish all animations and allocate the window.
        pub fn settle(&self) {
            self.motion.borrow_mut().finish();
            self.apply_frame(monotonic());
            self.allocate();
        }

        pub fn allocate(&self) {
            let geometry = self.geometry.get();
            let popup = (geometry.size(WIDTH), geometry.size(HEIGHT));
            let (width, height) = self.output.get().unwrap_or(popup);
            self.window.allocate(width, height, -1, None);
        }

        /// The surface position of a layout position.
        pub fn at(&self, position: Point) -> Point {
            let (x, y) = self.geometry.get().point(position);
            let (left, top) = self.origin.get();
            (x + left, y + top)
        }

        pub fn root(&self, index: usize) -> Point {
            let (dx, dy) = button_center(index);
            self.at((CENTER_X + dx, CENTER_Y + dy))
        }

        pub fn child(&self, index: usize) -> Point {
            self.at(self.child_positions.borrow()[index])
        }

        pub fn center(&self) -> Point {
            self.at((CENTER_X, CENTER_Y))
        }

        pub fn point(&self, (x, y): Point) {
            self.pointer_motion(x, y);
        }

        pub fn click(&self, (x, y): Point) {
            self.pointer_press(x, y);
            self.pointer_release(x, y);
        }

        pub fn target(&self, (x, y): Point) -> Option<Face> {
            self.pointer_target(x, y)
        }

        pub fn chosen(&self) -> Vec<String> {
            self.selected.borrow().clone()
        }

        pub fn focused(&self, face: Face) -> bool {
            self.focus().as_ref() == Some(self.button(face).upcast_ref())
        }

        pub fn has_class(&self, face: Face, class: &str) -> bool {
            self.button(face).has_css_class(class)
        }

        pub fn shift(&self, face: Face) -> Point {
            let poses = self.stage.imp().poses.borrow();
            poses[self.button(face).upcast_ref::<gtk::Widget>()].shift
        }

        pub fn bounds(&self, widget: &impl IsA<gtk::Widget>) -> gtk::graphene::Rect {
            widget.compute_bounds(&self.surface).unwrap()
        }

        pub fn middle(&self, widget: &impl IsA<gtk::Widget>) -> Point {
            let center = self.bounds(widget).center();
            (f64::from(center.x()), f64::from(center.y()))
        }

        /// The widget is allocated inside the window, give or take half a pixel of rounding.
        pub fn is_inside(&self, widget: &impl IsA<gtk::Widget>, slack: f32) -> bool {
            let bounds = self.bounds(widget);
            let (width, height) = (self.window.width() as f32, self.window.height() as f32);
            bounds.x() >= -slack
                && bounds.y() >= -slack
                && bounds.x() + bounds.width() <= width + slack
                && bounds.y() + bounds.height() <= height + slack
        }

        /// As on a layer surface that covers an output of 1440 x 900.
        pub fn place_on_output(&self, config: Config, pointer: Option<Point>) {
            self.show_ring(config, false, true).unwrap();
            self.window.set_resizable(true);
            self.place((1440, 900), pointer);
            self.settle();
        }

        pub fn gesture(&self, button: u32) -> gtk::GestureClick {
            let controllers = self.surface.observe_controllers();
            let mut found = controllers
                .iter::<glib::Object>()
                .flatten()
                .filter_map(|object| object.downcast::<gtk::GestureClick>().ok())
                .filter(|gesture| gesture.button() == button);
            let gesture = found.next().unwrap();
            assert!(found.next().is_none());
            assert_eq!(gesture.propagation_phase(), gtk::PropagationPhase::Capture);
            gesture
        }
    }

    pub fn set_animations(enabled: bool) {
        gtk::Settings::default()
            .unwrap()
            .set_gtk_enable_animations(enabled);
    }

    pub fn close_to(a: Point, b: Point, tolerance: f64) -> bool {
        (a.0 - b.0).abs() <= tolerance && (a.1 - b.1).abs() <= tolerance
    }

    pub fn scaled(percent: u16) -> Config {
        Config {
            ring_scale: Some(percent),
            ..default_config()
        }
    }

    pub fn with_groups(mut config: Config, groups: &[(u8, &[&str])]) -> Config {
        let groups = groups.iter().map(|(slot, ids)| {
            let ids = ids.iter().map(|id| (*id).to_owned()).collect();
            (*slot, ids)
        });
        config.ring_groups = Some(groups.collect());
        config
    }

    /// Copy and Paste at three o'clock.
    pub fn grouped() -> Config {
        with_groups(default_config(), &[(2, &["copy", "paste"])])
    }

    /// Six actions at every position.
    pub fn all_groups(mut config: Config) -> Config {
        let ids: Vec<String> = config.actions.keys().take(6).cloned().collect();
        config.ring_groups = Some((0..8).map(|slot| (slot, ids.clone())).collect());
        config
    }

    /// Copy at twelve o'clock, with an adjustment.
    pub fn adjustable() -> Config {
        let mut config = default_config();
        let text = |text: &str| {
            vec![Step::Text {
                text: text.to_owned(),
            }]
        };
        config.actions["copy"].adjustment = Some(Adjustment {
            increase: text("+"),
            decrease: text("-"),
        });
        config.ring[0] = "copy".to_owned();
        config
    }
}

const CORNERS: [Point; 4] = [(0.0, 0.0), (1439.0, 0.0), (0.0, 899.0), (1439.0, 899.0)];
const SCALES: [u16; 3] = [75, 100, 150];
use Direction::{Decrease, Increase};

#[gtk::test]
#[ignore = "needs a display"]
fn faces_and_labels_stay_on_the_output_in_every_corner() {
    let ring = Fixture::new();
    for (scale, pointer) in SCALES
        .iter()
        .flat_map(|scale| CORNERS.map(|corner| (*scale, corner)))
    {
        ring.place_on_output(scaled(scale), Some(pointer));
        assert_eq!((ring.window.width(), ring.window.height()), (1440, 900));
        let radius = 96.0 * f64::from(scale) / 100.0;
        let expected = (
            pointer.0.clamp(radius, 1440.0 - radius),
            pointer.1.clamp(radius, 900.0 - radius),
        );
        assert!(close_to(ring.middle(&ring.close), expected, 1.0));
        for (index, root) in ring.roots.iter().enumerate() {
            assert!(ring.is_inside(&root.button, 0.0));
            let position = ring.middle(&root.button);
            assert_eq!(ring.target(position), Some(Face::Root(index)));
            ring.point(position);
            assert_eq!(ring.state().selected, Some(index));
            ring.settle();
            // Fractional CSS padding at 75%/150% rounds by up to half a pixel.
            assert!(
                ring.is_inside(&ring.callout, 1.0),
                "{scale} {pointer:?} {index}"
            );
        }
        ring.click(ring.middle(&ring.roots[7].button));
        assert_eq!(ring.selected.take(), ["workspace-previous"]);
    }
    assert_eq!(ring.dismissed.get(), 0);
}

#[gtk::test]
#[ignore = "needs a display"]
fn every_group_of_six_stays_on_the_output_and_clickable_in_every_corner() {
    let ring = Fixture::new();
    for (scale, pointer) in SCALES
        .iter()
        .flat_map(|scale| CORNERS.map(|corner| (*scale, corner)))
    {
        ring.place_on_output(all_groups(scaled(scale)), Some(pointer));
        for slot in 0..8 {
            ring.commit(slot);
            ring.settle();
            for (index, child) in ring.children.iter().enumerate() {
                assert!(ring.is_inside(&child.button, 0.0));
                let position = ring.middle(&child.button);
                assert_eq!(ring.target(position), Some(Face::Child(index)));
                ring.point(position);
                assert_eq!(ring.child_selected.get(), Some(index));
                ring.settle();
                assert!(ring.is_inside(&ring.callout, 1.0));
                ring.secondary_press(position.0, position.1);
                assert!(ring.visible());
            }
        }
        ring.click(ring.child(5));
        assert_eq!(ring.selected.take(), ["copy"]);
    }
    assert_eq!(ring.dismissed.get(), 0);
}

#[gtk::test]
#[ignore = "needs a display"]
fn an_unknown_pointer_centers_the_ring_and_a_plain_window_forgets_the_output() {
    let ring = Fixture::new();
    ring.place_on_output(scaled(150), Some((0.0, 0.0)));
    ring.place((1440, 900), None);
    ring.settle();
    assert!(close_to(ring.middle(&ring.close), (720.0, 450.0), 1.0));
    assert_eq!(ring.target((720.0, 450.0)), Some(Face::Center));
    ring.show(scaled(75));
    assert_eq!((ring.origin.get(), ring.output.get()), ((0.0, 0.0), None));
    for (index, root) in ring.roots.iter().enumerate() {
        assert!(close_to(ring.middle(&root.button), ring.root(index), 1.0));
    }
}

#[gtk::test]
#[ignore = "needs a display"]
fn a_placement_that_ends_after_a_dismissal_cannot_reopen_the_ring() {
    let ring = Fixture::new();
    ring.dismiss();
    ring.motion_preference_changed();
    ring.finish_exit();
    ring.present_at_pointer(None);
    assert!(!ring.presented.get() && !ring.window.is_visible());
    assert_eq!(ring.dismissed.get(), 1);
}

#[gtk::test]
#[ignore = "needs a display"]
fn primary_clicks_are_captured_and_select_only_the_painted_circle() {
    let ring = Fixture::new();
    let (x, y) = ring.root(0);
    let gesture = ring.gesture(1);
    gesture.emit_by_name::<()>("pressed", &[&1i32, &x, &y]);
    assert!(ring.has_class(Face::Root(0), "pressed"));
    gesture.emit_by_name::<()>("released", &[&1i32, &x, &y]);
    ring.roots[1].button.emit_clicked(); // A stale native activation must not run another action.
    assert_eq!(ring.chosen(), ["overview"]);
    assert_eq!(ring.dismissed.get(), 0);

    ring.show(default_config());
    ring.click((x + BUTTON_RADIUS, y + BUTTON_RADIUS)); // The corner of the native button.
    assert_eq!(ring.chosen().len(), 1);
}

#[gtk::test]
#[ignore = "needs a display"]
fn right_clicks_close_only_outside_the_action_circles() {
    let ring = Fixture::new();
    for scale in SCALES {
        for outside in [(0.0, 0.0), (390.0, 220.0), (779.0, 439.0)] {
            ring.show(scaled(scale));
            let (x, y) = ring.at(outside);
            ring.gesture(3)
                .emit_by_name::<()>("pressed", &[&1i32, &x, &y]);
            ring.secondary_press(x, y);
            assert_eq!(ring.dismissed.replace(0), 1);
        }
        ring.show(scaled(scale));
        let (x, y) = ring.root(0);
        ring.secondary_press(x, y);
        assert!(ring.visible());
        // The square corner of the native button.
        let half = BUTTON_RADIUS * f64::from(scale) / 100.0;
        ring.secondary_press(x + half, y + half);
        assert_eq!(ring.dismissed.replace(0), 1);
    }
    ring.show(grouped());
    ring.commit(2);
    ring.settle();
    for (x, y) in [ring.root(2), ring.child(1)] {
        ring.secondary_press(x, y);
        assert_eq!((ring.visible(), ring.group.get()), (true, Some(2)));
    }
    ring.secondary_press(CENTER_X, CENTER_Y - 160.0);
    assert_eq!(ring.dismissed.get(), 1);
    assert!(ring.chosen().is_empty());
}

#[gtk::test]
#[ignore = "needs a display"]
fn a_right_click_outside_cancels_a_captured_press() {
    let ring = Fixture::new();
    let (x, y) = ring.root(0);
    ring.pointer_press(x, y);
    ring.secondary_press(0.0, 0.0);
    ring.pointer_release(x, y);
    ring.roots[0].button.emit_clicked();
    assert!(ring.press.get().is_none() && !ring.has_class(Face::Root(0), "pressed"));
    assert_eq!(ring.dismissed.get(), 1);
    assert!(ring.chosen().is_empty());
}

#[gtk::test]
#[ignore = "needs a display"]
fn native_faces_have_the_diameter_of_their_hit_circles() {
    let ring = Fixture::new();
    for scale in SCALES {
        ring.show(scaled(scale));
        let geometry = ring.geometry.get();
        for root in &ring.roots {
            let bounds = ring.bounds(&root.button);
            let diameter = geometry.size(BUTTON_RADIUS * 2.0) as f32;
            assert!((bounds.width() - diameter).abs() < 0.01);
            assert!((bounds.height() - diameter).abs() < 0.01);
        }
        let diameter = geometry.size(CENTER_RADIUS * 2.0) as f32;
        assert!((ring.bounds(&ring.close).width() - diameter).abs() < 0.01);
        let mark = ring.dot_icon.pixel_size();
        assert_eq!(mark, geometry.size(DOT_ICON_SIZE));
        assert!(mark < geometry.size(DOT_RADIUS * 2.0));
        ring.click(ring.root(0));
        assert_eq!(ring.selected.take(), ["overview"]);
    }
}

#[gtk::test]
#[ignore = "needs a display"]
fn native_activation_runs_once_and_center_or_outside_clicks_run_nothing() {
    let ring = Fixture::new();
    ring.roots[3].button.emit_clicked();
    ring.roots[3].button.emit_clicked();
    assert_eq!(ring.selected.take(), ["workspace-next"]);
    assert!(!ring.visible());
    ring.show(default_config());
    ring.click((0.0, 0.0));
    assert!(ring.visible());
    ring.click(ring.center());
    assert_eq!(ring.dismissed.get(), 1);
    assert!(ring.chosen().is_empty());
}

#[gtk::test]
#[ignore = "needs a display"]
fn arrows_move_the_focus_with_the_highlight_and_enter_uses_it() {
    let ring = Fixture::new();
    ring.roots[2].button.grab_focus();
    assert_eq!(ring.state().selected, Some(2));
    assert!(ring.key_pressed(gdk::Key::Right));
    assert_eq!(ring.state().selected, Some(3));
    assert!(ring.focused(Face::Root(3)) && ring.has_class(Face::Root(3), "selected"));
    assert!(!ring.has_class(Face::Root(2), "selected"));
    assert_eq!(ring.callout_label.text(), "Next workspace");
    assert!(!ring.key_pressed(gdk::Key::a));
    ring.key_pressed(gdk::Key::Return);
    assert_eq!(ring.chosen(), ["workspace-next"]);
    assert!(!ring.key_pressed(gdk::Key::Return));
}

#[gtk::test]
#[ignore = "needs a display"]
fn hovering_opens_a_group_and_leaves_the_parent_action_alone() {
    let ring = Fixture::new();
    ring.show(grouped());
    ring.point(ring.root(2));
    ring.settle();
    assert_eq!((ring.group.get(), ring.child_count()), (Some(2), 2));
    assert_eq!(ring.callout.opacity(), 0.0); // The parent of an open group has no label.
    assert!(!ring.children[2].button.is_visible());
    let tooltip = ring.roots[2].button.tooltip_text().unwrap();
    assert!(tooltip.ends_with("Open action group"));
    ring.point(ring.child(1));
    assert_eq!(ring.child_selected.get(), Some(1));
    assert_eq!(ring.callout_label.text(), "Paste");
    assert!(ring.has_class(Face::Root(2), "selected"));
    assert!(ring.has_class(Face::Child(1), "selected"));
    assert!(ring.chosen().is_empty());
}

#[gtk::test]
#[ignore = "needs a display"]
fn a_straight_walk_to_a_child_keeps_the_group_open() {
    let ring = Fixture::new();
    for scale in SCALES {
        ring.place_on_output(all_groups(scaled(scale)), Some((1439.0, 450.0)));
        let mut crossed = 0;
        for slot in 0..8 {
            ring.commit(slot);
            ring.settle();
            let start = ring.root(slot);
            for index in 0..6 {
                let end = ring.child(index);
                for step in 0..=20 {
                    let part = f64::from(step) / 20.0;
                    let position = (
                        start.0 + (end.0 - start.0) * part,
                        start.1 + (end.1 - start.1) * part,
                    );
                    let target = ring.target(position);
                    let expected = [
                        None,
                        Some(Face::Center),
                        Some(Face::Root(slot)),
                        Some(Face::Child(index)),
                    ];
                    crossed += usize::from(!expected.contains(&target));
                    ring.point(position);
                }
                assert_eq!(ring.group.get(), Some(slot));
                assert_eq!(ring.child_selected.get(), Some(index));
            }
        }
        assert!(crossed > 0); // The walks really pass over other faces.
        ring.click(ring.child(5));
        assert_eq!(ring.selected.take(), ["copy"]);
    }
}

#[gtk::test]
#[ignore = "needs a display"]
fn resting_on_another_face_switches_or_closes_the_group() {
    let ring = Fixture::new();
    ring.show(with_groups(
        default_config(),
        &[(2, &["copy", "paste"]), (3, &["copy"])],
    ));
    let rest = || {
        assert!(ring.dwell.borrow().is_some());
        while ring.dwell.borrow().is_some() {
            glib::MainContext::default().iteration(true);
        }
    };
    ring.point(ring.root(2));
    ring.point(ring.root(3));
    assert_eq!(ring.group.get(), Some(2));
    rest();
    assert_eq!(
        (ring.group.get(), ring.state().selected),
        (Some(3), Some(3))
    );
    ring.point(ring.root(4));
    assert_eq!(ring.group.get(), Some(3));
    rest();
    assert_eq!((ring.group.get(), ring.state().selected), (None, Some(4)));
}

#[gtk::test]
#[ignore = "needs a display"]
fn moving_on_cancels_the_dwell_and_a_click_does_not_wait_for_it() {
    let ring = Fixture::new();
    let interrupts: [fn(&Fixture); 4] = [
        |ring| ring.point(ring.root(2)),
        |ring| ring.pointer_leave(),
        |ring| ring.pointer_press(ring.root(4).0, ring.root(4).1),
        |ring| ring.hide_ring(false),
    ];
    for interrupt in interrupts {
        ring.show(grouped());
        ring.point(ring.root(2));
        ring.point(ring.root(4));
        assert!(ring.dwell.borrow().is_some());
        interrupt(&ring);
        assert!(ring.dwell.borrow().is_none());
    }
    ring.show(grouped());
    ring.point(ring.root(2));
    ring.point(ring.root(4));
    ring.click(ring.root(4));
    assert_eq!(ring.chosen(), ["paste"]);
}

#[gtk::test]
#[ignore = "needs a display"]
fn jitter_off_the_faces_keeps_the_keyboard_selection() {
    let ring = Fixture::new();
    let (x, y) = ring.center();
    ring.point((x, y));
    ring.key_pressed(gdk::Key::Right);
    ring.key_pressed(gdk::Key::Right);
    ring.point((x + 1.0, y));
    ring.pointer_leave();
    assert_eq!(ring.state().selected, Some(1));
    ring.key_pressed(gdk::Key::Return);
    assert_eq!(ring.selected.take(), ["screenshot"]);

    ring.show(grouped());
    ring.commit(2);
    ring.settle();
    ring.key_pressed(gdk::Key::Right);
    ring.point((x + 1.0, y));
    assert_eq!(ring.child_selected.get(), Some(1));
    let (x, y) = ring.child(1);
    ring.point((x, y));
    ring.key_pressed(gdk::Key::Escape);
    ring.point((x + 1.0, y));
    assert_eq!(ring.state().selected, Some(2));
}

#[gtk::test]
#[ignore = "needs a display"]
fn clicking_the_parent_while_its_group_grows_cannot_run_a_child() {
    let ring = Fixture::new();
    ring.show(grouped());
    ring.point(ring.root(2));
    ring.motion.borrow_mut().group_reveal.set(0.0);
    assert_eq!(ring.target(ring.child(1)), None);
    ring.click(ring.root(2));
    assert_eq!((ring.visible(), ring.group.get()), (true, Some(2)));
    assert_eq!(ring.child_selected.get(), Some(0));
    ring.motion.borrow_mut().group_reveal.set(1.0);
    ring.click(ring.child(1));
    assert_eq!(ring.chosen(), ["paste"]);
}

#[gtk::test]
#[ignore = "needs a display"]
fn every_way_to_choose_a_child_runs_it_once() {
    let ring = Fixture::new();
    let choices: [fn(&Fixture); 4] = [
        |ring| ring.click(ring.child(1)),
        |ring| assert!(ring.key_pressed(gdk::Key::_2)),
        |ring| {
            ring.key_pressed(gdk::Key::Down);
            assert!(ring.focused(Face::Child(1)));
            ring.key_pressed(gdk::Key::Return);
        },
        |ring| ring.children[1].button.emit_clicked(),
    ];
    for choose in choices {
        ring.show(grouped());
        ring.commit(2);
        assert!(ring.focused(Face::Child(0)));
        assert_eq!(ring.child_selected.get(), Some(0));
        ring.settle();
        choose(&ring);
        ring.children[1].button.emit_clicked();
        assert_eq!(ring.selected.take(), ["paste"]);
        assert!(!ring.visible());
        while glib::MainContext::default().iteration(false) {}
    }
}

#[gtk::test]
#[ignore = "needs a display"]
fn releasing_the_held_button_runs_an_action_or_opens_a_group() {
    let ring = Fixture::new();
    ring.show_ring(grouped(), true, true).unwrap();
    ring.motion(100.0, 0.0);
    assert!(ring.has_class(Face::Root(2), "selected"));
    ring.release_button();
    assert!(ring.visible() && !ring.state().held);
    assert_eq!(
        (ring.group.get(), ring.child_selected.get()),
        (Some(2), Some(0))
    );
    assert!(ring.chosen().is_empty());
    ring.key_pressed(gdk::Key::Return);
    assert_eq!(ring.selected.take(), ["copy"]);

    ring.show_ring(grouped(), true, true).unwrap();
    ring.release_button(); // A short click latches.
    assert!(ring.visible() && !ring.state().held);
    ring.show_ring(grouped(), true, true).unwrap();
    ring.motion(0.0, -100.0);
    ring.release_button();
    assert_eq!(ring.chosen(), ["overview"]);
}

#[gtk::test]
#[ignore = "needs a display"]
fn escape_returns_to_the_parent_and_then_closes() {
    let ring = Fixture::new();
    for back in [gdk::Key::Escape, gdk::Key::BackSpace] {
        ring.show(grouped());
        ring.commit(2);
        ring.key_pressed(back);
        assert!(ring.visible() && ring.focused(Face::Root(2)));
        assert_eq!((ring.group.get(), ring.state().selected), (None, Some(2)));
        // Closing children shrink away in place but can no longer be hit.
        let children = || ring.children.iter().map(|child| &child.button);
        assert!(children().any(|child| child.is_visible()));
        assert!(!children().any(|child| child.is_visible() && child.can_target()));
        ring.settle();
        assert!(!children().any(|child| child.is_visible()));
        ring.key_pressed(gdk::Key::Escape);
        assert_eq!(ring.dismissed.replace(0), 1);
    }
    ring.show_ring(grouped(), true, true).unwrap();
    ring.motion(100.0, 0.0);
    ring.key_pressed(gdk::Key::Escape);
    ring.release_button();
    ring.hide_ring(false);
    assert!(ring.group.get().is_none() && ring.tick.borrow().is_none());
    assert_eq!(ring.dismissed.get(), 1);
    assert!(ring.chosen().is_empty());
}

#[gtk::test]
#[ignore = "needs a display"]
fn the_focused_close_dot_never_runs_the_selected_action() {
    let ring = Fixture::new();
    for key in [gdk::Key::Return, gdk::Key::space] {
        ring.show(default_config());
        ring.roots[3].button.grab_focus();
        ring.close.grab_focus();
        assert!(ring.key_pressed(key));
        assert_eq!(ring.dismissed.replace(0), 1);
    }
    assert!(ring.chosen().is_empty());
}

#[gtk::test]
#[ignore = "needs a display"]
fn reduced_motion_jumps_and_leaves_no_frame_callback() {
    let ring = Fixture::new();
    ring.show(grouped());
    ring.commit(2);
    assert!(ring.tick.borrow().is_some());
    set_animations(false);
    assert!(ring.tick.borrow().is_none());
    assert!(ring.window.has_css_class("reduced-motion"));
    assert!(!ring.motion.borrow().active(monotonic()));
    assert_eq!(ring.surface.opacity(), 1.0);
    assert_eq!(ring.child_growth(1, 2, monotonic()), 1.0);
    ring.show_ring(default_config(), false, true).unwrap();
    assert!(ring.tick.borrow().is_none() && ring.group.get().is_none());
    assert_eq!(ring.shift(Face::Root(0)), (0.0, 0.0));
    ring.dismiss();
    assert_eq!(ring.dismissed.get(), 1);
    assert!(!ring.exiting.get() && !ring.window.is_visible());
    set_animations(true);
}

#[gtk::test]
#[ignore = "needs a display"]
fn the_settings_are_watched_only_while_the_ring_is_mapped() {
    let ring = Fixture::new();
    let connection = ring.settings_handler.take();
    assert!(connection.is_some());
    ring.settings_handler.set(connection);
    ring.hide_ring(false);
    assert!(ring.settings_handler.take().is_none());
}

#[gtk::test]
#[ignore = "needs a display"]
fn dropping_the_ring_removes_its_window() {
    let ring = Fixture::new();
    let window = ring.window.downgrade();
    drop(ring);
    while glib::MainContext::default().iteration(false) {}
    assert!(window.upgrade().is_none());
}

#[gtk::test]
#[ignore = "needs a display"]
fn only_group_parents_are_expandable() {
    let ring = Fixture::new();
    let expandable = |index: usize| {
        let button = &ring.roots[index].button;
        gtk::test_accessible_has_state(button, gtk::AccessibleState::Expanded)
    };
    ring.show(grouped());
    assert!(expandable(2) && !expandable(0));
    ring.commit(2);
    ring.show(default_config());
    assert!(!expandable(2));
}

#[gtk::test]
#[ignore = "needs a display"]
fn frames_stop_when_every_transition_is_over() {
    let ring = Fixture::new();
    ring.show_ring(grouped(), false, true).unwrap();
    let start = ring.motion.borrow().reveal.started();
    for elapsed in [0.0, 0.005, 0.017] {
        assert!(ring.tick(start + elapsed));
    }
    ring.commit(2);
    assert!(ring.tick.borrow().is_some());
    ring.stop_animation();
    assert!(!ring.tick(start + 5.0));
    assert!(ring.tick.borrow().is_none());
    assert_eq!(ring.motion.borrow().group_reveal.value(start + 5.0), 1.0);
}

#[gtk::test]
#[ignore = "needs a display"]
fn faces_burst_from_the_center_while_their_targets_stay_final() {
    let ring = Fixture::new();
    ring.show_ring(default_config(), false, true).unwrap();
    ring.allocate();
    let start = ring.motion.borrow().reveal.started();
    for elapsed in [0.0, 0.03, OPEN_DURATION] {
        ring.apply_frame(start + elapsed);
        assert_eq!(ring.surface.opacity(), 1.0);
        for (index, root) in ring.roots.iter().enumerate() {
            let position = ring.root(index);
            assert_eq!(ring.target(position), Some(Face::Root(index)));
            assert!(close_to(ring.middle(&root.button), position, 1.0));
            let (dx, dy) = button_center(index);
            let shift = ring.shift(Face::Root(index));
            if elapsed == 0.0 {
                assert!(close_to(shift, (-dx, -dy), 1e-9));
            } else if elapsed == OPEN_DURATION {
                assert!(close_to(shift, (0.0, 0.0), 1e-9));
            }
        }
    }
}

#[gtk::test]
#[ignore = "needs a display"]
fn a_choice_runs_at_once_and_then_collapses_without_input() {
    let ring = Fixture::new();
    ring.click(ring.root(3));
    assert_eq!(ring.chosen(), ["workspace-next"]);
    assert!(!ring.visible() && ring.exiting.get());
    assert!(ring.has_class(Face::Root(3), "chosen"));
    assert_eq!(ring.target(ring.root(3)), None);
    let start = ring.motion.borrow().exit.started();
    ring.apply_frame(start + EXIT_DURATION / 2.0);
    let ((dx, dy), (x, y)) = (button_center(3), ring.shift(Face::Root(3)));
    assert!((0.0..1.0).contains(&(x / -dx)) && (0.0..1.0).contains(&(y / -dy)));
    ring.stop_animation();
    assert!(!ring.tick(start + EXIT_DURATION + 0.01));
    assert!(!ring.exiting.get() && !ring.window.is_visible());
    assert!(!ring.has_class(Face::Root(3), "chosen"));

    ring.show(default_config());
    ring.dismiss();
    assert!(ring.exiting.get());
    ring.show(default_config()); // Reopened during the collapse.
    assert!(!ring.exiting.get() && ring.visible() && ring.window.is_visible());
}

#[gtk::test]
#[ignore = "needs a display"]
fn the_close_dot_is_red_only_while_nothing_would_be_chosen() {
    let ring = Fixture::new();
    let red = || ring.has_class(Face::Center, "cancel");
    assert!(red());
    ring.point(ring.root(0));
    assert!(!red() && ring.has_class(Face::Root(0), "selected"));
    ring.point(ring.center());
    assert!(red());
    ring.key_pressed(gdk::Key::Left);
    assert!(!red());

    ring.show(grouped());
    ring.point(ring.root(2));
    assert!(!red());
    ring.settle();
    for nothing in [ring.center(), (CENTER_X, 30.0)] {
        ring.point(nothing);
        assert!(red() && ring.group.get() == Some(2));
        ring.point(ring.child(1));
        assert!(!red());
    }
}

#[gtk::test]
#[ignore = "needs a display"]
fn labels_wait_and_sit_on_the_outward_side_with_their_whole_text() {
    let ring = Fixture::new();
    ring.point(ring.root(2));
    let started = ring.motion.borrow().label.started();
    assert!(started > monotonic() + LABEL_DELAY / 2.0);
    ring.apply_frame(started - 0.01);
    assert_eq!(ring.callout.opacity(), 0.0);
    ring.apply_frame(started + LABEL_FADE);
    assert_eq!(ring.callout.opacity(), 1.0);
    for (index, label) in [
        (2, "Terminal"),
        (3, "Next workspace"),
        (6, "Undo"),
        (7, "Previous workspace"),
    ] {
        ring.point(ring.root(index));
        ring.allocate();
        assert_eq!(ring.callout_label.text(), label);
        assert!(!ring.callout_label.layout().is_ellipsized());
        let (bounds, (x, y)) = (ring.bounds(&ring.callout), ring.root(index));
        let (left, right) = (bounds.x(), bounds.x() + bounds.width());
        if index < 4 {
            assert!(f64::from(left) >= x + BUTTON_RADIUS);
        } else {
            assert!(f64::from(right) <= x - BUTTON_RADIUS);
        }
        let (top, bottom) = (bounds.y(), bounds.y() + bounds.height());
        assert!(f64::from(top) < y && y < f64::from(bottom));
    }
}

#[gtk::test]
#[ignore = "needs a display"]
fn a_new_scale_applies_to_a_label_before_the_first_frame() {
    let ring = Fixture::new();
    let widths = [75, 100, 150].map(|scale| {
        ring.show(scaled(scale));
        ring.focus_action(3);
        ring.allocate();
        assert!(!ring.callout_label.layout().is_ellipsized());
        ring.bounds(&ring.callout).width()
    });
    assert!(widths[0] < widths[1] && widths[1] < widths[2]);
}

#[gtk::test]
#[ignore = "needs a display"]
fn the_wheel_adjusts_the_face_under_the_pointer_and_keeps_the_ring_open() {
    let ring = Fixture::new();
    ring.show_live(adjustable(), false);
    let (x, y) = ring.root(0);
    assert!(ring.adjust_at(x, y, 0.0, -1.0));
    assert!(ring.adjust_at(x, y, 0.0, 1.0));
    assert!(ring.adjust_at(x, y, 1.0, 0.0));
    assert_eq!(ring.adjusted.take(), [Increase, Decrease, Increase]);
    assert!(ring.visible() && ring.chosen().is_empty());
    let hint = ring.roots[0].button.tooltip_text().unwrap();
    assert!(hint.contains("Scroll to adjust"));
    for (x, y, dx, dy) in [
        (x + 26.0, y + 26.0, 0.0, 1.0),
        (0.0, 0.0, 0.0, 1.0),
        (x, y, 0.0, f64::NAN),
        (x, y, 0.0, 0.0),
        (f64::NAN, y, 0.0, 1.0),
    ] {
        assert!(!ring.adjust_at(x, y, dx, dy));
    }
    ring.accept.set(false);
    assert!(!ring.adjust_at(x, y, 0.0, 1.0));

    ring.adjusted.take();
    let config = with_groups(adjustable(), &[(2, &["copy", "paste"])]);
    ring.show_live(config.clone(), false);
    ring.commit(2);
    let (x, y) = ring.child(0);
    ring.motion.borrow_mut().group_reveal.set(0.0);
    ring.adjust_at(x, y, 0.0, -1.0);
    assert!(ring.adjusted.borrow().is_empty()); // Not yet revealed.
    ring.motion.borrow_mut().group_reveal.set(1.0);
    ring.adjust_at(x, y, 1.0, 0.0);
    assert_eq!(ring.adjusted.take(), [Increase]);
    ring.show(config);
    let (x, y) = ring.root(0);
    assert!(!ring.adjust_at(x, y, 0.0, -1.0));
    assert!(ring.adjusted.borrow().is_empty()); // A preview runs nothing.
}

#[gtk::test]
#[ignore = "needs a display"]
fn an_adjustment_during_a_hold_latches_the_ring_once() {
    let ring = Fixture::new();
    ring.show_live(adjustable(), true);
    ring.motion(0.0, -100.0);
    let (x, y) = ring.root(0);
    assert!(ring.adjust_at(x, y, 0.0, -1.0));
    ring.release_button();
    assert!(ring.visible() && !ring.state().held && ring.chosen().is_empty());
    ring.show_live(adjustable(), true);
    ring.motion(0.0, -100.0);
    ring.release_button();
    assert_eq!(ring.chosen(), ["copy"]);
}

#[gtk::test]
#[ignore = "needs a display"]
fn a_horizontal_drag_adjusts_its_first_face_and_is_no_click() {
    let ring = Fixture::new();
    for scale in SCALES {
        let mut config = adjustable();
        config.ring_scale = Some(scale);
        ring.show_live(config, false);
        let unit = f64::from(scale) / 100.0;
        let (x, y) = ring.root(0);
        ring.pointer_press(x, y);
        ring.pointer_drag(22.0 * unit, 2.0 * unit);
        ring.point(ring.root(2)); // Pinned: another face under the pointer changes nothing.
        ring.pointer_drag(10.0 * unit, 0.0);
        ring.pointer_release(x + 10.0 * unit, y);
        assert_eq!(ring.adjusted.take(), [Increase, Increase, Decrease]);
        assert!(ring.visible() && ring.chosen().is_empty());
    }
    // A refused step and a way back to the start are no click either.
    ring.accept.set(false);
    ring.show_live(adjustable(), false);
    let (x, y) = ring.root(0);
    ring.pointer_press(x, y);
    ring.pointer_drag(30.0, 0.0);
    ring.pointer_drag(0.0, 0.0);
    ring.pointer_release(x, y);
    assert!(ring.visible() && ring.chosen().is_empty());
    // Below the threshold it is an ordinary click.
    ring.adjusted.take();
    ring.show_live(adjustable(), false);
    ring.pointer_press(x, y);
    ring.pointer_drag(9.0, 2.0);
    ring.pointer_release(x + 9.0, y + 2.0);
    ring.roots[0].button.emit_clicked();
    assert_eq!(ring.chosen(), ["copy"]);
    assert!(ring.adjusted.borrow().is_empty());
}

#[gtk::test]
#[ignore = "needs a display"]
fn a_child_drag_keeps_its_group_until_the_group_changes() {
    let ring = Fixture::new();
    ring.show_live(
        with_groups(adjustable(), &[(2, &["copy", "paste"]), (3, &["copy"])]),
        false,
    );
    ring.commit(2);
    ring.settle();
    let (x, y) = ring.child(0);
    ring.pointer_press(x, y);
    ring.pointer_drag(-22.0, 0.0);
    ring.point(ring.root(6));
    ring.pointer_leave();
    assert_eq!(ring.group.get(), Some(2));
    ring.pointer_release(x - 22.0, y);
    assert_eq!(ring.adjusted.take(), [Decrease, Decrease]);
    assert!(ring.visible() && ring.chosen().is_empty());
    ring.pointer_press(x, y);
    ring.pointer_drag(10.0, 0.0);
    ring.open_group(3, false);
    ring.pointer_drag(22.0, 0.0);
    assert_eq!(ring.adjusted.take(), [Increase]);
}

#[gtk::test]
#[ignore = "needs a display"]
fn drags_that_start_on_nothing_adjustable_are_inert() {
    let ring = Fixture::new();
    let config = with_groups(adjustable(), &[(2, &["copy", "paste"])]);
    let drag = |(x, y): Point, dx: f64| {
        ring.pointer_press(x, y);
        ring.pointer_drag(dx, 0.0);
        ring.cancel_pointer();
    };
    ring.show(config.clone()); // A preview.
    drag(ring.root(0), 50.0);
    ring.show_live(config, false);
    drag(ring.root(2), 50.0); // The parent of a group.
    drag((0.0, 0.0), 50.0);
    drag((f64::NAN, 0.0), 50.0);
    drag(ring.root(0), f64::INFINITY);
    ring.commit(2);
    ring.motion.borrow_mut().group_reveal.set(0.0);
    drag(ring.child(0), 50.0); // Still growing.
    assert!(ring.adjusted.borrow().is_empty() && ring.chosen().is_empty());
}

#[gtk::test]
#[ignore = "needs a display"]
fn a_click_needs_the_same_face_at_both_ends() {
    let ring = Fixture::new();
    let nothing = (0.0, 0.0);
    for (start, end) in [
        (nothing, ring.root(0)),
        (ring.root(1), ring.root(0)),
        (ring.root(0), nothing),
    ] {
        ring.pointer_press(start.0, start.1);
        ring.pointer_release(end.0, end.1);
    }
    let (x, y) = ring.root(1);
    ring.pointer_press(x, y);
    assert!(ring.has_class(Face::Root(1), "pressed"));
    ring.cancel_pointer();
    ring.pointer_release(x, y);
    ring.roots[1].button.emit_clicked(); // Late native release.
    assert!(!ring.has_class(Face::Root(1), "pressed"));
    assert!(ring.visible() && ring.chosen().is_empty());
}

#[gtk::test]
#[ignore = "needs a display"]
fn the_keyboard_returns_to_the_face_that_had_it() {
    let ring = Fixture::new();
    // Its label explains the keys, and "generic" widgets have no name.
    assert_eq!(ring.canvas.accessible_role(), gtk::AccessibleRole::Group);
    ring.roots[3].button.grab_focus();
    ring.yield_keyboard();
    assert!(ring.keyboard_yielded.get());
    ring.canvas.grab_focus();
    ring.resume_keyboard();
    assert!(!ring.keyboard_yielded.get() && ring.focused(Face::Root(3)));
}
