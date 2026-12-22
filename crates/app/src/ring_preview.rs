//! Accessible diagram of the ring assignments for the editor, with finite native motion.

use std::f64::consts::PI;

use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use mx4_core::config::Config;

/// The editor diagram keeps its roomier labeled layout; the popup ring is compact.
const ORBIT_RADIUS: f64 = 116.0;
const BUTTON_RADIUS: f64 = 26.0;
const CENTER_RADIUS: f64 = 16.0;
/// Clears the selection halo (radius + 4) by about 6px around the selected pill.
const LABEL_GAP: f64 = 12.0;
/// Top/bottom pills have 6px less padding toward their face than side pills (2px vs 8px).
const CAPTION_LIFT: f64 = 6.0;
/// The width for which the diagram asks.
const NATURAL_WIDTH: i32 = 620;

fn button_center(index: usize) -> (f64, f64) {
    let angle = index as f64 * PI / 4.0;
    (ORBIT_RADIUS * angle.sin(), -ORBIT_RADIUS * angle.cos())
}

mod imp {
    use std::cell::{Cell, OnceCell, RefCell};
    use std::f64::consts::TAU;

    use gtk::accessible::{Property, State};
    use gtk::{cairo, gdk, glib, graphene, gsk, pango};
    use mx4_core::motion::Transition;

    use super::*;
    use crate::ring::{digit_index, load_style, monotonic, set_css_class, step_index};

    pub struct Slot {
        pub button: gtk::Button,
        pub icon: gtk::Image,
        pub label: gtk::Label,
    }

    #[derive(Clone, Copy)]
    pub struct Motion {
        pub reveal: Transition,
        pub selection: Transition,
    }

    /// Scale and vertical centre of the diagram for a width.
    struct Scene {
        scale: f64,
        center_y: f64,
    }

    impl Scene {
        fn height(&self) -> i32 {
            (2.0 * self.center_y).round_ties_even() as i32
        }
    }

    pub struct RingPreview {
        pub slots: [Slot; 8],
        pub center: gtk::Image,
        pub ring_scale: Cell<f64>,
        pub selected: Cell<Option<usize>>,
        pub on_selected: OnceCell<Box<dyn Fn(usize)>>,
        pub motion: Cell<Motion>,
        pub tick: RefCell<Option<gtk::TickCallbackId>>,
        settings: Option<gtk::Settings>,
        settings_handler: RefCell<Option<glib::SignalHandlerId>>,
    }

    impl Default for RingPreview {
        fn default() -> Self {
            Self {
                slots: std::array::from_fn(new_slot),
                center: gtk::Image::builder()
                    .icon_name("window-close-symbolic")
                    .pixel_size(12)
                    .can_target(false)
                    .css_classes(["preview-ring-center"])
                    .build(),
                ring_scale: Cell::new(1.0),
                selected: Cell::default(),
                on_selected: OnceCell::new(),
                motion: Cell::new(Motion {
                    reveal: Transition::new(1.0, 0.24),
                    selection: Transition::new(1.0, 0.16),
                }),
                tick: RefCell::default(),
                settings: gtk::Settings::default(),
                settings_handler: RefCell::default(),
            }
        }
    }

    fn new_slot(index: usize) -> Slot {
        let icon = gtk::Image::new();
        let button = gtk::Button::builder().child(&icon).build();
        button.add_css_class("preview-ring-action");
        let label = gtk::Label::builder()
            .single_line_mode(true)
            .ellipsize(pango::EllipsizeMode::End)
            .max_width_chars(22)
            .xalign(match index {
                1..=3 => 0.0,
                5..=7 => 1.0,
                _ => 0.5,
            })
            .can_target(false)
            .css_classes(["preview-ring-label"])
            .build();
        Slot {
            button,
            icon,
            label,
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for RingPreview {
        const NAME: &'static str = "Mx4RingPreview";
        type Type = super::RingPreview;
        type ParentType = gtk::Widget;

        fn class_init(class: &mut Self::Class) {
            class.set_accessible_role(gtk::AccessibleRole::Group);
        }
    }

    impl ObjectImpl for RingPreview {
        fn constructed(&self) {
            self.parent_constructed();
            let preview = self.obj();
            load_style(&WidgetExt::display(&*preview));
            preview.set_hexpand(true);
            preview.add_css_class("mx4-ring-preview");
            preview.update_property(&[Property::Label(
                "Actions Ring assignment preview. Arrow keys or numbers 1 through 8 select; Enter or Space edits the assignment.",
            )]);
            // Each caption is its face's next sibling, so the style can lift the matching name.
            for (index, slot) in self.slots.iter().enumerate() {
                slot.button.set_parent(&*preview);
                slot.label.set_parent(&*preview);
                slot.button.connect_clicked(glib::clone!(
                    #[weak]
                    preview,
                    move |_| {
                        preview.select(index);
                        if let Some(on_selected) = preview.imp().on_selected.get() {
                            on_selected(index);
                        }
                    }
                ));
            }
            self.center.update_state(&[State::Hidden(true)]);
            self.center.set_parent(&*preview);
            let keys = gtk::EventControllerKey::new();
            keys.set_propagation_phase(gtk::PropagationPhase::Capture);
            keys.connect_key_pressed(glib::clone!(
                #[weak]
                preview,
                #[upgrade_or]
                glib::Propagation::Proceed,
                move |_, key, _, modifiers| preview.imp().key_pressed(key, modifiers).into()
            ));
            preview.add_controller(keys);
            self.motion_preference_changed();
        }

        fn dispose(&self) {
            for slot in &self.slots {
                slot.button.unparent();
                slot.label.unparent();
            }
            self.center.unparent();
        }
    }

    impl WidgetImpl for RingPreview {
        fn map(&self) {
            self.parent_map();
            if let Some(settings) = &self.settings {
                let preview = self.obj();
                let handler = settings.connect_gtk_enable_animations_notify(glib::clone!(
                    #[weak]
                    preview,
                    move |_| preview.imp().motion_preference_changed()
                ));
                self.settings_handler.replace(Some(handler));
            }
            self.motion_preference_changed();
            let now = monotonic();
            let mut motion = self.motion.get();
            motion.reveal.set(0.0);
            motion.reveal.move_to(1.0, self.animations_enabled(), now);
            self.motion.set(motion);
            self.apply_frame(now);
            self.animate();
        }

        fn unmap(&self) {
            self.parent_unmap();
            self.stop_animation();
            let handler = self.settings_handler.take();
            if let (Some(settings), Some(handler)) = (&self.settings, handler) {
                settings.disconnect(handler);
            }
        }

        fn request_mode(&self) -> gtk::SizeRequestMode {
            gtk::SizeRequestMode::HeightForWidth
        }

        fn measure(&self, orientation: gtk::Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            if orientation == gtk::Orientation::Horizontal {
                return (0, NATURAL_WIDTH, -1, -1);
            }
            // The height follows the scale that the offered width gives.
            let width = [for_size, self.obj().width(), NATURAL_WIDTH]
                .into_iter()
                .find(|&width| width > 0);
            let height = self.scene(width.unwrap_or(NATURAL_WIDTH)).height();
            (height, height, -1, -1)
        }

        fn size_allocate(&self, width: i32, _height: i32, _baseline: i32) {
            let scene = self.scene(width);
            let (scale, cy, height) = (scene.scale, scene.center_y, f64::from(scene.height()));
            let (width, cx) = (f64::from(width), f64::from(width) / 2.0);
            let radius = BUTTON_RADIUS * scale;
            let outward = radius + LABEL_GAP;
            let whole = |value: f64| value.round_ties_even() as i32;
            for (index, slot) in self.slots.iter().enumerate() {
                let (x, y) = button_center(index);
                let (x, y) = (cx + x * scale, cy + y * scale);
                slot.icon.set_pixel_size(whole(24.0 * scale));
                allocate_circle(&slot.button, x, y, whole(radius * 2.0));
                // Like the overlay callout: captions sit on the face's outward side at a fixed
                // gap, keep their font size and ellipsize rather than wrap.
                let (minimum, natural, ..) = slot.label.measure(gtk::Orientation::Horizontal, -1);
                let room = match index {
                    0 | 4 => width - 4.0,
                    1..4 => width - x - outward - 2.0,
                    _ => x - outward - 2.0,
                };
                let label_width = natural.min(whole(room)).max(minimum);
                let (_, label_height, ..) =
                    slot.label.measure(gtk::Orientation::Vertical, label_width);
                let (w, h) = (f64::from(label_width), f64::from(label_height));
                let left = match index {
                    0 | 4 => x - w / 2.0,
                    1..4 => x + outward,
                    _ => x - outward - w,
                };
                let top = match index {
                    0 => y - outward - CAPTION_LIFT - h,
                    4 => y + outward + CAPTION_LIFT,
                    _ => y - h / 2.0,
                };
                let top = top.min(height - h).max(0.0);
                allocate(&slot.label, left, top, label_width, label_height);
            }
            allocate_circle(&self.center, cx, cy, whole(CENTER_RADIUS * 2.0 * scale));
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let (width, height) = (self.obj().width(), self.obj().height());
            let bounds = graphene::Rect::new(0.0, 0.0, width as f32, height as f32);
            // A Cairo error only leaves the decoration out.
            let _ = self.draw(&snapshot.append_cairo(&bounds), width);
            self.parent_snapshot(snapshot);
        }
    }

    fn allocate(widget: &impl IsA<gtk::Widget>, x: f64, y: f64, width: i32, height: i32) {
        let position = graphene::Point::new(x as f32, y as f32);
        let transform = gsk::Transform::new().translate(&position);
        widget.allocate(width, height, -1, Some(transform));
    }

    fn allocate_circle(widget: &impl IsA<gtk::Widget>, x: f64, y: f64, diameter: i32) {
        let radius = f64::from(diameter) / 2.0;
        allocate(widget, x - radius, y - radius, diameter, diameter);
    }

    impl RingPreview {
        fn scene(&self, width: i32) -> Scene {
            // Fit the entire scaled scene; keep text readable rather than scaling fonts.
            let scale = self.ring_scale.get().min(f64::from(width.max(1)) / 640.0);
            let outward = BUTTON_RADIUS * scale + LABEL_GAP;
            // Room above the top caption; the scene is symmetric, so the bottom gets the same.
            let caption = &self.slots[0].label;
            let (_, caption, ..) = caption.measure(gtk::Orientation::Vertical, -1);
            let room = ORBIT_RADIUS * scale + outward + CAPTION_LIFT + f64::from(caption);
            Scene {
                scale,
                center_y: room.max(190.0 * scale),
            }
        }

        fn draw(&self, cr: &cairo::Context, width: i32) -> Result<(), cairo::Error> {
            let Scene { scale, center_y } = self.scene(width);
            let cx = f64::from(width) / 2.0;
            cr.set_line_width(1.0);
            cr.set_source_rgba(0.49, 0.47, 0.47, 0.25);
            cr.arc(cx, center_y, ORBIT_RADIUS * scale, 0.0, TAU);
            cr.stroke()?;
            if let Some(selected) = self.selected.get() {
                let (x, y) = button_center(selected);
                let progress = self.motion.get().selection.value(monotonic());
                cr.set_source_rgba(0.467, 0.675, 0.875, 0.35 + 0.35 * progress);
                cr.set_line_width(1.5);
                // Grows outward to radius + 4 so it never crosses the selected caption.
                let radius = BUTTON_RADIUS * scale + 2.0 + 2.0 * progress;
                cr.arc(cx + x * scale, center_y + y * scale, radius, 0.0, TAU);
                cr.stroke()?;
            }
            Ok(())
        }

        /// Returns whether the key was used.
        pub fn key_pressed(&self, key: gdk::Key, modifiers: gdk::ModifierType) -> bool {
            use gdk::ModifierType as Modifier;
            if modifiers
                .intersects(Modifier::CONTROL_MASK | Modifier::ALT_MASK | Modifier::SUPER_MASK)
            {
                return false;
            }
            let index = match key {
                gdk::Key::Right | gdk::Key::Down => self.neighbour(1),
                gdk::Key::Left | gdk::Key::Up => self.neighbour(-1),
                gdk::Key::Home => 0,
                gdk::Key::End => 7,
                _ => match digit_index(key) {
                    Some(index) => index,
                    None => return false,
                },
            };
            self.slots[index].button.grab_focus();
            // Selection stays inside the preview. Native activation (Enter/Space or a click) alone
            // moves focus to the editor's assignment control.
            self.obj().select(index);
            true
        }

        fn neighbour(&self, step: isize) -> usize {
            let focus = self.obj().root().and_then(|root| root.focus());
            let focused = self
                .slots
                .iter()
                .position(|slot| focus.as_ref() == Some(slot.button.upcast_ref()));
            step_index(focused.or(self.selected.get()), step, self.slots.len())
        }

        pub fn animations_enabled(&self) -> bool {
            self.settings
                .as_ref()
                .is_none_or(|settings| settings.is_gtk_enable_animations())
        }

        pub fn animate(&self) {
            let preview = self.obj();
            if preview.is_mapped() && self.animations_enabled() && self.tick.borrow().is_none() {
                let tick =
                    preview.add_tick_callback(|preview, _| preview.imp().tick(monotonic()).into());
                self.tick.replace(Some(tick));
            }
        }

        fn stop_animation(&self) {
            if let Some(tick) = self.tick.take() {
                tick.remove();
            }
        }

        fn motion_preference_changed(&self) {
            let animate = self.animations_enabled();
            set_css_class(&*self.obj(), "reduced-motion", !animate);
            if !animate {
                self.stop_animation();
                let mut motion = self.motion.get();
                motion.reveal.set(motion.reveal.target());
                motion.selection.set(motion.selection.target());
                self.motion.set(motion);
                self.apply_frame(monotonic());
            }
        }

        fn apply_frame(&self, now: f64) {
            let progress = self.motion.get().reveal.value(now);
            for (index, slot) in self.slots.iter().enumerate() {
                let delay = 0.025 * index as f64;
                let opacity = ((progress - delay) / (1.0 - delay)).clamp(0.0, 1.0);
                slot.button.set_opacity(opacity);
                slot.label.set_opacity(opacity);
            }
            self.obj().queue_draw();
        }

        /// Returns whether another frame is needed.
        pub fn tick(&self, now: f64) -> bool {
            self.apply_frame(now);
            let motion = self.motion.get();
            let active = self.obj().is_mapped()
                && (motion.reveal.active(now) || motion.selection.active(now));
            if !active {
                // The callback removes itself with its answer.
                self.tick.take();
            }
            active
        }
    }
}

glib::wrapper! {
    /// Shows the overlay's eight positions without executing the assigned actions.
    pub struct RingPreview(ObjectSubclass<imp::RingPreview>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl RingPreview {
    /// `on_selected` runs when the user activates a position to edit it.
    pub fn new(config: &Config, on_selected: impl Fn(usize) + 'static) -> Self {
        let preview: Self = glib::Object::new();
        // The cell of a new object is empty.
        let _ = preview.imp().on_selected.set(Box::new(on_selected));
        preview.update_config(config);
        preview
    }

    pub fn update_config(&self, config: &Config) {
        let imp = self.imp();
        imp.ring_scale
            .set(f64::from(config.ring_scale.unwrap_or(100)) / 100.0);
        for (index, (slot, id)) in imp.slots.iter().zip(&config.ring).enumerate() {
            let Some(action) = config.actions.get(id) else {
                continue;
            };
            let groups = config.ring_groups.as_ref();
            let grouped = groups.is_some_and(|groups| groups.contains_key(&(index as u8)));
            slot.icon
                .set_icon_name(Some(crate::ring_icons::action_icon(action, grouped)));
            slot.label.set_text(&action.label);
            let suffix = if grouped { ". Action group" } else { "" };
            let text = format!("{}. {}{suffix}", index + 1, action.label);
            slot.button.set_tooltip_text(Some(&text));
            slot.button
                .update_property(&[gtk::accessible::Property::Label(&text)]);
        }
        self.queue_resize();
    }

    /// The position being edited.
    pub fn selected(&self) -> Option<usize> {
        self.imp().selected.get()
    }

    /// Mark a position, without calling `on_selected`.
    pub fn select(&self, index: usize) {
        let imp = self.imp();
        if index >= imp.slots.len() {
            return;
        }
        if imp.selected.replace(Some(index)) != Some(index) {
            let mut motion = imp.motion.get();
            motion.selection.set(0.0);
            let animate = imp.animations_enabled() && self.is_mapped();
            motion
                .selection
                .move_to(1.0, animate, crate::ring::monotonic());
            imp.motion.set(motion);
            imp.animate();
        }
        for (position, slot) in imp.slots.iter().enumerate() {
            let selected = position == index;
            crate::ring::set_css_class(&slot.button, "selected", selected);
            crate::ring::set_css_class(&slot.label, "selected", selected);
            // Native button semantics announce the currently edited assignment.
            let pressed = if selected {
                gtk::AccessibleTristate::True
            } else {
                gtk::AccessibleTristate::False
            };
            slot.button
                .update_state(&[gtk::accessible::State::Pressed(pressed)]);
        }
        self.queue_draw();
    }
}

/// These tests need a display; see `ring/tests.rs`.
#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use gtk::gdk;
    use mx4_core::config::default_config;

    use super::*;
    use crate::ring::monotonic;
    use crate::ring_icons::action_icon;

    fn preview() -> (RingPreview, Rc<RefCell<Vec<usize>>>) {
        let selected: Rc<RefCell<Vec<usize>>> = Rc::default();
        let log = selected.clone();
        let preview =
            RingPreview::new(&default_config(), move |index| log.borrow_mut().push(index));
        allocate(&preview, 640);
        (preview, selected)
    }

    fn allocate(preview: &RingPreview, width: i32) {
        let (_, height, ..) = preview.measure(gtk::Orientation::Vertical, width);
        preview.allocate(width, height, -1, None);
    }

    fn bounds(preview: &RingPreview, widget: &impl IsA<gtk::Widget>) -> [f32; 4] {
        let bounds = widget.compute_bounds(preview).unwrap();
        let (x, y) = (bounds.x(), bounds.y());
        [x, y, x + bounds.width(), y + bounds.height()]
    }

    fn close(a: f32, b: f64) -> bool {
        (f64::from(a) - b).abs() < 0.01
    }

    #[gtk::test]
    #[ignore = "needs a display"]
    fn shows_the_assignments_clockwise() {
        let (preview, selected) = preview();
        let mut config = default_config();
        for (index, slot) in preview.imp().slots.iter().enumerate() {
            let action = &config.actions[&config.ring[index]];
            assert_eq!(slot.label.text(), action.label);
            assert_eq!(slot.icon.icon_name().unwrap(), action_icon(action, false));
            let [left, top, right, bottom] = bounds(&preview, &slot.button);
            let (dx, dy) = button_center(index);
            assert!(close((left + right) / 2.0, 320.0 + dx));
            assert!(close((top + bottom) / 2.0, 190.0 + dy));
            assert_eq!(right - left, 52.0);
        }
        preview.select(0);
        config.actions[0].label = "My actions".to_owned();
        config.ring_groups = Some([(0, vec!["copy".to_owned()])].into_iter().collect());
        preview.update_config(&config);
        let slot = &preview.imp().slots[0];
        assert_eq!(slot.label.text(), "My actions");
        assert_eq!(slot.icon.icon_name().unwrap(), "view-app-grid-symbolic");
        assert_eq!(
            slot.button.tooltip_text().unwrap(),
            "1. My actions. Action group"
        );
        assert!(slot.button.has_css_class("selected"));
        assert!(selected.borrow().is_empty());
    }

    #[gtk::test]
    #[ignore = "needs a display"]
    fn only_a_click_asks_to_edit() {
        let (preview, selected) = preview();
        let slots = &preview.imp().slots;
        preview.select(2);
        preview.select(8);
        assert!(slots[2].button.has_css_class("selected"));
        assert!(selected.borrow().is_empty());
        slots[5].button.emit_clicked();
        assert_eq!(*selected.borrow(), [5]);
        assert_eq!(preview.selected(), Some(5));
        assert!(slots[5].button.has_css_class("selected"));
        assert!(slots[5].label.has_css_class("selected"));
        assert!(!slots[2].button.has_css_class("selected"));
        let state = gtk::AccessibleState::Pressed;
        assert!(gtk::test_accessible_has_state(&slots[5].button, state));
    }

    #[gtk::test]
    #[ignore = "needs a display"]
    fn everything_fits_the_width_at_every_scale() {
        let (preview, _) = preview();
        let mut config = default_config();
        config.actions[2].label = "A very long action name that must never wrap".to_owned();
        for (scale, width) in [(75, 620), (100, 620), (150, 620), (100, 320), (150, 1000)] {
            config.ring_scale = Some(scale);
            preview.update_config(&config);
            allocate(&preview, width);
            let (minimum, ..) = preview.measure(gtk::Orientation::Horizontal, -1);
            assert!(minimum <= 320);
            let inside = |[left, top, right, bottom]: [f32; 4]| {
                let (width, height) = (preview.width() as f32, preview.height() as f32);
                left >= 0.0 && top >= 0.0 && right <= width && bottom <= height
            };
            for slot in &preview.imp().slots {
                assert!(inside(bounds(&preview, &slot.button)));
                assert!(inside(bounds(&preview, &slot.label)), "{scale} {width}");
            }
            assert!(inside(bounds(&preview, &preview.imp().center)));
        }
    }

    #[gtk::test]
    #[ignore = "needs a display"]
    fn captions_sit_beside_their_faces_on_one_line() {
        let (preview, _) = preview();
        let slots = &preview.imp().slots;
        for (index, slot) in slots.iter().enumerate() {
            let face = bounds(&preview, &slot.button).map(f64::from);
            let caption = bounds(&preview, &slot.label);
            assert!(match index {
                0 => close(caption[3], face[1] - LABEL_GAP - CAPTION_LIFT),
                4 => close(caption[1], face[3] + LABEL_GAP + CAPTION_LIFT),
                1..4 => close(caption[0], face[2] + LABEL_GAP),
                _ => close(caption[2], face[0] - LABEL_GAP),
            });
        }
        // Equal room above the top caption and below the bottom one.
        let top = bounds(&preview, &slots[0].label)[1];
        let bottom = bounds(&preview, &slots[4].label)[3];
        assert!((top - (preview.height() as f32 - bottom)).abs() <= 1.0);
    }

    #[gtk::test]
    #[ignore = "needs a display"]
    fn keys_select_and_leave_shortcuts_and_activation_alone() {
        let (preview, selected) = preview();
        let window = gtk::Window::builder().child(&preview).build();
        let none = gdk::ModifierType::empty();
        for (key, index) in [
            (gdk::Key::Left, 0),
            (gdk::Key::Left, 7),
            (gdk::Key::_3, 2),
            (gdk::Key::Down, 3),
            (gdk::Key::Home, 0),
            (gdk::Key::End, 7),
        ] {
            assert!(preview.imp().key_pressed(key, none));
            assert_eq!(preview.selected(), Some(index));
            let button = preview.imp().slots[index].button.upcast_ref();
            assert_eq!(GtkWindowExt::focus(&window).as_ref(), Some(button));
        }
        let control = gdk::ModifierType::CONTROL_MASK;
        assert!(!preview.imp().key_pressed(gdk::Key::_1, control));
        assert!(!preview.imp().key_pressed(gdk::Key::Return, none));
        assert_eq!(preview.selected(), Some(7));
        assert!(selected.borrow().is_empty());
        window.destroy();
    }

    #[gtk::test]
    #[ignore = "needs a display"]
    fn motion_is_finite_and_follows_the_setting_while_mapped() {
        let settings = gtk::Settings::default().unwrap();
        settings.set_gtk_enable_animations(true);
        let (preview, _) = preview();
        let imp = preview.imp();
        assert!(imp.tick.borrow().is_none());
        let window = gtk::Window::builder().child(&preview).build();
        window.present();
        assert!(imp.tick.borrow().is_some());
        preview.select(2);
        let now = monotonic();
        assert!(imp.tick(now));
        assert!(!imp.tick(now + 1.0));
        assert!(imp.tick.borrow().is_none());
        assert!(imp.slots.iter().all(|slot| slot.button.opacity() == 1.0));
        preview.select(3);
        assert!(imp.tick.borrow().is_some());
        settings.set_gtk_enable_animations(false);
        assert!(imp.tick.borrow().is_none());
        assert!(preview.has_css_class("reduced-motion"));
        assert!(!imp.motion.get().selection.active(monotonic()));
        window.set_visible(false);
        settings.set_gtk_enable_animations(true);
        assert!(preview.has_css_class("reduced-motion")); // No longer watched.
        window.destroy();
    }
}
