use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::Once;
use std::time::Duration;

use anyhow::Result;
use gtk::accessible::{Property, State};
use gtk::prelude::*;
use gtk::subclass::prelude::ObjectSubclassIsExt;
use gtk::{cairo, gdk, glib, pango};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use mx4_core::config::{Action, Config};
use mx4_core::execute::Direction;
use mx4_core::motion::Transition;
use mx4_core::ring_model::{
    BUTTON_RADIUS, Bounds, CENTER_RADIUS, CENTER_X, CENTER_Y, CHILD_RADIUS, Circle, HEIGHT,
    HorizontalDrag, ORBIT_RADIUS, Point, RingGeometry, WIDTH, button_at, button_center,
    child_layout, place_callout,
};

use crate::mouse_view::{
    Connection, animations_enabled, connect_animations, disconnect, monotonic,
};
use crate::ring_icons::{show_icon, shows_logo};
use crate::ring_position::{Pointer, PointerLocator, ring_origin};
use crate::widgets::set_css_class;

const DOT_RADIUS: f64 = 11.0;
const DOT_ICON_SIZE: f64 = 16.0;
const ICON_SIZE: f64 = 20.0;
const LOGO_SIZE: f64 = 28.0;
const LABEL_CHARACTERS: usize = 26;

const OPEN_DURATION: f64 = 0.11;
const EXIT_DURATION: f64 = 0.12;
const GROUP_GROW: f64 = 0.12;
const GROUP_STAGGER: f64 = 0.025;
const GROUP_FADE: f64 = 0.09;
const GROUP_DURATION: f64 = GROUP_GROW + 2.5 * GROUP_STAGGER;
const LABEL_DELAY: f64 = 0.12;
const LABEL_FADE: f64 = 0.11;
const GROUP_DWELL: Duration = Duration::from_millis(150);

pub(crate) fn load_style(display: &gdk::Display) {
    static LOADED: Once = Once::new();
    LOADED.call_once(|| {
        let css = gtk::CssProvider::new();
        css.load_from_string(include_str!("../assets/ring.css"));
        gtk::style_context_add_provider_for_display(
            display,
            &css,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    });
}

fn finite(x: f64, y: f64) -> bool {
    x.is_finite() && y.is_finite()
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct FacePose {
    scale: f64,
    shift: Point,
}

impl Default for FacePose {
    fn default() -> Self {
        Self {
            scale: 1.0,
            shift: (0.0, 0.0),
        }
    }
}

mod imp {
    use std::cell::RefCell;
    use std::collections::HashMap;

    use gtk::prelude::*;
    use gtk::subclass::prelude::*;
    use gtk::{glib, graphene};

    use super::FacePose;

    #[derive(Default)]
    pub(super) struct RingStage {
        pub(super) poses: RefCell<HashMap<gtk::Widget, FacePose>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for RingStage {
        const NAME: &'static str = "Mx4RingStage";
        type Type = super::RingStage;
        type ParentType = gtk::Fixed;
    }

    impl ObjectImpl for RingStage {}
    impl FixedImpl for RingStage {}

    impl WidgetImpl for RingStage {
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let stage = self.obj();
            let mut next = stage.first_child();
            while let Some(child) = next {
                next = child.next_sibling();
                let pose = self.poses.borrow().get(&child).copied().unwrap_or_default();
                let bounds = child.compute_bounds(&*stage);
                let Some(bounds) = bounds.filter(|_| pose != FacePose::default()) else {
                    stage.snapshot_child(&child, snapshot);
                    continue;
                };
                let center = bounds.center();
                let (dx, dy) = (pose.shift.0 as f32, pose.shift.1 as f32);
                let scale = pose.scale.max(0.01) as f32;
                snapshot.save();
                snapshot.translate(&graphene::Point::new(center.x() + dx, center.y() + dy));
                snapshot.scale(scale, scale);
                snapshot.translate(&graphene::Point::new(-center.x(), -center.y()));
                stage.snapshot_child(&child, snapshot);
                snapshot.restore();
            }
        }
    }
}

glib::wrapper! {
    struct RingStage(ObjectSubclass<imp::RingStage>)
        @extends gtk::Fixed, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

type Adjusted = dyn Fn(&str, Direction) -> bool;

pub struct RingCallbacks {
    pub selected: Box<dyn Fn(&str)>,
    pub dismissed: Box<dyn Fn()>,
    pub hovered: Box<dyn Fn()>,
    pub adjusted: Box<Adjusted>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Face {
    Center,
    Root(usize),
    Child(usize),
}

struct ActionButton {
    button: gtk::Button,
    icon: gtk::Image,
}

impl ActionButton {
    fn new() -> Self {
        let button = gtk::Button::new();
        button.add_css_class("ring-action");
        let icon = gtk::Image::new();
        button.set_child(Some(&icon));
        Self { button, icon }
    }

    fn set_size(&self, geometry: RingGeometry, radius: f64) {
        let diameter = geometry.size(radius * 2.0);
        self.button.set_size_request(diameter, diameter);
    }

    fn describe(&self, action: &Action, grouped: bool, geometry: RingGeometry, text: &str) {
        show_icon(&self.icon, action, grouped);
        let size = if shows_logo(&self.icon) {
            LOGO_SIZE
        } else {
            ICON_SIZE
        };
        self.icon.set_pixel_size(geometry.size(size));
        self.button.set_tooltip_text(Some(text));
        self.button.set_has_tooltip(false);
        self.button.update_property(&[Property::Label(text)]);
    }

    fn set_expanded(&self, expanded: bool) {
        self.button.update_state(&[State::Expanded(Some(expanded))]);
    }
}

#[derive(Clone, Copy)]
struct Press {
    start: Point,
    face: Option<Face>,
    drag: Option<HorizontalDrag>,
}

#[derive(Clone, Copy)]
struct Motion {
    reveal: Transition,
    exit: Transition,
    group_reveal: Transition,
    group_fade: Transition,
    label: Transition,
}

impl Motion {
    fn new() -> Self {
        Self {
            reveal: Transition::new(1.0, OPEN_DURATION),
            exit: Transition::new(0.0, EXIT_DURATION),
            group_reveal: Transition::new(0.0, GROUP_DURATION),
            group_fade: Transition::new(1.0, GROUP_FADE),
            label: Transition::new(0.0, LABEL_FADE),
        }
    }

    fn active(&self, now: f64) -> bool {
        [
            self.reveal,
            self.exit,
            self.group_reveal,
            self.group_fade,
            self.label,
        ]
        .iter()
        .any(|transition| transition.active(now))
    }

    fn finish(&mut self) {
        for transition in [
            &mut self.reveal,
            &mut self.exit,
            &mut self.group_reveal,
            &mut self.group_fade,
            &mut self.label,
        ] {
            transition.set(transition.target());
        }
    }
}

pub struct ActionsRing {
    this: Weak<Self>,
    callbacks: RingCallbacks,
    overlay: bool,
    settings_handler: Connection,

    window: gtk::Window,
    surface: gtk::Overlay,
    canvas: gtk::DrawingArea,
    stage: RingStage,
    roots: [ActionButton; 8],
    children: [ActionButton; 6],
    close: gtk::Button,
    dot: gtk::Box,
    dot_icon: gtk::Image,
    callout: gtk::Box,
    callout_label: gtk::Label,

    config: RefCell<Option<Rc<Config>>>,
    preview: Cell<bool>,
    visible: Cell<bool>,
    root_selected: Cell<Option<usize>>,
    geometry: Cell<RingGeometry>,
    origin: Cell<Point>,
    output: Cell<Option<(i32, i32)>>,
    locator: RefCell<Option<PointerLocator>>,

    group: Cell<Option<usize>>,
    child_selected: Cell<Option<usize>>,
    child_positions: RefCell<Vec<Point>>,
    fading: Cell<usize>,

    pointed: Cell<Option<Face>>,
    dwell: RefCell<Option<glib::SourceId>>,
    press: Cell<Option<Press>>,
    suppress_native: Cell<bool>,
    pointer_token: Cell<u32>,
    keyboard_yielded: Cell<bool>,
    saved_focus: RefCell<Option<gtk::Widget>>,

    motion: RefCell<Motion>,
    tick: RefCell<Option<gtk::TickCallbackId>>,
    exiting: Cell<bool>,
    presented: Cell<bool>,
    label_target: Cell<Option<(Option<usize>, Face)>>,
    callout_side: Cell<Point>,
}

fn group_of(config: &Config, slot: usize) -> Option<&Vec<String>> {
    let slot = u8::try_from(slot).ok()?;
    config.ring_groups.as_ref()?.get(&slot)
}

fn adjustment_hint(action: &Action) -> &'static str {
    if action.adjustment.is_some() {
        ". Scroll to adjust, or drag horizontally"
    } else {
        ""
    }
}

impl ActionsRing {
    pub fn new(application: Option<&gtk::Application>, callbacks: RingCallbacks) -> Rc<Self> {
        let window = gtk::Window::builder()
            .title("MX4 Actions Ring")
            .decorated(false)
            .resizable(false)
            .default_width(WIDTH as i32)
            .default_height(HEIGHT as i32)
            .build();
        window.set_application(application);
        window.add_css_class("mx4-ring");
        let display = WidgetExt::display(&window);
        let overlay =
            display.type_().name() == "GdkWaylandDisplay" && gtk4_layer_shell::is_supported();
        if overlay {
            window.init_layer_shell();
            window.set_namespace(Some("mx4-actions-ring"));
            window.set_layer(Layer::Overlay);
            window.set_keyboard_mode(KeyboardMode::Exclusive);
            window.set_exclusive_zone(-1);
        }
        load_style(&display);

        let canvas = gtk::DrawingArea::builder()
            .content_width(WIDTH as i32)
            .content_height(HEIGHT as i32)
            .focusable(true)
            .accessible_role(gtk::AccessibleRole::Group)
            .build();
        canvas.update_property(&[Property::Label(
            "Actions Ring. Arrow keys select, Enter opens or runs, keys 1 through 8 choose, Escape goes back or closes. Scroll or drag horizontally on adjustable actions.",
        )]);
        let surface = gtk::Overlay::builder().child(&canvas).build();
        let stage: RingStage = glib::Object::new();
        surface.add_overlay(&stage);
        let roots: [ActionButton; 8] = std::array::from_fn(|_| ActionButton::new());
        let children: [ActionButton; 6] = std::array::from_fn(|_| ActionButton::new());
        for child in &children {
            child.button.add_css_class("child-action");
            child.button.set_visible(false);
        }
        for face in roots.iter().chain(&children) {
            stage.put(&face.button, 0.0, 0.0);
        }
        let dot_icon = gtk::Image::builder()
            .icon_name("window-close-symbolic")
            .hexpand(true)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .build();
        let dot = gtk::Box::builder()
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .can_target(false)
            .css_classes(["ring-dot"])
            .build();
        dot.append(&dot_icon);
        let close = gtk::Button::builder().child(&dot).build();
        close.add_css_class("ring-close");
        close.update_property(&[Property::Label("Close Actions Ring")]);
        stage.put(&close, 0.0, 0.0);
        // A hidden widget measures 0 x 0, so only the opacity hides the label.
        let callout = gtk::Box::builder()
            .valign(gtk::Align::Center)
            .opacity(0.0)
            .can_target(false)
            .css_classes(["ring-callout"])
            .build();
        let callout_label = gtk::Label::builder()
            .single_line_mode(true)
            .ellipsize(pango::EllipsizeMode::End)
            .build();
        callout.append(&callout_label);
        stage.put(&callout, 0.0, 0.0);
        window.set_child(Some(&surface));

        let ring = Rc::new_cyclic(|this| Self {
            this: this.clone(),
            callbacks,
            overlay,
            settings_handler: Cell::default(),
            window,
            surface,
            canvas,
            stage,
            roots,
            children,
            close,
            dot,
            dot_icon,
            callout,
            callout_label,
            config: RefCell::default(),
            preview: Cell::default(),
            visible: Cell::default(),
            root_selected: Cell::default(),
            geometry: Cell::default(),
            origin: Cell::default(),
            output: Cell::default(),
            locator: RefCell::default(),
            group: Cell::default(),
            child_selected: Cell::default(),
            child_positions: RefCell::default(),
            fading: Cell::default(),
            pointed: Cell::default(),
            dwell: RefCell::default(),
            press: Cell::default(),
            suppress_native: Cell::default(),
            pointer_token: Cell::default(),
            keyboard_yielded: Cell::default(),
            saved_focus: RefCell::default(),
            motion: RefCell::new(Motion::new()),
            tick: RefCell::default(),
            exiting: Cell::default(),
            presented: Cell::default(),
            label_target: Cell::default(),
            callout_side: Cell::default(),
        });
        ring.connect_faces();
        ring.connect_input();
        ring.motion_preference_changed();
        ring
    }

    fn connect_faces(self: &Rc<Self>) {
        let faces = (0..self.roots.len())
            .map(Face::Root)
            .chain((0..self.children.len()).map(Face::Child));
        for face in faces {
            let ring = self;
            let button = self.button(face);
            button.connect_clicked(glib::clone!(
                #[weak]
                ring,
                move |_| ring.native_commit(face)
            ));
            let focus = gtk::EventControllerFocus::new();
            focus.connect_enter(glib::clone!(
                #[weak]
                ring,
                move |_| match face {
                    Face::Root(index) => ring.focus_action(index),
                    Face::Child(index) => ring.focus_child(index),
                    Face::Center => {}
                }
            ));
            button.add_controller(focus);
        }
    }

    fn connect_input(self: &Rc<Self>) {
        let ring = self;
        ring.close.connect_clicked(glib::clone!(
            #[weak]
            ring,
            move |_| ring.dismiss()
        ));
        ring.window.connect_close_request(glib::clone!(
            #[weak]
            ring,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_| {
                ring.dismiss();
                glib::Propagation::Stop
            }
        ));
        ring.window.connect_map(glib::clone!(
            #[weak]
            ring,
            move |_| ring.mapped()
        ));
        ring.window.connect_unmap(glib::clone!(
            #[weak]
            ring,
            move |_| ring.unmapped()
        ));

        let motion = gtk::EventControllerMotion::new();
        motion.connect_motion(glib::clone!(
            #[weak]
            ring,
            move |_, x, y| ring.pointer_motion(x, y)
        ));
        motion.connect_leave(glib::clone!(
            #[weak]
            ring,
            move |_| ring.pointer_leave()
        ));

        let scroll = gtk::EventControllerScroll::new(
            gtk::EventControllerScrollFlags::BOTH_AXES | gtk::EventControllerScrollFlags::DISCRETE,
        );
        scroll.connect_scroll(glib::clone!(
            #[weak]
            ring,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |controller, dx, dy| {
                let position = controller
                    .current_event()
                    .and_then(|event| event.position());
                let accepted = position
                    .and_then(|position| ring.surface_point(position))
                    .is_some_and(|(x, y)| ring.adjust_at(x, y, dx, dy));
                accepted.into()
            }
        ));

        let click = gtk::GestureClick::builder().button(1).build();
        click.connect_pressed(glib::clone!(
            #[weak]
            ring,
            move |gesture, _, x, y| {
                gesture.set_state(gtk::EventSequenceState::Claimed);
                ring.pointer_press(x, y);
            }
        ));
        click.connect_released(glib::clone!(
            #[weak]
            ring,
            move |_, _, x, y| ring.pointer_release(x, y)
        ));
        click.connect_cancel(glib::clone!(
            #[weak]
            ring,
            move |_, _| ring.cancel_pointer()
        ));

        let secondary = gtk::GestureClick::builder().button(3).build();
        secondary.connect_pressed(glib::clone!(
            #[weak]
            ring,
            move |gesture, _, x, y| {
                gesture.set_state(gtk::EventSequenceState::Claimed);
                ring.secondary_press(x, y);
            }
        ));

        let drag = gtk::GestureDrag::builder().button(1).build();
        drag.connect_drag_begin(glib::clone!(
            #[weak]
            ring,
            move |gesture, x, y| {
                gesture.set_state(gtk::EventSequenceState::Claimed);
                ring.pointer_press(x, y);
            }
        ));
        drag.connect_drag_update(glib::clone!(
            #[weak]
            ring,
            move |_, dx, dy| ring.pointer_drag(dx, dy)
        ));
        drag.connect_drag_end(glib::clone!(
            #[weak]
            ring,
            move |_, dx, dy| {
                if let Some(press) = ring.press.get() {
                    ring.pointer_release(press.start.0 + dx, press.start.1 + dy);
                }
            }
        ));
        drag.connect_cancel(glib::clone!(
            #[weak]
            ring,
            move |_, _| ring.cancel_pointer()
        ));

        let controllers: [gtk::EventController; 5] = [
            motion.upcast(),
            scroll.upcast(),
            click.clone().upcast(),
            secondary.upcast(),
            drag.clone().upcast(),
        ];
        for controller in controllers {
            controller.set_propagation_phase(gtk::PropagationPhase::Capture);
            ring.surface.add_controller(controller);
        }
        drag.group_with(&click);

        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        keys.connect_key_pressed(glib::clone!(
            #[weak]
            ring,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, _| ring.key_pressed(key).into()
        ));
        ring.window.add_controller(keys);
    }

    pub fn visible(&self) -> bool {
        self.visible.get()
    }

    pub fn preview(&self) -> bool {
        self.preview.get()
    }

    pub fn overlay_supported(&self) -> bool {
        self.overlay
    }

    fn display(&self) -> gdk::Display {
        WidgetExt::display(&self.window)
    }

    fn focus(&self) -> Option<gtk::Widget> {
        GtkWindowExt::focus(&self.window)
    }

    fn button(&self, face: Face) -> &gtk::Button {
        match face {
            Face::Center => &self.close,
            Face::Root(index) => &self.roots[index].button,
            Face::Child(index) => &self.children[index].button,
        }
    }

    fn config(&self) -> Option<Rc<Config>> {
        self.config.borrow().clone()
    }

    fn has_group(&self, slot: usize) -> bool {
        self.config()
            .is_some_and(|config| group_of(&config, slot).is_some())
    }

    fn action_id(&self, face: Face) -> Option<String> {
        let config = self.config()?;
        match face {
            Face::Center => None,
            Face::Root(index) => config.ring.get(index).cloned(),
            Face::Child(index) => group_of(&config, self.group.get()?)?.get(index).cloned(),
        }
    }

    fn child_count(&self) -> usize {
        self.child_positions.borrow().len()
    }

    fn mapped(&self) {
        let ring = self.this.clone();
        disconnect(&self.settings_handler);
        self.settings_handler.set(connect_animations(move || {
            if let Some(ring) = ring.upgrade() {
                ring.motion_preference_changed();
            }
        }));
        self.motion_preference_changed();
    }

    fn unmapped(&self) {
        self.cancel_pointer();
        self.stop_animation();
        disconnect(&self.settings_handler);
    }

    pub fn show_ring(&self, config: Config, preview: bool) -> Result<()> {
        let config = Rc::new(config);
        self.locator.take();
        if self.exiting.get() {
            // Unmap, or the old surface shows the ring before it is placed.
            self.finish_exit();
        }
        self.motion_preference_changed();
        let geometry = RingGeometry::new(config.ring_scale.unwrap_or(100))?;
        self.cancel_pointer();
        self.pointed.set(None);
        self.suppress_native.set(false);
        self.geometry.set(geometry);
        self.visible.set(false);
        self.root_selected.set(None);
        self.origin.set((0.0, 0.0));
        self.output.set(None);
        self.config.replace(Some(config.clone()));
        self.preview.set(preview);
        self.keyboard_yielded.set(false);
        if self.overlay {
            self.window.set_keyboard_mode(KeyboardMode::Exclusive);
        }
        self.apply_scale();
        self.close_group(false);
        self.visible.set(true);
        self.label_target.set(None);
        self.motion.borrow_mut().label.set(0.0);
        for (index, (root, id)) in self.roots.iter().zip(&config.ring).enumerate() {
            let Some(action) = config.actions.get(id) else {
                continue;
            };
            let grouped = group_of(&config, index).is_some();
            let hint = if grouped {
                ". Open action group"
            } else {
                adjustment_hint(action)
            };
            let text = format!("{}. {}{hint}", index + 1, action.label);
            root.describe(action, grouped, geometry, &text);
            if grouped {
                root.set_expanded(false);
            } else {
                root.button.reset_state(gtk::AccessibleState::Expanded);
            }
        }
        self.start_entrance();
        self.update_labels();
        if self.overlay {
            let ring = self.this.clone();
            let locator = PointerLocator::locate(&self.display(), move |pointer| {
                if let Some(ring) = ring.upgrade() {
                    ring.present_at_pointer(pointer);
                }
            });
            self.locator.replace(Some(locator));
        } else {
            self.present_at_pointer(None);
        }
        Ok(())
    }

    fn apply_scale(&self) {
        let geometry = self.geometry.get();
        let (width, height) = (geometry.size(WIDTH), geometry.size(HEIGHT));
        self.window.set_default_size(width, height);
        self.canvas.set_content_width(width);
        self.canvas.set_content_height(height);
        for root in &self.roots {
            root.set_size(geometry, BUTTON_RADIUS);
        }
        for child in &self.children {
            child.set_size(geometry, CHILD_RADIUS);
        }
        let diameter = geometry.size(CENTER_RADIUS * 2.0);
        self.close.set_size_request(diameter, diameter);
        let diameter = geometry.size(DOT_RADIUS * 2.0);
        self.dot.set_size_request(diameter, diameter);
        self.dot_icon.set_pixel_size(geometry.size(DOT_ICON_SIZE));
        let label = &self.callout_label;
        let font = (12.0 * geometry.scale * f64::from(pango::SCALE)).round() as i32;
        let attributes = pango::AttrList::new();
        attributes.insert(pango::AttrSize::new_size_absolute(font));
        label.set_attributes(Some(&attributes));
        // GTK counts characters in the unscaled font, and hinting rounds both widths differently.
        let sample = label.create_pango_layout(Some(&"0".repeat(LABEL_CHARACTERS)));
        let unscaled = f64::from(sample.pixel_size().0);
        sample.set_attributes(Some(&attributes));
        let ratio = f64::from(sample.pixel_size().0) / unscaled;
        label.set_max_width_chars((LABEL_CHARACTERS as f64 * ratio).ceil() as i32);
        label.set_margin_top(geometry.size(4.0));
        label.set_margin_bottom(geometry.size(4.0));
        label.set_margin_start(geometry.size(11.0));
        label.set_margin_end(geometry.size(11.0));
        self.position_faces();
    }

    fn present_at_pointer(&self, pointer: Option<Pointer>) {
        self.locator.take();
        if !self.visible() {
            return;
        }
        if self.overlay {
            let (monitor, position) = match pointer {
                Some((monitor, x, y)) => (Some(monitor), Some((x, y))),
                None => {
                    let monitors = self.display().monitors();
                    (monitors.item(0).and_downcast::<gdk::Monitor>(), None)
                }
            };
            self.window.set_monitor(monitor.as_ref());
            for edge in [Edge::Left, Edge::Top, Edge::Right, Edge::Bottom] {
                self.window.set_anchor(edge, monitor.is_some());
                self.window.set_margin(edge, 0);
            }
            self.window.set_resizable(monitor.is_some());
            if let Some(monitor) = monitor {
                let bounds = monitor.geometry();
                self.place((bounds.width(), bounds.height()), position);
            }
        }
        self.start_entrance();
        self.window.present();
        self.presented.set(true);
        self.canvas.grab_focus();
        self.animate();
    }

    fn place(&self, output: (i32, i32), pointer: Option<Point>) {
        let geometry = self.geometry.get();
        let middle = (f64::from(output.0) / 2.0, f64::from(output.1) / 2.0);
        self.output.set(Some(output));
        self.origin.set(ring_origin(
            pointer.unwrap_or(middle),
            geometry.point((CENTER_X, CENTER_Y)),
            (ORBIT_RADIUS + BUTTON_RADIUS + 4.0) * geometry.scale,
            output,
        ));
        self.window.set_default_size(output.0, output.1);
        self.canvas.set_content_width(0);
        self.canvas.set_content_height(0);
        self.position_faces();
    }

    fn start_entrance(&self) {
        let now = monotonic();
        let animate = animations_enabled();
        {
            let reveal = &mut self.motion.borrow_mut().reveal;
            reveal.set(0.0);
            reveal.move_to(1.0, animate, now);
        }
        self.apply_frame(now);
    }

    pub fn hide_ring(&self, animate: bool) {
        self.locator.take();
        self.cancel_pointer();
        self.visible.set(false);
        self.root_selected.set(None);
        let exiting = self.exiting.get();
        if animate && self.presented.get() && !exiting && animations_enabled() {
            self.begin_exit();
        } else if !(animate && exiting) {
            self.finish_exit();
        }
    }

    fn begin_exit(&self) {
        self.exiting.set(true);
        if self.overlay {
            self.window.set_keyboard_mode(KeyboardMode::None);
        }
        self.set_input_passthrough(true);
        let now = monotonic();
        {
            let mut motion = self.motion.borrow_mut();
            motion.exit.set(0.0);
            motion.exit.move_to(1.0, true, now);
            motion.label.move_to(0.0, true, now);
        }
        self.label_target.set(None);
        self.apply_frame(now);
        self.animate();
        self.flush();
    }

    fn finish_exit(&self) {
        self.exiting.set(false);
        self.motion.borrow_mut().exit.set(0.0);
        self.set_input_passthrough(false);
        self.surface.set_opacity(1.0);
        for face in self.roots.iter().chain(&self.children) {
            face.button.remove_css_class("chosen");
        }
        self.close_group(false);
        self.stop_animation();
        self.presented.set(false);
        self.window.set_visible(false);
        self.flush();
    }

    fn flush(&self) {
        self.display().flush();
    }

    fn set_input_passthrough(&self, passthrough: bool) {
        if let Some(surface) = self.window.surface() {
            let nothing = cairo::Region::create();
            surface.set_input_region(passthrough.then_some(&nothing));
        }
    }

    pub fn dismiss(&self) {
        if self.visible() {
            self.hide_ring(true);
            (self.callbacks.dismissed)();
        }
    }

    fn run(&self, face: Face) {
        let id = self.action_id(face);
        self.button(face).add_css_class("chosen");
        self.hide_ring(true);
        if let Some(id) = id {
            (self.callbacks.selected)(&id);
        }
    }

    fn commit(&self, index: usize) {
        if !self.visible() || index >= self.roots.len() {
            return;
        }
        if self.has_group(index) {
            self.root_selected.set(Some(index));
            self.open_group(index, true);
        } else {
            self.run(Face::Root(index));
        }
    }

    fn commit_child(&self, index: usize) {
        if self.visible() && index < self.child_count() {
            self.run(Face::Child(index));
        }
    }

    fn changed(&self, before: Option<usize>) {
        let selected = self.root_selected.get();
        if before != selected {
            self.child_selected.set(None);
            self.update_labels();
            if selected.is_some() {
                (self.callbacks.hovered)();
            }
        }
    }

    fn select(&self, index: Option<usize>) {
        self.changed(self.root_selected.replace(index));
    }

    fn focus_action(&self, index: usize) {
        if self.press.get().is_some() || !self.visible() {
            return;
        }
        if self.group.get().is_some_and(|group| group != index) {
            self.close_group(true);
        }
        self.select(Some(index));
    }

    fn open_group(&self, index: usize, focus: bool) {
        let Some(config) = self.config() else { return };
        let Some(actions) = group_of(&config, index).filter(|actions| !actions.is_empty()) else {
            return;
        };
        if !self.visible() {
            return;
        }
        if self.group.get() != Some(index) {
            self.cancel_pointer();
            self.clear_fading();
            if let Some(group) = self.group.get() {
                self.roots[group].set_expanded(false);
            }
            self.group.set(Some(index));
            self.child_selected.set(None);
            let count = actions.len().min(self.children.len());
            let positions = child_layout(index, count, self.screen());
            self.roots[index].set_expanded(true);
            for (number, child) in self.children.iter().enumerate() {
                child.button.set_visible(number < count);
            }
            for (number, (child, id)) in self.children.iter().zip(actions).enumerate() {
                let (x, y) = positions[number];
                self.move_to(&child.button, (x - CHILD_RADIUS, y - CHILD_RADIUS));
                if let Some(action) = config.actions.get(id) {
                    let hint = adjustment_hint(action);
                    let text = format!("{}. {}{hint}", number + 1, action.label);
                    child.describe(action, false, self.geometry.get(), &text);
                }
            }
            self.child_positions.replace(positions);
            let now = monotonic();
            let animate = animations_enabled();
            {
                let reveal = &mut self.motion.borrow_mut().group_reveal;
                reveal.set(0.0);
                reveal.move_to(1.0, animate, now);
            }
            self.apply_frame(now);
            self.animate();
        }
        if focus {
            self.child_selected.set(Some(0));
            self.children[0].button.grab_focus();
        }
        self.update_labels();
    }

    fn child_growth(&self, index: usize, count: usize, now: f64) -> f64 {
        let reveal = self.motion.borrow().group_reveal;
        if !reveal.active(now) {
            return reveal.target();
        }
        let delay = GROUP_STAGGER * (index as f64 - (count as f64 - 1.0) / 2.0).abs();
        let progress = ((now - reveal.started() - delay) / GROUP_GROW).clamp(0.0, 1.0);
        1.0 - (1.0 - progress).powi(3)
    }

    fn close_group(&self, animate: bool) {
        self.cancel_pointer();
        if let Some(Face::Child(_)) = self.pointed.get() {
            self.pointed.set(None);
        }
        self.clear_fading();
        if let Some(group) = self.group.take() {
            self.roots[group].set_expanded(false);
            if animate && self.visible() && animations_enabled() {
                self.fading.set(self.child_count());
                let fade = &mut self.motion.borrow_mut().group_fade;
                fade.set(0.0);
                fade.move_to(1.0, true, monotonic());
            }
        }
        self.child_selected.set(None);
        self.child_positions.take();
        self.motion.borrow_mut().group_reveal.set(0.0);
        for (index, child) in self.children.iter().enumerate() {
            if index < self.fading.get() {
                child.button.set_can_target(false);
            } else {
                child.button.set_visible(false);
            }
        }
        self.animate();
    }

    fn clear_fading(&self) {
        for child in &self.children[..self.fading.take()] {
            child.button.set_visible(false);
            child.button.set_can_target(true);
        }
    }

    fn focus_child(&self, index: usize) {
        if self.press.get().is_some() || !self.visible() || index >= self.child_count() {
            return;
        }
        let before = self.child_selected.replace(Some(index));
        self.update_labels();
        if before != Some(index) {
            (self.callbacks.hovered)();
        }
    }

    fn update_labels(&self) {
        let (selected, child, group) = (
            self.root_selected.get(),
            self.child_selected.get(),
            self.group.get(),
        );
        for (index, root) in self.roots.iter().enumerate() {
            let filled = Some(index) == selected || Some(index) == group;
            set_css_class(&root.button, "selected", filled);
        }
        for (index, face) in self.children.iter().enumerate() {
            set_css_class(&face.button, "selected", Some(index) == child);
        }
        let off_the_faces = group.is_some() && self.pointed.get().is_none();
        let nothing = child.is_none() && (selected.is_none() || off_the_faces);
        set_css_class(&self.close, "cancel", nothing);
        let face = match (child, selected) {
            (Some(child), _) if child < self.child_count() => Some(Face::Child(child)),
            (_, Some(selected)) if group.is_none() => Some(Face::Root(selected)),
            _ => None,
        };
        let target = face.map(|face| (group, face));
        if target != self.label_target.replace(target) {
            let (animate, now) = (animations_enabled(), monotonic());
            if let Some(face) = face {
                self.place_label(face);
                let label = &mut self.motion.borrow_mut().label;
                label.set(0.0);
                let start = if animate { now + LABEL_DELAY } else { now };
                label.move_to(1.0, animate, start);
            } else {
                self.motion.borrow_mut().label.move_to(0.0, animate, now);
            }
            self.apply_frame(now);
        }
        self.animate();
    }

    fn place_label(&self, face: Face) {
        let circle = match face {
            Face::Center => return,
            Face::Root(index) => {
                let (dx, dy) = button_center(index);
                Circle {
                    x: CENTER_X + dx,
                    y: CENTER_Y + dy,
                    radius: BUTTON_RADIUS,
                }
            }
            Face::Child(index) => {
                let Some(&(x, y)) = self.child_positions.borrow().get(index) else {
                    return;
                };
                Circle {
                    x,
                    y,
                    radius: CHILD_RADIUS,
                }
            }
        };
        let config = self.config();
        let id = self.action_id(face).unwrap_or_default();
        let action = config.as_ref().and_then(|config| config.actions.get(&id));
        self.callout_label
            .set_text(action.map_or("", |action| &action.label));
        self.callout.set_size_request(-1, -1);
        let (_, width, ..) = self.callout.measure(gtk::Orientation::Horizontal, -1);
        self.callout.set_size_request(width, -1);
        let (_, height, ..) = self.callout.measure(gtk::Orientation::Vertical, width);
        let size = (f64::from(width), f64::from(height));
        let place = place_callout(
            circle,
            self.geometry.get().logical(size),
            self.screen(),
            &self.child_positions.borrow(),
        );
        self.callout_side.set(place.side);
        // Text between two pixels loses the left edge of its first letter.
        let (left, top) = self.stage_point((place.left, place.top));
        self.stage.move_(&self.callout, left.round(), top.round());
    }

    fn animate(&self) {
        if (self.visible() || self.exiting.get())
            && animations_enabled()
            && self.tick.borrow().is_none()
            && self.motion.borrow().active(monotonic())
        {
            let ring = self.this.clone();
            let id = self.canvas.add_tick_callback(move |_, _| {
                let running = ring.upgrade().is_some_and(|ring| ring.tick(monotonic()));
                running.into()
            });
            self.tick.replace(Some(id));
        }
    }

    fn apply_frame(&self, now: f64) {
        let motion = *self.motion.borrow();
        let exiting = self.exiting.get();
        let scale = self.geometry.get().scale;
        let travel = if exiting {
            motion.exit.value(now)
        } else {
            1.0 - motion.reveal.value(now)
        };
        let pull = if exiting { travel } else { 0.0 };
        self.surface
            .set_opacity(1.0 - ((pull - 0.6) / 0.4).clamp(0.0, 1.0));
        let mut poses = self.stage.imp().poses.take();
        poses.clear();
        let mut pose = |widget: &gtk::Widget, scale: f64, shift: Point| {
            poses.insert(widget.clone(), FacePose { scale, shift });
        };
        pose(self.close.upcast_ref(), 1.0 - 0.6 * pull, (0.0, 0.0));
        for (index, root) in self.roots.iter().enumerate() {
            let (dx, dy) = button_center(index);
            let shift = (-dx * travel * scale, -dy * travel * scale);
            pose(root.button.upcast_ref(), 1.0, shift);
        }
        let positions = self.child_positions.borrow();
        for (index, (child, (x, y))) in self.children.iter().zip(positions.iter()).enumerate() {
            child.button.set_opacity(1.0);
            pose(
                child.button.upcast_ref(),
                0.12 + 0.88 * self.child_growth(index, positions.len(), now),
                ((CENTER_X - x) * pull * scale, (CENTER_Y - y) * pull * scale),
            );
        }
        let fade = motion.group_fade.value(now);
        if fade >= 1.0 {
            self.clear_fading();
        }
        for child in &self.children[..self.fading.get()] {
            child.button.set_opacity(1.0 - fade);
            pose(child.button.upcast_ref(), 1.0 - fade, (0.0, 0.0));
        }
        let label = motion.label.value(now);
        self.callout.set_opacity(label);
        let nudge = 4.0 * (1.0 - label) * scale;
        let (side_x, side_y) = self.callout_side.get();
        pose(
            self.callout.upcast_ref(),
            1.0,
            (-side_x * nudge, -side_y * nudge),
        );
        self.stage.imp().poses.replace(poses);
        self.stage.queue_draw();
    }

    fn tick(&self, now: f64) -> bool {
        let active = (self.visible() || self.exiting.get()) && self.motion.borrow().active(now);
        self.apply_frame(now);
        if !active {
            self.tick.take();
            if self.exiting.get() {
                self.finish_exit();
            }
        }
        active
    }

    fn stop_animation(&self) {
        if let Some(tick) = self.tick.take() {
            tick.remove();
        }
    }

    fn motion_preference_changed(&self) {
        let animate = animations_enabled();
        set_css_class(&self.window, "reduced-motion", !animate);
        if !animate {
            self.stop_animation();
            self.motion.borrow_mut().finish();
            if self.exiting.get() {
                self.finish_exit();
            }
            self.clear_fading();
            self.apply_frame(monotonic());
        }
    }

    fn pointer_motion(&self, x: f64, y: f64) {
        if !self.visible() || self.press.get().is_some() {
            return;
        }
        let target = self
            .pointer_target(x, y)
            .filter(|&face| face != Face::Center);
        let before = self.pointed.replace(target);
        if target != before {
            self.cancel_dwell();
        }
        match target {
            None => {
                if before.is_some() {
                    self.point_root(None);
                }
            }
            Some(Face::Child(index)) => self.focus_child(index),
            Some(Face::Root(index)) => {
                if self.group.get().is_none_or(|group| group == index) {
                    self.point_root(Some(index));
                } else if self.dwell.borrow().is_none() {
                    let ring = self.this.clone();
                    let dwell = glib::timeout_add_local_once(GROUP_DWELL, move || {
                        if let Some(ring) = ring.upgrade() {
                            ring.dwell.take();
                            ring.point_root(Some(index));
                        }
                    });
                    self.dwell.replace(Some(dwell));
                }
            }
            Some(Face::Center) => {}
        }
    }

    fn point_root(&self, index: Option<usize>) {
        let before = self.root_selected.replace(index.or(self.group.get()));
        match index {
            Some(index) if self.has_group(index) => self.open_group(index, false),
            Some(_) => self.close_group(true),
            None => self.child_selected.set(None),
        }
        self.changed(before);
        self.update_labels();
    }

    fn cancel_dwell(&self) {
        if let Some(dwell) = self.dwell.take() {
            dwell.remove();
        }
    }

    fn pointer_leave(&self) {
        self.cancel_dwell();
        if self.press.get().is_none() && self.group.get().is_none() && self.pointed.take().is_some()
        {
            self.select(None);
        }
    }

    fn pointer_press(&self, x: f64, y: f64) {
        if self.press.get().is_some() || !self.visible() || !finite(x, y) {
            return;
        }
        self.cancel_dwell();
        self.pointer_token
            .set(self.pointer_token.get().wrapping_add(1));
        self.suppress_native.set(true);
        let face = self.pointer_target(x, y);
        let adjustable = face.is_some_and(|face| self.adjustable_id(face).is_some());
        self.press.set(Some(Press {
            start: (x, y),
            face,
            drag: adjustable.then(|| HorizontalDrag::new(self.logical_point((x, y)))),
        }));
        if let Some(face) = face {
            self.button(face).add_css_class("pressed");
        }
    }

    fn secondary_press(&self, x: f64, y: f64) {
        if !self.visible() || !finite(x, y) {
            return;
        }
        if matches!(self.pointer_target(x, y), None | Some(Face::Center)) {
            self.dismiss();
        }
    }

    fn pointer_drag(&self, dx: f64, dy: f64) {
        let Some(mut press) = self.press.get() else {
            return;
        };
        let (Some(mut drag), Some(face)) = (press.drag, press.face) else {
            return;
        };
        let Some(id) = self.action_id(face) else {
            return;
        };
        if !self.visible() || !finite(dx, dy) {
            return;
        }
        let (x, y) = press.start;
        let delta = drag.move_to(self.logical_point((x + dx, y + dy)));
        press.drag = Some(drag);
        self.press.set(Some(press));
        let direction = if delta > 0 {
            Direction::Increase
        } else {
            Direction::Decrease
        };
        for _ in 0..delta.abs() {
            (self.callbacks.adjusted)(&id, direction);
            if self.press.get().is_none() || !self.visible() {
                break;
            }
        }
    }

    fn pointer_release(&self, x: f64, y: f64) {
        let Some(press) = self.press.get() else {
            return;
        };
        self.pointer_drag(x - press.start.0, y - press.start.1);
        let press = self.press.get();
        let face = press.and_then(|press| press.face);
        let same_face = face == self.pointer_target(x, y);
        let dragged = press
            .and_then(|press| press.drag)
            .is_some_and(|drag| drag.recognized());
        self.cancel_pointer();
        if !same_face || dragged {
            return;
        }
        match face {
            None => {}
            Some(Face::Center) => self.dismiss(),
            Some(Face::Root(index)) => self.commit(index),
            Some(Face::Child(index)) => self.commit_child(index),
        }
    }

    fn cancel_pointer(&self) {
        self.cancel_dwell();
        if let Some(face) = self.press.take().and_then(|press| press.face) {
            self.button(face).remove_css_class("pressed");
        }
        let token = self.pointer_token.get().wrapping_add(1);
        self.pointer_token.set(token);
        if self.suppress_native.get() {
            let ring = self.this.clone();
            glib::idle_add_local_once(move || {
                if let Some(ring) = ring.upgrade()
                    && ring.pointer_token.get() == token
                {
                    ring.suppress_native.set(false);
                }
            });
        }
    }

    fn native_commit(&self, face: Face) {
        if self.suppress_native.get() || self.press.get().is_some() {
            return;
        }
        match face {
            Face::Root(index) => self.commit(index),
            Face::Child(index) => self.commit_child(index),
            Face::Center => {}
        }
    }

    fn key_pressed(&self, key: gdk::Key) -> bool {
        if !self.visible() {
            return false;
        }
        let group = self.group.get();
        match key {
            gdk::Key::Escape | gdk::Key::BackSpace if group.is_some() => {
                self.close_group(true);
                self.root_selected.set(group);
                if let Some(parent) = group {
                    self.roots[parent].button.grab_focus();
                }
                self.update_labels();
            }
            gdk::Key::Escape => self.dismiss(),
            gdk::Key::Return | gdk::Key::space => {
                if self.focus().as_ref() == Some(self.close.upcast_ref()) {
                    self.dismiss();
                } else if let Some(child) = self.child_selected.get() {
                    self.commit_child(child);
                } else if let Some(selected) = self.root_selected.get() {
                    self.commit(selected);
                }
            }
            gdk::Key::Right | gdk::Key::Down => self.step_selection(1),
            gdk::Key::Left | gdk::Key::Up => self.step_selection(-1),
            _ => {
                let Some(index) = digit_index(key) else {
                    return false;
                };
                if group.is_some() {
                    self.commit_child(index);
                } else {
                    self.commit(index);
                }
            }
        }
        true
    }

    fn step_selection(&self, step: isize) {
        if self.group.get().is_some() {
            let index = step_index(self.child_selected.get(), step, self.child_count());
            self.child_selected.set(Some(index));
            self.children[index].button.grab_focus();
            self.update_labels();
        } else {
            let before = self.root_selected.get();
            let index = step_index(before, step, self.roots.len());
            self.root_selected.set(Some(index));
            self.roots[index].button.grab_focus();
            self.changed(before);
        }
    }

    fn move_to(&self, widget: &impl IsA<gtk::Widget>, position: Point) {
        let (x, y) = self.stage_point(position);
        self.stage.move_(widget, x, y);
    }

    fn stage_point(&self, position: Point) -> Point {
        let (x, y) = self.geometry.get().point(position);
        let (left, top) = self.origin.get();
        (x + left, y + top)
    }

    fn logical_point(&self, (x, y): Point) -> Point {
        let (left, top) = self.origin.get();
        self.geometry.get().logical((x - left, y - top))
    }

    fn screen(&self) -> Option<Bounds> {
        let (width, height) = self.output.get()?;
        let (left, top) = self.logical_point((0.0, 0.0));
        let (right, bottom) = self.logical_point((f64::from(width), f64::from(height)));
        Some(Bounds {
            left,
            top,
            right,
            bottom,
        })
    }

    fn position_faces(&self) {
        let corner = (CENTER_X - CENTER_RADIUS, CENTER_Y - CENTER_RADIUS);
        self.move_to(&self.close, corner);
        for (index, root) in self.roots.iter().enumerate() {
            let (dx, dy) = button_center(index);
            let corner = (CENTER_X + dx - BUTTON_RADIUS, CENTER_Y + dy - BUTTON_RADIUS);
            self.move_to(&root.button, corner);
        }
    }

    fn surface_point(&self, (x, y): Point) -> Option<Point> {
        let point = gtk::graphene::Point::new(x as f32, y as f32);
        let point = self.window.compute_point(&self.surface, &point)?;
        Some((f64::from(point.x()), f64::from(point.y())))
    }

    fn adjust_at(&self, x: f64, y: f64, dx: f64, dy: f64) -> bool {
        if !finite(dx, dy) || (dx == 0.0 && dy == 0.0) {
            return false;
        }
        let face = self.pointer_target(x, y);
        let Some(id) = face.and_then(|face| self.adjustable_id(face)) else {
            return false;
        };
        let increase = if dy == 0.0 { dx > 0.0 } else { dy < 0.0 };
        let direction = if increase {
            Direction::Increase
        } else {
            Direction::Decrease
        };
        (self.callbacks.adjusted)(&id, direction)
    }

    fn pointer_target(&self, x: f64, y: f64) -> Option<Face> {
        if !self.visible() || !finite(x, y) {
            return None;
        }
        let (x, y) = self.logical_point((x, y));
        if (x - CENTER_X).hypot(y - CENTER_Y) <= CENTER_RADIUS {
            return Some(Face::Center);
        }
        let positions = self.child_positions.borrow();
        let child = positions
            .iter()
            .position(|(cx, cy)| (x - cx).hypot(y - cy) <= CHILD_RADIUS);
        if let Some(child) = child {
            let grown = self.child_growth(child, positions.len(), monotonic()) >= 0.6;
            return grown.then_some(Face::Child(child));
        }
        button_at(x - CENTER_X, y - CENTER_Y).map(Face::Root)
    }

    fn adjustable_id(&self, face: Face) -> Option<String> {
        if self.preview.get() || matches!(face, Face::Root(index) if self.has_group(index)) {
            return None;
        }
        let id = self.action_id(face)?;
        let config = self.config()?;
        config.actions.get(&id)?.adjustment.as_ref()?;
        Some(id)
    }

    pub fn yield_keyboard(&self) {
        if self.keyboard_yielded.get() || !self.visible() {
            return;
        }
        self.saved_focus.replace(self.focus());
        self.keyboard_yielded.set(true);
        if self.overlay {
            self.window.set_keyboard_mode(KeyboardMode::None);
        }
        self.flush();
    }

    pub fn resume_keyboard(&self) {
        if !self.keyboard_yielded.get() || !self.visible() {
            return;
        }
        self.keyboard_yielded.set(false);
        if self.overlay {
            self.window.set_keyboard_mode(KeyboardMode::Exclusive);
        }
        self.flush();
        match self.saved_focus.take().filter(WidgetExt::is_visible) {
            Some(focus) => focus.grab_focus(),
            None => self.canvas.grab_focus(),
        };
    }
}

impl Drop for ActionsRing {
    fn drop(&mut self) {
        self.locator.take();
        self.unmapped();
        self.window.destroy();
    }
}

pub(crate) fn digit_index(key: gdk::Key) -> Option<usize> {
    [
        gdk::Key::_1,
        gdk::Key::_2,
        gdk::Key::_3,
        gdk::Key::_4,
        gdk::Key::_5,
        gdk::Key::_6,
        gdk::Key::_7,
        gdk::Key::_8,
    ]
    .iter()
    .position(|digit| *digit == key)
}

pub(crate) fn step_index(current: Option<usize>, step: isize, count: usize) -> usize {
    current.map_or(0, |index| {
        index.saturating_add_signed(step + count as isize) % count.max(1)
    })
}

#[cfg(test)]
mod tests;
