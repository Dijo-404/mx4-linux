//! Native 3D mouse artwork, image fallback and accessible surface callouts.

use std::{
    cell::{Cell, OnceCell, RefCell},
    rc::Rc,
    time::Duration,
};

use adw::{prelude::*, subclass::prelude::*};
use gtk::{
    cairo, gdk,
    glib::{self, clone},
    graphene, pango,
};
use mx4_core::{
    gltf::View,
    model_motion::{DRAG_RADIANS_PER_PIXEL, ModelMotion, Showcase, quaternion_multiply},
    mouse_motion::{Frame, anchor_position, sample_pose},
};

use crate::{
    assets::{self, ANCHORS, ORBIT, WHEEL_TIMELINE},
    model_renderer::ModelRenderer,
};

/// A mouse button that can carry an action.
pub struct Button {
    pub cid: u16,
    pub title: &'static str,
    pub anchor: &'static str,
    /// Callout position relative to the control, in pixels.
    pub offset: (f64, f64),
}

const fn button(cid: u16, title: &'static str, anchor: &'static str, x: f64, y: f64) -> Button {
    Button {
        cid,
        title,
        anchor,
        offset: (x, y),
    }
}

/// Source-model geometry is visual registration, independently mapped to the
/// reviewed CID allowlist. The thumb wheel is deliberately a settings target.
pub const BUTTONS: [Button; 6] = [
    button(82, "Middle button", "main_wheel", 20.0, -20.0),
    button(83, "Back", "back_button", -10.0, 54.0),
    button(86, "Forward", "forward_button", -130.0, -8.0),
    button(195, "Gesture button", "extra_thumb_button", -145.0, -42.0),
    button(196, "Shift wheel mode", "wheel_mode", 20.0, 10.0),
    button(416, "Haptic panel", "haptic_panel", -150.0, 35.0),
];

/// One bounded cache serves both the home card and the detail illustration. At
/// 512px a camera texture is 1 MiB; original 768px wheel frames are 2.25 MiB.
/// The byte limit includes both sizes and avoids a full decoded atlas per widget.
const TEXTURE_BUDGET: i32 = 16 * 1024 * 1024;

thread_local! {
    /// The most recently used texture is last.
    static TEXTURES: RefCell<Vec<(&'static str, gdk::Texture)>> = RefCell::default();
}

fn texture_for(name: &'static str) -> Option<gdk::Texture> {
    TEXTURES.with_borrow_mut(|cache| {
        let texture = match cache.iter().position(|(known, _)| *known == name) {
            Some(index) => cache.remove(index).1,
            None => {
                let data = glib::Bytes::from_static(assets::picture(name)?);
                gdk::Texture::from_bytes(&data).ok()?
            }
        };
        cache.push((name, texture.clone()));
        while cache.len() > 1 && cached_bytes(cache) > TEXTURE_BUDGET {
            cache.remove(0);
        }
        Some(texture)
    })
}

fn cached_bytes(cache: &[(&str, gdk::Texture)]) -> i32 {
    cache.iter().map(|(_, t)| t.width() * t.height() * 4).sum()
}

/// Monotonic seconds, on the clock of GTK's frame times.
pub(crate) fn monotonic() -> f64 {
    glib::monotonic_time() as f64 / 1e6
}

pub(crate) fn animations_enabled() -> bool {
    gtk::Settings::default().is_some_and(|settings| settings.is_gtk_enable_animations())
}

/// A handler on an object that outlives the widget.
pub(crate) type Connection = Cell<Option<(glib::Object, glib::SignalHandlerId)>>;

pub(crate) fn disconnect(connection: &Connection) {
    if let Some((object, handler)) = connection.take() {
        object.disconnect(handler);
    }
}

pub(crate) fn connect_animations(
    callback: impl Fn() + 'static,
) -> Option<(glib::Object, glib::SignalHandlerId)> {
    let settings = gtk::Settings::default()?;
    let handler = settings.connect_gtk_enable_animations_notify(move |_| callback());
    Some((settings.upcast(), handler))
}

mod baked {
    use super::*;

    #[derive(Default)]
    pub struct BakedPicture {
        /// The camera orbit of the current product picture.
        pub frames: Cell<Option<&'static [Frame]>>,
        /// A wheel frame replaces the camera orbit.
        pub override_: Cell<bool>,
        pub pose: Cell<f64>,
        pub texture: RefCell<Option<gdk::Texture>>,
        /// The neighbouring pose and how far it is blended in.
        pub next: RefCell<Option<(gdk::Texture, f64)>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for BakedPicture {
        const NAME: &'static str = "Mx4BakedPicture";
        type Type = super::BakedPicture;
        type ParentType = gtk::Widget;

        fn class_init(class: &mut Self::Class) {
            // The default role "generic" has no name, so the label would be lost.
            class.set_accessible_role(gtk::AccessibleRole::Img);
        }
    }

    impl ObjectImpl for BakedPicture {
        fn constructed(&self) {
            self.parent_constructed();
            let picture = self.obj();
            picture.set_can_target(false);
            let label = "Silver MX Master 4 product illustration";
            picture.update_property(&[gtk::accessible::Property::Label(label)]);
        }
    }

    impl WidgetImpl for BakedPicture {
        fn measure(&self, _: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            (0, 1, -1, -1)
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let picture = self.obj();
            let (width, height) = (picture.width() as f32, picture.height() as f32);
            let bounds = graphene::Rect::new(0.0, 0.0, width, height);
            let Some(texture) = &*self.texture.borrow() else {
                return;
            };
            match &*self.next.borrow() {
                Some((next, blend)) => {
                    snapshot.push_cross_fade(*blend);
                    snapshot.append_texture(texture, &bounds);
                    snapshot.pop();
                    snapshot.append_texture(next, &bounds);
                    snapshot.pop();
                }
                None => snapshot.append_texture(texture, &bounds),
            }
        }
    }
}

glib::wrapper! {
    /// Interpolated baked pictures, shown while the 3D view is not.
    pub struct BakedPicture(ObjectSubclass<baked::BakedPicture>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl BakedPicture {
    fn new() -> Self {
        glib::Object::new()
    }

    fn set_filename(&self, name: &'static str) {
        let imp = self.imp();
        let frames = match name {
            "overview.png" => &ORBIT.views.overview[..],
            "underside.png" => &ORBIT.views.underside[..],
            _ => {
                imp.override_.set(true);
                imp.texture.replace(texture_for(name));
                imp.next.take();
                self.queue_draw();
                return;
            }
        };
        imp.override_.set(false);
        if !imp
            .frames
            .get()
            .is_some_and(|shown| std::ptr::eq(shown, frames))
        {
            imp.frames.set(Some(frames));
            imp.pose.set(0.0);
        }
        self.update_pose();
    }

    fn set_camera_pose(&self, pose: f64) {
        self.imp().pose.set(pose.clamp(-1.0, 1.0));
        self.update_pose();
    }

    fn anchor(&self, name: &str) -> Option<[f64; 2]> {
        let imp = self.imp();
        anchor_position(imp.frames.get()?, imp.pose.get(), name)
    }

    fn update_pose(&self) {
        let imp = self.imp();
        if !imp.override_.get()
            && let Some(frames) = imp.frames.get()
            && let Some((first, second, blend)) = sample_pose(frames, imp.pose.get())
        {
            imp.texture.replace(texture_for(&first.file));
            let next = (blend > 0.001).then(|| texture_for(&second.file)).flatten();
            imp.next.replace(next.map(|texture| (texture, blend)));
        }
        self.queue_draw();
    }
}

/// Angular velocity over the last 100 ms of a drag, or `None` for a held release.
///
/// Samples are `[time, dx, dy]` with cumulative offsets.
fn release_rate(samples: &[[f64; 3]], now: f64) -> Option<[f64; 2]> {
    let first = samples.iter().find(|sample| now - sample[0] <= 0.1)?;
    let last = samples.last()?;
    let span = last[0] - first[0];
    if now - last[0] > 0.05 || span < 0.012 {
        return None;
    }
    let scale = DRAG_RADIANS_PER_PIXEL / span;
    Some([(last[1] - first[1]) * scale, (last[2] - first[2]) * scale])
}

mod model {
    use super::*;

    pub struct ModelPicture {
        pub fallback: BakedPicture,
        pub renderer: ModelRenderer,
        pub motion: RefCell<ModelMotion>,
        /// Only the home card presents the product; page views stay still for their callouts.
        pub showcase: RefCell<Showcase>,
        pub interactive: Cell<bool>,
        pub drag_samples: RefCell<Vec<[f64; 3]>>,
        pub view: Cell<View>,
        pub motion_enabled: Cell<bool>,
        pub camera_hold: Cell<bool>,
        pub tick_id: RefCell<Option<gtk::TickCallbackId>>,
        pub next_frame: Cell<f64>,
        pub on_pose_changed: RefCell<Option<Rc<dyn Fn()>>>,
        pub disposed: Cell<bool>,
        pub ready_source: RefCell<Option<glib::SourceId>>,
        pub settings_handler: Connection,
        pub window_handler: Connection,
    }

    impl Default for ModelPicture {
        fn default() -> Self {
            Self {
                fallback: BakedPicture::new(),
                renderer: ModelRenderer::default(),
                motion: RefCell::new(ModelMotion::new(View::Overview.orientation())),
                showcase: RefCell::default(),
                interactive: Cell::default(),
                drag_samples: RefCell::default(),
                view: Cell::default(),
                motion_enabled: Cell::new(true),
                camera_hold: Cell::default(),
                tick_id: RefCell::default(),
                next_frame: Cell::default(),
                on_pose_changed: RefCell::default(),
                disposed: Cell::default(),
                ready_source: RefCell::default(),
                settings_handler: Cell::default(),
                window_handler: Cell::default(),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for ModelPicture {
        const NAME: &'static str = "Mx4ModelPicture";
        type Type = super::ModelPicture;
        type ParentType = adw::Bin;

        fn class_init(class: &mut Self::Class) {
            // The default role "generic" has no name, so the label would be lost.
            class.set_accessible_role(gtk::AccessibleRole::Group);
        }
    }

    impl ObjectImpl for ModelPicture {
        fn constructed(&self) {
            self.parent_constructed();
            let picture = self.obj();
            picture.set_halign(gtk::Align::Center);
            picture.set_valign(gtk::Align::Center);
            picture.add_css_class("mouse-model");
            let overlay = gtk::Overlay::new();
            overlay.set_child(Some(&self.fallback));
            overlay.add_overlay(&self.renderer);
            overlay.set_measure_overlay(&self.renderer, false);
            picture.set_child(Some(&overlay));
            self.renderer.connect_ready(clone!(
                #[weak]
                picture,
                move || picture.renderer_ready()
            ));
            self.renderer.connect_failure(clone!(
                #[weak]
                picture,
                move || picture.renderer_failed()
            ));
            // Without its GL context the renderer shows nothing until every texture is loaded again.
            // This runs before the renderer lets go of it, so `ready` is not up to date here.
            self.renderer.connect_unrealize(clone!(
                #[weak]
                picture,
                move |_| picture.imp().fallback.set_opacity(1.0)
            ));
            self.settings_handler.set(connect_animations(clone!(
                #[weak]
                picture,
                move || picture.animations_changed()
            )));
        }

        fn dispose(&self) {
            self.obj().dispose_art();
        }
    }

    impl WidgetImpl for ModelPicture {
        fn focus(&self, _: gtk::DirectionType) -> bool {
            // AdwBin offers Tab only to its child, which takes no focus.
            let picture = self.obj();
            picture.is_focusable() && !picture.is_focus() && picture.grab_focus()
        }

        fn map(&self) {
            self.parent_map();
            self.obj().mapped();
        }

        fn unmap(&self) {
            self.obj().unmapped();
            self.parent_unmap();
        }
    }

    impl BinImpl for ModelPicture {}
}

glib::wrapper! {
    /// On-demand 3D viewport with native gestures and a portable image fallback.
    pub struct ModelPicture(ObjectSubclass<model::ModelPicture>)
        @extends adw::Bin, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl ModelPicture {
    /// An interactive picture can be turned and zoomed, and presents itself when shown.
    pub fn new(interactive: bool) -> Self {
        let picture: Self = glib::Object::new();
        picture.imp().interactive.set(interactive);
        picture.set_focusable(interactive);
        let label = if interactive {
            "MX Master 4 3D model. Drag to rotate, scroll to zoom. Arrow keys rotate; Home resets."
        } else {
            "MX Master 4 product illustration"
        };
        picture.update_property(&[gtk::accessible::Property::Label(label)]);
        if interactive {
            picture.set_cursor_from_name(Some("grab"));
            picture.set_tooltip_text(Some(
                "Drag in any direction to rotate · Scroll to zoom · Home to reset",
            ));
            picture.add_controllers();
        }
        picture
    }

    fn add_controllers(&self) {
        let drag = gtk::GestureDrag::new();
        drag.set_button(1);
        drag.connect_drag_begin(clone!(
            #[weak(rename_to = picture)]
            self,
            move |gesture, _, _| {
                if picture.drag_begin() {
                    gesture.set_state(gtk::EventSequenceState::Claimed);
                }
            }
        ));
        drag.connect_drag_update(clone!(
            #[weak(rename_to = picture)]
            self,
            move |_, dx, dy| picture.drag_update(dx, dy)
        ));
        drag.connect_drag_end(clone!(
            #[weak(rename_to = picture)]
            self,
            move |_, _, _| picture.drag_end()
        ));
        drag.connect_cancel(clone!(
            #[weak(rename_to = picture)]
            self,
            move |_, _| picture.drag_end()
        ));
        self.add_controller(drag);
        let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
        scroll.connect_scroll(clone!(
            #[weak(rename_to = picture)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |controller, _, dy| picture.scroll(controller.unit(), dy)
        ));
        self.add_controller(scroll);
        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(clone!(
            #[weak(rename_to = picture)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, state| picture.key_pressed(key, state)
        ));
        self.add_controller(keys);
        let hover = gtk::EventControllerMotion::new();
        hover.connect_motion(clone!(
            #[weak(rename_to = picture)]
            self,
            move |_, x, y| picture.hover(Some((x, y)))
        ));
        hover.connect_leave(clone!(
            #[weak(rename_to = picture)]
            self,
            move |_| picture.hover(None)
        ));
        self.add_controller(hover);
    }

    /// Called after every change of the shown pose.
    pub fn connect_pose_changed(&self, callback: impl Fn() + 'static) {
        self.imp().on_pose_changed.replace(Some(Rc::new(callback)));
    }

    fn pose_changed(&self) {
        let callback = self.imp().on_pose_changed.borrow().clone();
        callback.inspect(|callback| callback());
    }

    /// Whether the 3D view is shown instead of the illustration.
    pub fn ready(&self) -> bool {
        self.imp().renderer.ready()
    }

    /// A page turn is in progress.
    pub fn turning(&self) -> bool {
        self.imp().motion.borrow().active()
    }

    fn renderer_ready(&self) {
        let imp = self.imp();
        if imp.disposed.get() {
            return;
        }
        // GLArea reports readiness while GTK is snapshotting. Moving callouts
        // here would invalidate their allocation in the middle of that snapshot.
        if imp.ready_source.borrow().is_none() {
            let source = glib::idle_add_local_once(clone!(
                #[weak(rename_to = picture)]
                self,
                move || picture.finish_ready()
            ));
            imp.ready_source.replace(Some(source));
        }
    }

    fn finish_ready(&self) {
        let imp = self.imp();
        imp.ready_source.take();
        if imp.disposed.get() || !self.ready() {
            return;
        }
        imp.renderer.set_visible(true);
        imp.fallback
            .set_opacity(if imp.camera_hold.get() { 1.0 } else { 0.0 });
        self.present();
    }

    fn mapped(&self) {
        let imp = self.imp();
        if imp.interactive.get()
            && let Some(window) = self.root().and_downcast::<gtk::Window>()
        {
            let handler = window.connect_is_active_notify(clone!(
                #[weak(rename_to = picture)]
                self,
                move |_| picture.sync_playback()
            ));
            imp.window_handler.set(Some((window.upcast(), handler)));
        }
        self.present();
    }

    fn unmapped(&self) {
        self.stop_ambient();
        disconnect(&self.imp().window_handler);
    }

    /// Turns the home model into place whenever its card is shown.
    fn present(&self) {
        let imp = self.imp();
        if imp.interactive.get() && self.ready() && self.animations() {
            imp.showcase.borrow_mut().start_reveal();
        }
        self.update_pose();
        self.sync_playback();
    }

    fn bake(&self) {
        let imp = self.imp();
        if imp.interactive.get() {
            let offset = imp.showcase.borrow_mut().bake();
            let mut motion = imp.motion.borrow_mut();
            motion.orientation = quaternion_multiply(offset, motion.orientation);
        }
    }

    fn hover(&self, pointer: Option<(f64, f64)>) {
        let imp = self.imp();
        if !self.ready() || imp.motion.borrow().dragging() || !self.animations() {
            return;
        }
        let (x, y) = match pointer {
            Some((x, y)) => (
                x / f64::from(self.width().max(1)) * 2.0 - 1.0,
                y / f64::from(self.height().max(1)) * 2.0 - 1.0,
            ),
            None => (0.0, 0.0),
        };
        imp.showcase.borrow_mut().point(x, y);
        self.sync_playback();
    }

    fn renderer_failed(&self) {
        let imp = self.imp();
        imp.motion.borrow_mut().stop();
        self.stop_ambient();
        imp.renderer.set_visible(false);
        imp.fallback.set_opacity(1.0);
        self.set_cursor_from_name(Some("default"));
        if imp.interactive.get() {
            self.set_tooltip_text(Some(
                "3D view unavailable on this display. Product illustration shown.",
            ));
        }
        self.update_pose();
    }

    /// Selects the illustration behind the 3D view, for example `overview.png`.
    pub fn set_filename(&self, name: &'static str) {
        self.imp().fallback.set_filename(name);
    }

    pub fn view(&self) -> View {
        self.imp().view.get()
    }

    /// Turns the model to a page pose.
    pub fn set_view(&self, view: View) {
        let imp = self.imp();
        if imp.view.replace(view) == view {
            return;
        }
        let animate = self.animations() && imp.renderer.failure().is_none();
        let backward = view == View::Underside;
        imp.motion
            .borrow_mut()
            .transition_to(view.orientation(), animate, backward);
        self.update_pose();
        self.sync_playback();
    }

    /// Shows a page pose at once; a rebuilt page keeps the pose of its predecessor with it.
    pub fn restore_view(&self, view: View) {
        self.imp().view.set(view);
        self.imp()
            .motion
            .borrow_mut()
            .transition_to(view.orientation(), false, false);
        self.update_pose();
        self.sync_playback();
    }

    fn animations(&self) -> bool {
        self.motion_enabled() && animations_enabled()
    }

    pub fn motion_enabled(&self) -> bool {
        self.imp().motion_enabled.get()
    }

    /// Pauses at the visible pose; resumes without advancing hidden elapsed time.
    pub fn set_motion_enabled(&self, enabled: bool) {
        self.imp().motion_enabled.set(enabled);
        self.sync_playback();
    }

    fn animations_changed(&self) {
        if !animations_enabled() {
            {
                let mut motion = self.imp().motion.borrow_mut();
                if motion.active() {
                    motion.transition_to(self.view().orientation(), false, false);
                }
                motion.stop();
            }
            self.update_pose();
        }
        self.sync_playback();
    }

    pub fn reset_view(&self) {
        self.bake();
        let animate = self.animations();
        self.imp().motion.borrow_mut().reset(animate);
        self.update_pose();
        self.sync_playback();
    }

    /// Returns whether the drag turns the model.
    fn drag_begin(&self) -> bool {
        if !self.ready() {
            return false;
        }
        self.grab_focus();
        self.stop_ambient();
        self.bake();
        self.imp().drag_samples.borrow_mut().clear();
        self.imp().motion.borrow_mut().begin_drag();
        self.set_cursor_from_name(Some("grabbing"));
        true
    }

    fn drag_update(&self, dx: f64, dy: f64) {
        let imp = self.imp();
        if self.ready() && imp.motion.borrow().dragging() {
            imp.motion.borrow_mut().drag(dx, dy);
            let mut samples = imp.drag_samples.borrow_mut();
            if samples.len() > 5 {
                samples.remove(0);
            }
            samples.push([monotonic(), dx, dy]);
            drop(samples);
            self.update_pose();
        }
    }

    fn drag_end(&self) {
        let imp = self.imp();
        let released = imp.motion.borrow().dragging();
        imp.motion.borrow_mut().end_drag();
        self.set_cursor_from_name(Some(if self.ready() { "grab" } else { "default" }));
        if !released {
            return;
        }
        let rate = release_rate(&imp.drag_samples.take(), monotonic());
        if self.animations()
            && let Some([yaw, pitch]) = rate
        {
            imp.motion.borrow_mut().fling(yaw, pitch);
        }
        self.sync_playback();
    }

    fn scroll(&self, unit: gdk::ScrollUnit, dy: f64) -> glib::Propagation {
        if !self.ready() {
            return glib::Propagation::Proceed;
        }
        // Touchpads report pixels, wheels report notches.
        let notches = if unit == gdk::ScrollUnit::Surface {
            dy / 40.0
        } else {
            dy
        };
        // Zoom keeps the orientation; the sway only pauses.
        self.imp().showcase.borrow_mut().idle = 0.0;
        self.imp().motion.borrow_mut().scroll(notches);
        self.update_pose();
        glib::Propagation::Stop
    }

    fn key_pressed(&self, key: gdk::Key, state: gdk::ModifierType) -> glib::Propagation {
        let shortcut = gdk::ModifierType::CONTROL_MASK
            | gdk::ModifierType::ALT_MASK
            | gdk::ModifierType::SUPER_MASK;
        if !self.ready() || state.intersects(shortcut) {
            return glib::Propagation::Proceed;
        }
        let (yaw, pitch) = match key {
            gdk::Key::Left => (-0.16, 0.0),
            gdk::Key::Right => (0.16, 0.0),
            gdk::Key::Up => (0.0, -0.16),
            gdk::Key::Down => (0.0, 0.16),
            gdk::Key::Home | gdk::Key::_0 => {
                self.reset_view();
                return glib::Propagation::Stop;
            }
            gdk::Key::plus | gdk::Key::equal | gdk::Key::KP_Add => {
                return self.scroll(gdk::ScrollUnit::Wheel, -1.0);
            }
            gdk::Key::minus | gdk::Key::KP_Subtract => {
                return self.scroll(gdk::ScrollUnit::Wheel, 1.0);
            }
            _ => return glib::Propagation::Proceed,
        };
        self.bake();
        self.imp().motion.borrow_mut().rotate(yaw, pitch);
        self.update_pose();
        glib::Propagation::Stop
    }

    /// Shows the illustration for a wheel preview; returns its camera pose.
    fn hold_camera(&self) -> f64 {
        let imp = self.imp();
        imp.camera_hold.set(true);
        self.stop_ambient();
        imp.renderer.set_opacity(0.0);
        imp.fallback.set_opacity(1.0);
        imp.fallback.imp().pose.get()
    }

    fn release_camera(&self) {
        let imp = self.imp();
        imp.camera_hold.set(false);
        imp.renderer.set_opacity(1.0);
        imp.fallback
            .set_opacity(if self.ready() { 0.0 } else { 1.0 });
        self.sync_playback();
    }

    fn set_camera_pose(&self, pose: f64) {
        self.imp().fallback.set_camera_pose(pose);
        self.pose_changed();
    }

    /// Position of a named control in the picture, from 0 to 1 in both axes.
    pub fn anchor(&self, name: &str) -> Option<[f64; 2]> {
        let imp = self.imp();
        if self.ready() && !imp.camera_hold.get() {
            imp.renderer.project_anchor(name)
        } else {
            imp.fallback.anchor(name)
        }
    }

    pub fn anchor_visible(&self, name: &str) -> bool {
        let imp = self.imp();
        let baked = !self.ready() || imp.camera_hold.get();
        !self.turning() && (baked || imp.renderer.anchor_visible(name))
    }

    fn update_pose(&self) {
        let imp = self.imp();
        {
            let (motion, showcase) = (imp.motion.borrow(), imp.showcase.borrow());
            let (mut orientation, mut zoom) = (motion.orientation, motion.zoom);
            if imp.interactive.get() {
                orientation = quaternion_multiply(showcase.offset(), orientation);
                zoom *= showcase.scale();
            }
            imp.renderer.set_orientation(orientation);
            imp.renderer.set_zoom(zoom);
        }
        self.pose_changed();
    }

    fn sync_playback(&self) {
        let imp = self.imp();
        if imp.interactive.get() {
            let enabled = self.ready() && !imp.disposed.get() && self.animations();
            if !enabled && imp.showcase.borrow().active() {
                self.bake(); // Pause and reduced motion freeze the visible pose.
            }
            // An unfocused window lets the sway ease out, so the frame clock can stop.
            let window = self.root().and_downcast::<gtk::Window>();
            imp.showcase.borrow_mut().sway = enabled && window.is_some_and(|w| w.is_active());
        }
        let active = !imp.disposed.get()
            && self.is_mapped()
            && !imp.camera_hold.get()
            && self.animations()
            && (imp.motion.borrow().moving() || imp.showcase.borrow().active());
        if !active {
            self.stop_ambient();
        } else if imp.tick_id.borrow().is_none() {
            imp.motion.borrow_mut().suspend();
            imp.showcase.borrow_mut().suspend();
            let id = self
                .add_tick_callback(|picture, clock| picture.tick(clock.frame_time() as f64 / 1e6));
            imp.tick_id.replace(Some(id));
        }
    }

    fn tick(&self, now: f64) -> glib::ControlFlow {
        let imp = self.imp();
        if now + 0.0001 < imp.next_frame.get() {
            return glib::ControlFlow::Continue;
        }
        let active = {
            let (mut motion, mut showcase) = (imp.motion.borrow_mut(), imp.showcase.borrow_mut());
            let mut active = motion.advance(now);
            if !motion.dragging() {
                active |= showcase.advance(now);
            }
            // The slow sway alone looks identical at 30 fps and costs half the work.
            let steady = showcase.steady() && !motion.moving();
            let interval = if steady { 1.0 / 30.0 } else { 1.0 / 60.0 };
            imp.next_frame.set(now + interval);
            active
        };
        self.update_pose();
        if active {
            glib::ControlFlow::Continue
        } else {
            imp.tick_id.take();
            imp.next_frame.set(0.0);
            glib::ControlFlow::Break
        }
    }

    fn stop_ambient(&self) {
        let imp = self.imp();
        if let Some(id) = imp.tick_id.take() {
            id.remove();
        }
        imp.motion.borrow_mut().suspend();
        imp.showcase.borrow_mut().suspend();
        if imp.interactive.get() {
            self.set_cursor_from_name(Some(if self.ready() { "grab" } else { "default" }));
        }
        imp.next_frame.set(0.0);
    }

    /// Stops all activity and releases the GL objects now instead of with the widget.
    pub fn dispose_art(&self) {
        let imp = self.imp();
        if imp.disposed.replace(true) {
            return;
        }
        self.unmapped();
        if let Some(source) = imp.ready_source.take() {
            source.remove();
        }
        imp.on_pose_changed.take();
        imp.renderer.dispose_art();
        disconnect(&imp.settings_handler);
    }
}

/// A label on the artwork that opens one settings target.
#[derive(Clone, Debug, PartialEq)]
pub struct Callout {
    pub key: String,
    pub label: String,
    /// The control it points at, as named in `surface-anchors.json`.
    pub anchor: &'static str,
    /// Position relative to the control, in pixels.
    pub offset: (f64, f64),
}

/// The widgets of one callout.
pub struct Placed {
    callout: Callout,
    button: gtk::ToggleButton,
    /// An invisible target on the control itself.
    marker: gtk::ToggleButton,
    /// Where the leader line meets the label.
    center: Cell<(f64, f64)>,
}

/// Size and corner of the square artwork in the view.
#[derive(Clone, Copy, Debug, PartialEq)]
struct ArtBounds {
    x: f64,
    y: f64,
    size: f64,
}

/// Moves a label away from the ones placed before it.
///
/// Rectangles are `[x, y, width, height]`. All labels stay inside the view, so
/// they remain reachable even in a narrow overlay or small window.
fn place(bounds: [f64; 4], placed: &[[f64; 4]], view_height: f64) -> f64 {
    let [x, y, width, height] = bounds;
    let step = height + 6.0;
    let inside = |y: f64| y.min(view_height - height - 6.0).max(6.0);
    [0.0, 1.0, -1.0, 2.0, -2.0, 3.0, -3.0, 4.0, -4.0]
        .into_iter()
        .map(|distance| inside(y + distance * step))
        .find(|y| {
            placed.iter().all(|&[px, py, pw, ph]| {
                x + width + 4.0 <= px
                    || px + pw + 4.0 <= x
                    || y + height + 4.0 <= py
                    || py + ph + 4.0 <= *y
            })
        })
        .unwrap_or(y)
}

/// Seconds of a wheel preview: settle the camera, turn the wheel, move back.
const WHEEL_SETTLE: f64 = 0.14;
const WHEEL_TURN: f64 = 0.45;
const PULSE_SECONDS: f64 = 0.8;

fn smoothstep(progress: f64) -> f64 {
    progress * progress * (3.0 - 2.0 * progress)
}

type Selected = Box<dyn Fn(&str)>;

mod view {
    use super::*;

    pub struct MouseView {
        pub selected: OnceCell<Selected>,
        pub picture: ModelPicture,
        pub space: gtk::DrawingArea,
        pub lines: gtk::DrawingArea,
        pub layer: gtk::Fixed,
        pub callouts: RefCell<Vec<Placed>>,
        pub target: RefCell<Option<String>>,
        pub view: Cell<View>,
        pub(super) art_bounds: Cell<Option<ArtBounds>>,
        pub host_channel: Cell<Option<usize>>,
        pub online: Cell<bool>,
        pub last_frame: Cell<&'static str>,
        pub wheel_source: RefCell<Option<glib::SourceId>>,
        pub wheel_started: Cell<f64>,
        /// Camera pose to return to after a wheel preview.
        pub wheel_pose: Cell<f64>,
        pub pulse_source: RefCell<Option<glib::SourceId>>,
        pub pulse_started: Cell<f64>,
        pub style_handler: Connection,
        pub settings_handler: Connection,
    }

    impl Default for MouseView {
        fn default() -> Self {
            Self {
                selected: OnceCell::new(),
                picture: ModelPicture::new(false),
                space: gtk::DrawingArea::new(),
                lines: gtk::DrawingArea::new(),
                layer: gtk::Fixed::new(),
                callouts: RefCell::default(),
                target: RefCell::default(),
                view: Cell::default(),
                art_bounds: Cell::default(),
                host_channel: Cell::default(),
                online: Cell::default(),
                last_frame: Cell::default(),
                wheel_source: RefCell::default(),
                wheel_started: Cell::default(),
                wheel_pose: Cell::default(),
                pulse_source: RefCell::default(),
                pulse_started: Cell::default(),
                style_handler: Cell::default(),
                settings_handler: Cell::default(),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for MouseView {
        const NAME: &'static str = "Mx4MouseView";
        type Type = super::MouseView;
        type ParentType = adw::Bin;
    }

    impl ObjectImpl for MouseView {
        fn constructed(&self) {
            self.parent_constructed();
            self.obj().build();
        }

        fn dispose(&self) {
            self.obj().dispose_art();
        }
    }

    impl WidgetImpl for MouseView {
        fn unmap(&self) {
            self.obj().stop();
            self.parent_unmap();
        }
    }

    impl BinImpl for MouseView {}
}

glib::wrapper! {
    /// Responsive artwork canvas; callout buttons retain native keyboard focus.
    pub struct MouseView(ObjectSubclass<view::MouseView>)
        @extends adw::Bin, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl MouseView {
    /// `selected` receives the key of the callout that was clicked.
    pub fn new(selected: impl Fn(&str) + 'static) -> Self {
        let view: Self = glib::Object::new();
        // The cell of a new object is empty.
        let _ = view.imp().selected.set(Box::new(selected));
        view
    }

    fn build(&self) {
        let imp = self.imp();
        self.set_hexpand(true);
        self.set_vexpand(true);
        imp.picture.set_margin_top(52);
        imp.space.set_content_width(280);
        imp.space.set_content_height(250);
        imp.space.set_hexpand(true);
        imp.space.set_vexpand(true);
        imp.space.connect_resize(clone!(
            #[weak(rename_to = view)]
            self,
            move |_, width, height| view.allocate_art(width, height)
        ));
        imp.lines.set_can_target(false);
        imp.lines.set_draw_func(clone!(
            #[weak(rename_to = view)]
            self,
            move |_, cr, _, _| {
                // Cairo keeps a failed context failed; there is nothing to do about one frame.
                let _ = view.draw_connections(cr);
            }
        ));
        let overlay = gtk::Overlay::new();
        overlay.set_child(Some(&imp.space));
        for layer in [
            imp.picture.upcast_ref::<gtk::Widget>(),
            imp.lines.upcast_ref(),
            imp.layer.upcast_ref(),
        ] {
            overlay.add_overlay(layer);
            overlay.set_measure_overlay(layer, false);
        }
        self.set_child(Some(&overlay));
        imp.picture.connect_pose_changed(clone!(
            #[weak(rename_to = view)]
            self,
            move || view.update_surface_positions()
        ));
        let style = adw::StyleManager::default();
        let lines = &imp.lines;
        let handler = style.connect_dark_notify(clone!(
            #[weak]
            lines,
            move |_| lines.queue_draw()
        ));
        imp.style_handler.set(Some((style.upcast(), handler)));
        imp.settings_handler.set(connect_animations(clone!(
            #[weak(rename_to = view)]
            self,
            move || {
                if !animations_enabled() {
                    view.stop();
                }
            }
        )));
        self.connect_visible_notify(|view| {
            if !view.get_visible() {
                view.stop();
            }
        });
        self.set_frame("overview.png");
    }

    pub fn picture(&self) -> &ModelPicture {
        &self.imp().picture
    }

    pub fn set_motion_enabled(&self, enabled: bool) {
        self.picture().set_motion_enabled(enabled);
        if !enabled {
            self.stop();
        }
    }

    fn set_frame(&self, name: &'static str) {
        if self.imp().last_frame.replace(name) != name {
            self.picture().set_filename(name);
        }
    }

    /// The picture that belongs to the current page.
    fn set_resting_frame(&self) {
        self.set_frame(match self.imp().view.get() {
            View::Underside => "underside.png",
            _ => "overview.png",
        });
    }

    /// Shows a page: its callouts, the selected one and the pose of the mouse.
    pub fn set_targets(&self, callouts: Vec<Callout>, target: Option<&str>, view: View) {
        let imp = self.imp();
        let same = imp.view.get() == view
            && callouts
                .iter()
                .eq(imp.callouts.borrow().iter().map(|placed| &placed.callout));
        if same {
            self.set_selected(target);
            return;
        }
        self.stop();
        imp.view.set(view);
        for old in imp.callouts.take() {
            imp.layer.remove(&old.button);
            imp.layer.remove(&old.marker);
        }
        let placed = callouts
            .into_iter()
            .map(|callout| self.add_callout(callout))
            .collect();
        imp.callouts.replace(placed);
        self.set_resting_frame();
        imp.picture.set_view(view);
        self.set_selected(target);
    }

    fn add_callout(&self, callout: Callout) -> Placed {
        let button = gtk::ToggleButton::with_label(&callout.label);
        button.add_css_class("mouse-callout");
        button.set_can_shrink(true);
        if let Some(text) = button.child().and_downcast::<gtk::Label>() {
            text.set_max_width_chars(24);
            text.set_ellipsize(pango::EllipsizeMode::End);
            text.set_single_line_mode(true);
        }
        let marker = gtk::ToggleButton::new();
        marker.add_css_class("surface-marker");
        marker.set_size_request(32, 32);
        for widget in [&button, &marker] {
            let key = callout.key.clone();
            widget.connect_clicked(clone!(
                #[weak(rename_to = view)]
                self,
                move |_| {
                    if let Some(selected) = view.imp().selected.get() {
                        selected(&key);
                    }
                }
            ));
            self.imp().layer.put(widget, 0.0, 0.0);
        }
        Placed {
            callout,
            button,
            marker,
            center: Cell::default(),
        }
    }

    pub fn set_selected(&self, target: Option<&str>) {
        let imp = self.imp();
        imp.target.replace(target.map(str::to_owned));
        for Placed {
            callout,
            button,
            marker,
            ..
        } in &*imp.callouts.borrow()
        {
            let label = &callout.label;
            let configure = format!("Configure {label}");
            if target == Some(&callout.key) {
                button.add_css_class("selected");
                button.set_tooltip_text(Some(&format!("Selected: {label}")));
                button.set_label(&format!("✓ {label}"));
                button.set_active(true);
            } else {
                button.remove_css_class("selected");
                button.set_tooltip_text(Some(&configure));
                button.set_label(label);
                button.set_active(false);
            }
            marker.set_active(target == Some(&callout.key));
            marker.set_tooltip_text(Some(&configure));
            let name = format!("{label} surface control");
            marker.update_property(&[gtk::accessible::Property::Label(&name)]);
        }
        let selected = target.is_some();
        imp.picture.set_margin_start(if selected { 40 } else { 0 });
        imp.picture.set_margin_end(if selected { 0 } else { 50 });
        self.allocate_art(self.width(), self.height());
    }

    fn allocate_art(&self, width: i32, height: i32) {
        if width <= 0 || height <= 0 {
            return;
        }
        let imp = self.imp();
        let (width, height) = (f64::from(width), f64::from(height));
        let size = (width * 0.92)
            .min(height * 0.90)
            .min(490.0)
            .floor()
            .max(200.0);
        let shift = if imp.target.borrow().is_some() {
            20.0
        } else {
            -25.0
        };
        let bounds = ArtBounds {
            x: (width - size) / 2.0 + shift,
            y: (height - size) / 2.0 + 26.0,
            size,
        };
        imp.art_bounds.set(Some(bounds));
        imp.picture.set_size_request(size as i32, size as i32);
        let anchors = match imp.view.get() {
            View::Underside => &ANCHORS.underside,
            _ => &ANCHORS.overview,
        };
        let mut placed = Vec::new();
        for Placed {
            callout,
            button,
            center,
            ..
        } in &*imp.callouts.borrow()
        {
            let Some(anchor) = anchors.get(callout.anchor) else {
                continue;
            };
            let ax = bounds.x + anchor.normalized[0] * size;
            let ay = bounds.y + anchor.normalized[1] * size;
            button.set_size_request(-1, -1);
            let natural = f64::from(button.measure(gtk::Orientation::Horizontal, -1).1);
            let bw = natural.max(72.0).min(190.0_f64.min(width * 0.42));
            button.set_size_request(bw as i32, -1);
            let (minimum, natural, ..) = button.measure(gtk::Orientation::Vertical, bw as i32);
            let bh = minimum.max(natural).max(40);
            button.set_size_request(bw as i32, bh);
            let bh = f64::from(bh);
            let bx = (ax + callout.offset.0).min(width - bw - 6.0).max(6.0);
            let by = (ay + callout.offset.1).min(height - bh - 6.0).max(6.0);
            // Keep labels distinct when several source controls are close.
            // Native markers retain their exact registered coordinates.
            let by = place([bx, by, bw, bh], &placed, height);
            placed.push([bx, by, bw, bh]);
            imp.layer.move_(button, bx, by);
            center.set((bx + bw / 2.0, by + bh / 2.0));
        }
        self.update_surface_positions();
    }

    /// Where a control is in this view, in pixels.
    fn surface_position(&self, anchor: &str) -> Option<(f64, f64)> {
        let ArtBounds { x, y, size } = self.imp().art_bounds.get()?;
        let [ax, ay] = self.picture().anchor(anchor)?;
        Some((x + ax * size, y + ay * size))
    }

    /// Labels stay parked for easy reading and clicking. Only their leaders
    /// and the actual surface targets track the camera's registered pose.
    fn update_surface_positions(&self) {
        let imp = self.imp();
        for Placed {
            callout, marker, ..
        } in &*imp.callouts.borrow()
        {
            if let Some((x, y)) = self.surface_position(callout.anchor) {
                marker.set_visible(imp.picture.anchor_visible(callout.anchor));
                imp.layer.move_(marker, x - 16.0, y - 16.0);
            }
        }
        imp.lines.queue_draw();
    }

    /// The position of a control that faces the viewer.
    fn visible_position(&self, anchor: &str) -> Option<(f64, f64)> {
        let visible = self.picture().anchor_visible(anchor);
        visible.then(|| self.surface_position(anchor)).flatten()
    }

    fn draw_connections(&self, cr: &cairo::Context) -> Result<(), cairo::Error> {
        let imp = self.imp();
        if imp.picture.turning() {
            return Ok(());
        }
        // Slightly more than a full turn makes Cairo split small circles into rounder curves.
        let circle = |x, y, radius| cr.arc(x, y, radius, 0.0, 6.284);
        let (foreground, accent) = if adw::StyleManager::default().is_dark() {
            ((0.74, 0.80, 0.84, 0.66), (0.47, 0.67, 0.87, 0.96))
        } else {
            ((0.23, 0.31, 0.36, 0.72), (0.0, 0.34, 0.70, 1.0))
        };
        for Placed {
            callout, center, ..
        } in &*imp.callouts.borrow()
        {
            let Some((ax, ay)) = self.visible_position(callout.anchor) else {
                continue;
            };
            let selected = imp.target.borrow().as_ref() == Some(&callout.key);
            let (r, g, b, a) = if selected { accent } else { foreground };
            cr.set_source_rgba(r, g, b, a);
            cr.set_line_width(if selected { 1.6 } else { 1.0 });
            cr.move_to(ax, ay);
            let (bx, by) = center.get();
            let midpoint = (ax + bx) / 2.0;
            cr.curve_to(midpoint, ay, midpoint, by, bx, by);
            cr.stroke()?;
            circle(ax, ay, if selected { 7.0 } else { 6.0 });
            cr.stroke()?;
        }
        if imp.view.get() == View::Underside {
            let indicators = [
                "channel_1_indicator",
                "channel_2_indicator",
                "channel_3_indicator",
            ];
            for (channel, anchor) in indicators.into_iter().enumerate() {
                let Some((x, y)) = self.visible_position(anchor) else {
                    continue;
                };
                cr.set_source_rgb(0.13, 0.14, 0.14);
                circle(x, y, 4.0);
                cr.fill()?;
                if imp.host_channel.get() == Some(channel) {
                    cr.set_source_rgb(0.47, 0.67, 0.87);
                    circle(x, y, 2.5);
                    cr.fill()?;
                }
            }
            // Cover the model's static green indicator when status is unknown.
            if !imp.online.get()
                && let Some((x, y)) = self.visible_position("power")
            {
                cr.set_source_rgb(0.15, 0.16, 0.16);
                circle(x, y, 5.0);
                cr.fill()?;
            }
        } else if imp.pulse_source.borrow().is_some()
            && let Some((x, y)) = self.surface_position("haptic_panel")
        {
            let elapsed = (monotonic() - imp.pulse_started.get()) / PULSE_SECONDS;
            for delay in [0.0, 0.16, 0.32] {
                let progress = (elapsed - delay) / (1.0 - delay);
                if (0.0..1.0).contains(&progress) {
                    let (r, g, b, _) = accent;
                    cr.set_source_rgba(r, g, b, (1.0 - progress) * 0.65);
                    cr.set_line_width(2.0 - progress);
                    circle(x, y, 8.0 + 65.0 * progress);
                    cr.stroke()?;
                }
            }
        }
        Ok(())
    }

    /// Lights the current Easy-Switch channel (0 to 2) and the power indicator.
    pub fn set_indicators(&self, channel: Option<usize>, online: bool) {
        self.imp().host_channel.set(channel);
        self.imp().online.set(online);
        self.imp().lines.queue_draw();
    }

    /// Whether a preview animation may run now.
    fn can_preview(&self) -> bool {
        self.is_mapped() && self.imp().view.get() != View::Underside && self.picture().animations()
    }

    /// Finite visual panel ripple; independent of physical haptic playback.
    pub fn pulse(&self) {
        if !self.can_preview() {
            return;
        }
        self.stop();
        self.imp().pulse_started.set(monotonic());
        let source = glib::timeout_add_local(
            Duration::from_millis(30),
            clone!(
                #[weak(rename_to = view)]
                self,
                #[upgrade_or]
                glib::ControlFlow::Break,
                move || view.pulse_tick()
            ),
        );
        self.imp().pulse_source.replace(Some(source));
    }

    fn pulse_tick(&self) -> glib::ControlFlow {
        let imp = self.imp();
        imp.lines.queue_draw();
        let finished = monotonic() - imp.pulse_started.get() >= PULSE_SECONDS;
        if finished || !self.is_mapped() || !animations_enabled() {
            imp.pulse_source.take();
            return glib::ControlFlow::Break;
        }
        glib::ControlFlow::Continue
    }

    /// Settles the camera, previews the real wheel, then restores its orbit pose.
    pub fn spin(&self) {
        if !self.can_preview() {
            return;
        }
        self.stop();
        let imp = self.imp();
        imp.wheel_pose.set(imp.picture.hold_camera());
        imp.wheel_started.set(monotonic());
        let source = glib::timeout_add_local(
            Duration::from_millis(28),
            clone!(
                #[weak(rename_to = view)]
                self,
                #[upgrade_or]
                glib::ControlFlow::Break,
                move || view.wheel_tick()
            ),
        );
        imp.wheel_source.replace(Some(source));
    }

    fn wheel_tick(&self) -> glib::ControlFlow {
        let imp = self.imp();
        let (elapsed, pose) = (monotonic() - imp.wheel_started.get(), imp.wheel_pose.get());
        let returning = WHEEL_SETTLE + WHEEL_TURN;
        if elapsed >= returning + WHEEL_SETTLE || !self.is_mapped() || !animations_enabled() {
            imp.wheel_source.take();
            self.set_resting_frame();
            imp.picture.set_camera_pose(pose);
            imp.picture.release_camera();
            return glib::ControlFlow::Break;
        }
        if elapsed < WHEEL_SETTLE {
            let eased = smoothstep(elapsed / WHEEL_SETTLE);
            imp.picture.set_camera_pose(pose * (1.0 - eased));
        } else if elapsed < returning {
            imp.picture.set_camera_pose(0.0);
            let frames = &*WHEEL_TIMELINE;
            let index = (elapsed - WHEEL_SETTLE) / WHEEL_TURN * frames.len() as f64;
            if let Some(frame) = frames.get(index as usize).or(frames.last()) {
                self.set_frame(frame);
            }
        } else {
            self.set_frame("overview.png");
            let eased = smoothstep((elapsed - returning) / WHEEL_SETTLE);
            imp.picture.set_camera_pose(pose * eased);
        }
        glib::ControlFlow::Continue
    }

    /// Ends a preview and shows the live model again.
    pub fn stop(&self) {
        let imp = self.imp();
        if let Some(source) = imp.pulse_source.take() {
            source.remove();
            imp.lines.queue_draw();
        }
        if let Some(source) = imp.wheel_source.take() {
            source.remove();
        }
        self.set_resting_frame();
        imp.picture.release_camera();
    }

    /// Stops all activity and releases the GL objects now instead of with the widget.
    pub fn dispose_art(&self) {
        self.stop();
        self.picture().dispose_art();
        disconnect(&self.imp().style_handler);
        disconnect(&self.imp().settings_handler);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Runs a test on the GTK thread. These tests open windows, so they are ignored unless
    /// `scripts/test-gui.sh` provides a display; Broadway covers all but the 3D view.
    pub(crate) fn gui(test: impl FnOnce() + Send + std::panic::UnwindSafe + 'static) {
        gtk::test_synced(move || {
            adw::init().unwrap();
            gtk::Settings::default()
                .unwrap()
                .set_gtk_enable_animations(true);
            test();
        });
    }

    /// Reports a skipped 3D test, or fails it where the display offers the OpenGL that
    /// `ModelRenderer` asks for: there the renderer itself is broken.
    #[track_caller]
    pub(crate) fn assert_no_opengl(failure: &str) {
        let display = gdk::Display::default().unwrap();
        let context = display.create_gl_context().and_then(|context| {
            context.set_allowed_apis(gdk::GLAPI::GL);
            context.set_required_version(3, 3);
            context.realize()
        });
        assert!(context.is_err(), "The 3D view failed: {failure}");
        eprintln!("Skipped: {failure}");
    }

    #[track_caller]
    pub(crate) fn pump(condition: impl Fn() -> bool) {
        let context = glib::MainContext::default();
        let deadline = monotonic() + 20.0;
        while !condition() {
            assert!(monotonic() < deadline, "The condition timed out");
            if !context.iteration(false) {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
    }

    fn set_animations(enabled: bool) {
        gtk::Settings::default()
            .unwrap()
            .set_gtk_enable_animations(enabled);
    }

    fn callout(anchor: &'static str) -> Callout {
        Callout {
            key: anchor.to_owned(),
            label: "Configure".to_owned(),
            anchor,
            offset: (20.0, -20.0),
        }
    }

    /// The 3D view has either taken over or failed.
    fn settled(picture: &ModelPicture) -> bool {
        let imp = picture.imp();
        let presented = picture.ready() && imp.ready_source.borrow().is_none();
        picture.is_mapped() && (presented || imp.renderer.failure().is_some())
    }

    fn window(child: &impl IsA<gtk::Widget>, width: i32, height: i32) -> gtk::Window {
        let window = gtk::Window::builder()
            .default_width(width)
            .default_height(height)
            .child(child)
            .build();
        window.present();
        window
    }

    fn mouse_view() -> (MouseView, gtk::Window) {
        let view = MouseView::new(|_| {});
        view.set_targets(vec![callout("main_wheel")], None, View::Overview);
        let window = window(&view, 500, 420);
        pump(|| settled(view.picture()) && view.imp().art_bounds.get().is_some());
        (view, window)
    }

    fn home_picture() -> (ModelPicture, gtk::Window) {
        let picture = ModelPicture::new(true);
        picture.set_filename("overview.png");
        let window = window(&picture, 360, 360);
        pump(|| settled(&picture));
        (picture, window)
    }

    /// Whether a settled picture shows the 3D view; `false` only on a display without OpenGL.
    #[track_caller]
    fn live(picture: &ModelPicture) -> bool {
        if !picture.ready() {
            assert_no_opengl(&picture.imp().renderer.failure().unwrap());
        }
        picture.ready()
    }

    fn ticking(picture: &ModelPicture) -> bool {
        picture.imp().tick_id.borrow().is_some()
    }

    fn pose(picture: &ModelPicture) -> [f64; 4] {
        picture.imp().motion.borrow().orientation
    }

    fn close(a: &[f64], b: &[f64]) -> bool {
        a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-6)
    }

    /// Steps the frame callback itself: a compositor sends a hidden window about one frame per second.
    #[track_caller]
    fn play(picture: &ModelPicture, condition: impl Fn() -> bool) {
        let mut now = monotonic().max(picture.imp().next_frame.get());
        for _ in 0..600 {
            if condition() {
                return;
            }
            // The handle leaves with the last frame, but GTK still holds the callback.
            let id = picture.imp().tick_id.take();
            assert!(
                id.is_some(),
                "The mouse stopped before the condition was met"
            );
            picture.imp().tick_id.replace(id);
            let _ = picture.tick(now);
            now += 1.0 / 60.0;
        }
        panic!("The condition timed out");
    }

    #[test]
    fn a_drag_releases_with_its_recent_speed_only_when_it_is_still_moving() {
        let samples = [
            [0.0, 0.0, 0.0],
            [1.00, 0.0, 0.0],
            [1.02, 10.0, -5.0],
            [1.04, 20.0, -10.0],
        ];
        let [yaw, pitch] = release_rate(&samples, 1.05).unwrap();
        assert!((yaw - 4.0).abs() < 1e-9 && (pitch + 2.0).abs() < 1e-9);
        assert_eq!(release_rate(&samples, 1.12), None); // Held before the release.
        assert_eq!(release_rate(&samples[3..], 1.05), None);
        assert_eq!(
            release_rate(&[[1.0, 0.0, 0.0], [1.005, 9.0, 0.0]], 1.01),
            None
        );
        assert_eq!(release_rate(&[], 1.0), None);
    }

    #[test]
    fn labels_move_apart_and_stay_inside_the_view() {
        let label = [10.0, 100.0, 80.0, 40.0];
        assert_eq!(place(label, &[], 420.0), 100.0);
        assert_eq!(place(label, &[label], 420.0), 146.0);
        assert_eq!(
            place(label, &[label, [10.0, 146.0, 80.0, 40.0]], 420.0),
            54.0
        );
        assert_eq!(place(label, &[[200.0, 100.0, 80.0, 40.0]], 420.0), 100.0);
        // Without any free place the label stays where it was.
        assert_eq!(place(label, &[[0.0, 0.0, 500.0, 420.0]], 420.0), 100.0);
        assert_eq!(place([10.0, 370.0, 80.0, 40.0], &[], 420.0), 370.0);
    }

    #[test]
    fn every_button_and_wheel_frame_is_registered() {
        for button in &BUTTONS {
            assert!(ANCHORS.overview.contains_key(button.anchor));
            assert!(ORBIT.views.overview[0].anchors.contains_key(button.anchor));
        }
        for channel in 1..=3 {
            let name = format!("channel_{channel}_indicator");
            assert!(ANCHORS.underside.contains_key(&name));
        }
    }

    #[test]
    #[ignore = "needs a display"]
    fn page_turns_reach_side_and_underside_then_park() {
        gui(|| {
            let (view, window) = mouse_view();
            let picture = view.picture();
            if live(picture) {
                assert!(!picture.turning() && !ticking(picture));
                for (page, anchor) in [
                    (View::Haptic, "haptic_panel"),
                    (View::Underside, "easy_switch"),
                    (View::Overview, "main_wheel"),
                ] {
                    let before = pose(picture);
                    view.set_targets(vec![callout(anchor)], None, page);
                    let marker = view.imp().callouts.borrow()[0].marker.clone();
                    assert_eq!(pose(picture), before); // No image swap at page entry.
                    assert!(picture.turning() && ticking(picture) && !marker.get_visible());
                    play(picture, || pose(picture) != before);
                    assert!(picture.turning() && !close(&pose(picture), &page.orientation()));
                    play(picture, || !ticking(picture));
                    assert!(close(&pose(picture), &page.orientation()));
                    assert!(!picture.turning() && marker.get_visible());
                }
            }
            window.destroy();
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn pause_reduced_motion_and_hiding_stop_the_frame_clock() {
        gui(|| {
            let (view, window) = mouse_view();
            let picture = view.picture();
            if live(picture) {
                picture.set_view(View::Haptic);
                let before = pose(picture);
                play(picture, || pose(picture) != before);
                view.set_motion_enabled(false);
                let paused = pose(picture);
                assert!(!ticking(picture) && picture.turning());
                view.spin();
                view.pulse();
                assert!(view.imp().wheel_source.borrow().is_none());
                assert!(view.imp().pulse_source.borrow().is_none());
                view.set_motion_enabled(true);
                assert!(pose(picture) == paused && ticking(picture));
                play(picture, || !picture.turning());
                assert!(close(&pose(picture), &View::Haptic.orientation()));
                picture.set_view(View::Underside);
                assert!(ticking(picture));
                set_animations(false);
                assert!(!ticking(picture) && !picture.turning());
                assert!(close(&pose(picture), &View::Underside.orientation()));
                set_animations(true);
                assert!(!ticking(picture)); // An idle page never starts a background orbit.
                picture.set_view(View::Overview);
                assert!(ticking(picture));
                view.set_visible(false);
                pump(|| !view.is_mapped());
                assert!(!ticking(picture));
                let hidden = pose(picture);
                view.set_visible(true);
                assert_eq!(pose(picture), hidden);
                play(picture, || !picture.turning());
                assert!(close(&pose(picture), &View::Overview.orientation()));
            }
            window.destroy();
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn projected_targets_follow_the_live_page_pose() {
        gui(|| {
            let (view, window) = mouse_view();
            view.set_motion_enabled(false);
            for (page, names) in [
                (
                    View::Overview,
                    &["main_wheel", "back_button", "haptic_panel"][..],
                ),
                (View::Haptic, &["haptic_panel"]),
                (
                    View::Underside,
                    &["easy_switch", "power", "channel_1_indicator"],
                ),
            ] {
                view.set_targets(names.iter().map(|name| callout(name)).collect(), None, page);
                let ArtBounds { x, y, size } = view.imp().art_bounds.get().unwrap();
                for placed in &*view.imp().callouts.borrow() {
                    let [ax, ay] = view.picture().anchor(placed.callout.anchor).unwrap();
                    assert!(0.0 < ax && ax < 1.0 && 0.0 < ay && ay < 1.0);
                    let shown = view.surface_position(placed.callout.anchor).unwrap();
                    assert_eq!(shown, (x + ax * size, y + ay * size));
                    assert!(placed.marker.get_visible());
                }
            }
            window.destroy();
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn failure_restores_the_registered_baked_targets_and_bounds_the_cache() {
        gui(|| {
            let (view, window) = mouse_view();
            let picture = view.picture();
            let (renderer, fallback) = (&picture.imp().renderer, &picture.imp().fallback);
            picture.set_view(View::Haptic);
            renderer
                .imp()
                .fail("Simulated display context failure".to_owned());
            assert!(!picture.ready() && !renderer.get_visible() && fallback.opacity() == 1.0);
            assert!(!ticking(picture) && !picture.turning());
            for (page, name, frames) in [
                (View::Overview, "main_wheel", &ORBIT.views.overview),
                (View::Underside, "easy_switch", &ORBIT.views.underside),
            ] {
                view.set_targets(vec![callout(name)], None, page);
                assert!(!picture.turning() && !ticking(picture));
                for frame in frames {
                    picture.set_camera_pose(frame.pose);
                    let ArtBounds { x, y, size } = view.imp().art_bounds.get().unwrap();
                    let [ax, ay] = frame.anchors[name];
                    let (sx, sy) = view.surface_position(name).unwrap();
                    assert!(close(&[sx, sy], &[x + ax * size, y + ay * size]));
                }
                assert!(view.imp().callouts.borrow()[0].marker.get_visible());
            }
            let bytes = TEXTURES.with_borrow(|cache| cached_bytes(cache));
            assert!(0 < bytes && bytes <= TEXTURE_BUDGET);
            window.destroy();
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn wheel_preview_restores_the_live_model_and_cancels_when_hidden() {
        gui(|| {
            let (view, window) = mouse_view();
            let picture = view.picture();
            let (renderer, fallback) = (&picture.imp().renderer, &picture.imp().fallback);
            let original = pose(picture);
            let spinning = || view.imp().wheel_source.borrow().is_some();
            let replaced = || fallback.imp().override_.get();
            view.spin();
            assert!(!ticking(picture) && spinning() && picture.imp().camera_hold.get());
            assert!(renderer.opacity() == 0.0 && fallback.opacity() == 1.0);
            pump(replaced);
            pump(|| !spinning());
            assert!(!picture.imp().camera_hold.get() && !replaced());
            assert_eq!(renderer.opacity(), 1.0);
            assert_eq!(fallback.opacity(), if picture.ready() { 0.0 } else { 1.0 });
            assert!(pose(picture) == original && !ticking(picture));
            view.pulse();
            assert!(view.imp().pulse_source.borrow().is_some());
            pump(|| view.imp().pulse_source.borrow().is_none());
            view.spin();
            view.set_visible(false);
            pump(|| !view.is_mapped());
            assert!(!spinning() && !ticking(picture));
            assert!(!picture.imp().camera_hold.get() && !replaced());
            window.destroy();
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn callouts_select_their_target_and_describe_it() {
        gui(|| {
            let clicked = Rc::new(RefCell::new(Vec::new()));
            let view = MouseView::new(clone!(
                #[strong]
                clicked,
                move |key| clicked.borrow_mut().push(key.to_owned())
            ));
            let window = window(&view, 700, 600);
            pump(|| settled(view.picture()) && view.imp().art_bounds.get().is_some());
            let all = BUTTONS.iter().map(|button| Callout {
                key: format!("button:{}", button.cid),
                label: button.title.to_owned(),
                anchor: button.anchor,
                offset: button.offset,
            });
            view.set_targets(all.collect(), Some("button:83"), View::Overview);
            {
                let callouts = view.imp().callouts.borrow();
                let text = |widget: &gtk::ToggleButton| widget.tooltip_text().unwrap();
                let (other, back) = (&callouts[0], &callouts[1]);
                assert_eq!(back.button.label().unwrap(), "✓ Back");
                assert_eq!(text(&back.button), "Selected: Back");
                assert_eq!(text(&back.marker), "Configure Back");
                assert!(back.button.is_active() && back.marker.is_active());
                assert_eq!(text(&other.button), "Configure Middle button");
                assert!(!other.button.is_active() && !other.button.has_css_class("selected"));
                back.button.emit_clicked();
                other.marker.emit_clicked();
            }
            assert_eq!(*clicked.borrow(), ["button:83", "button:82"]);
            let first = view.imp().callouts.borrow()[0].button.clone();
            view.set_selected(None);
            let same = view
                .imp()
                .callouts
                .borrow()
                .iter()
                .map(|p| p.callout.clone())
                .collect();
            view.set_targets(same, Some("button:82"), View::Overview);
            assert!(view.imp().callouts.borrow()[0].button == first); // Kept, not rebuilt.
            assert_eq!(first.label().unwrap(), "✓ Middle button");
            window.destroy();
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn home_drag_zoom_keyboard_and_reset() {
        gui(|| {
            let (picture, window) = home_picture();
            if live(&picture) {
                let cursor = || picture.cursor().unwrap().name().unwrap();
                let zoom = || picture.imp().motion.borrow().zoom;
                let handled = |propagation| propagation == glib::Propagation::Stop;
                let plain = gdk::ModifierType::empty();
                let home = View::Overview.orientation();
                assert!(picture.drag_begin());
                assert!(
                    gtk::prelude::GtkWindowExt::focus(&window).as_ref()
                        == Some(picture.upcast_ref())
                );
                assert_eq!(cursor(), "grabbing");
                picture.drag_update(230.0, -290.0);
                let dragged = pose(&picture);
                assert_ne!(dragged, home);
                picture.drag_update(230.0, -290.0);
                assert_eq!(pose(&picture), dragged); // Gesture offsets are cumulative.
                picture.drag_end();
                // An instant release does not coast.
                assert!(!picture.imp().motion.borrow().moving() && cursor() == "grab");
                let wheel = gdk::ScrollUnit::Wheel;
                assert!(handled(picture.scroll(wheel, -1000.0)) && zoom() == 1.6);
                assert!(handled(picture.scroll(wheel, 1000.0)) && zoom() == 0.7);
                let arrows = [
                    gdk::Key::Left,
                    gdk::Key::Right,
                    gdk::Key::Up,
                    gdk::Key::Down,
                ];
                for key in arrows {
                    let before = pose(&picture);
                    assert!(handled(picture.key_pressed(key, plain)));
                    assert_ne!(pose(&picture), before);
                }
                let before = pose(&picture);
                for modifier in [
                    gdk::ModifierType::CONTROL_MASK,
                    gdk::ModifierType::ALT_MASK,
                    gdk::ModifierType::SUPER_MASK,
                ] {
                    assert!(!handled(picture.key_pressed(gdk::Key::Left, modifier)));
                }
                assert_eq!(pose(&picture), before);
                assert!(!handled(picture.key_pressed(gdk::Key::a, plain)));
                set_animations(false);
                assert!(handled(picture.key_pressed(gdk::Key::Home, plain)));
                assert!(close(&pose(&picture), &home) && zoom() == 1.0);
                assert!(!picture.turning() && !ticking(&picture));
                assert!(handled(picture.key_pressed(gdk::Key::plus, plain)));
                assert!((zoom() - 0.1_f64.exp()).abs() < 1e-9);
                picture.imp().motion.borrow_mut().zoom = 1.0;
                picture.scroll(gdk::ScrollUnit::Surface, -40.0);
                assert!((zoom() - 0.1_f64.exp()).abs() < 1e-9);
                // Reduced motion still permits direct, user-driven orbiting.
                assert!(picture.drag_begin());
                picture.drag_update(-120.0, 160.0);
                assert!(!close(&pose(&picture), &home));
                picture.set_visible(false);
                assert!(!picture.imp().motion.borrow().dragging() && cursor() == "grab");
                assert!(!ticking(&picture));
            }
            window.destroy();
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn home_presents_leans_coasts_and_pause_freezes_the_visible_pose() {
        gui(|| {
            let (picture, window) = home_picture();
            if live(&picture) {
                let lean = || picture.imp().showcase.borrow().offset();
                let idle = [1.0, 0.0, 0.0, 0.0];
                assert!(ticking(&picture) && lean() != idle); // The card turns into place.
                // The sway follows the focus of the window.
                picture.imp().showcase.borrow_mut().sway = !window.is_active();
                window.notify("is-active");
                assert_eq!(picture.imp().showcase.borrow().sway, window.is_active());
                // Without it the presentation parks.
                picture.imp().showcase.borrow_mut().sway = false;
                play(&picture, || !ticking(&picture));
                assert!(close(&lean(), &idle));
                assert!(picture.drag_begin());
                for offset in [0.0, 30.0, 60.0] {
                    picture.drag_update(offset, 0.0);
                    std::thread::sleep(Duration::from_millis(15));
                }
                picture.drag_end();
                let spin = picture.imp().motion.borrow().spin();
                assert!(spin.unwrap()[0] > 0.0 && ticking(&picture));
                play(&picture, || picture.imp().motion.borrow().spin().is_none());
                // Zoom never folds the pointer lean into the pose.
                let before = pose(&picture);
                picture.hover(Some((0.0, picture.height().into())));
                play(&picture, || lean() != idle);
                picture.scroll(gdk::ScrollUnit::Wheel, -1.0);
                assert!(pose(&picture) == before && picture.imp().showcase.borrow().idle == 0.0);
                let shown = picture.imp().renderer.orientation();
                picture.set_motion_enabled(false);
                assert!(!ticking(&picture) && !picture.imp().showcase.borrow().active());
                // Pausing never snaps the model.
                assert!(close(&picture.imp().renderer.orientation(), &shown));
                picture.hover(Some((0.0, 0.0)));
                assert!(!picture.imp().showcase.borrow().active() && !ticking(&picture));
                picture.set_motion_enabled(true);
                picture.hover(Some((0.0, 0.0)));
                assert!(ticking(&picture));
                set_animations(false);
                assert!(!ticking(&picture) && !picture.imp().showcase.borrow().sway);
            }
            window.destroy();
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn tab_reaches_the_interactive_picture_only_and_leaves_it() {
        gui(|| {
            for interactive in [true, false] {
                let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
                let picture = ModelPicture::new(interactive);
                picture.set_size_request(200, 200);
                let (before, after) = (gtk::Button::new(), gtk::Button::new());
                row.append(&before);
                row.append(&picture);
                row.append(&after);
                let window = window(&row, 400, 300);
                // Tab follows the places of the widgets.
                pump(|| after.width() > 0);
                before.grab_focus();
                for (direction, end) in [
                    (gtk::DirectionType::TabForward, &after),
                    (gtk::DirectionType::TabBackward, &before),
                ] {
                    if interactive {
                        window.child_focus(direction);
                        assert!(picture.is_focus(), "{direction:?}");
                    }
                    window.child_focus(direction);
                    assert!(end.is_focus(), "{direction:?}");
                }
                // A widget with the role "generic" cannot carry the label with the keys.
                assert_eq!(picture.accessible_role(), gtk::AccessibleRole::Group);
                let fallback = &picture.imp().fallback;
                assert_eq!(fallback.accessible_role(), gtk::AccessibleRole::Img);
                window.destroy();
            }
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_picture_put_back_shows_the_illustration_until_the_model_is_loaded() {
        gui(|| {
            let (picture, window) = home_picture();
            let fallback = &picture.imp().fallback;
            let live_before = live(&picture);
            if !live_before {
                fallback.set_opacity(0.0); // As behind a live model.
            }
            assert_eq!(fallback.opacity(), 0.0);
            window.set_child(gtk::Widget::NONE);
            assert!(!picture.ready() && fallback.opacity() == 1.0);
            window.set_child(Some(&picture));
            if live_before {
                assert!(!picture.ready() && fallback.opacity() == 1.0);
                pump(|| settled(&picture));
                assert!(live(&picture) && fallback.opacity() == 0.0);
            }
            window.destroy();
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn home_failure_preserves_the_image_and_releases_input() {
        gui(|| {
            let (picture, window) = home_picture();
            let imp = picture.imp();
            imp.renderer
                .imp()
                .fail("Simulated missing OpenGL support".to_owned());
            assert!(!picture.ready() && imp.fallback.opacity() == 1.0);
            assert!(imp.fallback.imp().texture.borrow().is_some() && !imp.renderer.get_visible());
            let ignored = glib::Propagation::Proceed;
            assert_eq!(picture.scroll(gdk::ScrollUnit::Wheel, -1.0), ignored);
            let state = gdk::ModifierType::empty();
            assert_eq!(picture.key_pressed(gdk::Key::Left, state), ignored);
            assert!(!picture.drag_begin() && !imp.motion.borrow().dragging());
            assert!(!ticking(&picture));
            assert!(picture.tooltip_text().unwrap().contains("unavailable"));
            window.destroy();
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn pictures_and_views_are_freed_with_their_window() {
        gui(|| {
            let (view, first) = mouse_view();
            let (picture, second) = home_picture();
            picture.dispose_art(); // Explicit disposal is optional.
            assert!(!ticking(&picture));
            set_animations(false);
            set_animations(true);
            assert!(!ticking(&picture));
            let renderer = view.picture().imp().renderer.downgrade();
            let (weak_view, weak_picture) = (view.downgrade(), picture.downgrade());
            drop((view, picture));
            first.destroy();
            second.destroy();
            drop((first, second));
            pump(|| weak_view.upgrade().is_none() && weak_picture.upgrade().is_none());
            assert!(renderer.upgrade().is_none());
        });
    }
}
