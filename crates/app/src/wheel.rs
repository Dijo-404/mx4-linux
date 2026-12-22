//! Interactive scroll-wheel illustration; no device access or idle render loop.

use std::{
    cell::{Cell, RefCell},
    f64::consts::TAU,
};

use adw::{prelude::*, subclass::prelude::*};
use gtk::{
    cairo,
    glib::{self, clone},
};
use mx4_core::motion::WheelMotion;

use crate::mouse_view::{
    Connection, animations_enabled, connect_animations, disconnect, monotonic,
};

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct WheelPreview {
        pub motion: RefCell<WheelMotion>,
        pub free_spin: Cell<bool>,
        pub tick_id: RefCell<Option<gtk::TickCallbackId>>,
        pub canvas: gtk::DrawingArea,
        pub detail: gtk::Label,
        pub try_button: gtk::Button,
        pub settings_handler: Connection,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for WheelPreview {
        const NAME: &'static str = "Mx4WheelPreview";
        type Type = super::WheelPreview;
        type ParentType = gtk::Box;
    }

    impl ObjectImpl for WheelPreview {
        fn constructed(&self) {
            self.parent_constructed();
            self.obj().build();
        }

        fn dispose(&self) {
            disconnect(&self.settings_handler);
        }
    }

    impl WidgetImpl for WheelPreview {
        fn unmap(&self) {
            self.obj().stop();
            self.parent_unmap();
        }
    }

    impl BoxImpl for WheelPreview {}
}

glib::wrapper! {
    pub struct WheelPreview(ObjectSubclass<imp::WheelPreview>)
        @extends gtk::Box, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::Orientable;
}

impl Default for WheelPreview {
    fn default() -> Self {
        glib::Object::new()
    }
}

impl WheelPreview {
    fn build(&self) {
        let imp = self.imp();
        self.set_spacing(20);
        self.add_css_class("card");
        self.set_margin_bottom(4);
        imp.canvas.set_content_width(128);
        imp.canvas.set_content_height(156);
        imp.canvas.set_accessible_role(gtk::AccessibleRole::Img);
        let label = "Interactive scroll wheel preview";
        imp.canvas
            .update_property(&[gtk::accessible::Property::Label(label)]);
        imp.canvas.set_draw_func(clone!(
            #[weak(rename_to = preview)]
            self,
            move |_, cr, width, height| {
                // Cairo keeps a failed context failed; there is nothing to do about one frame.
                let _ = preview.draw(cr, width.into(), height.into());
            }
        ));
        let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
        scroll.connect_scroll(clone!(
            #[weak(rename_to = preview)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, _, dy| {
                preview.spin(dy);
                if animations_enabled() {
                    glib::Propagation::Stop
                } else {
                    glib::Propagation::Proceed
                }
            }
        ));
        imp.canvas.add_controller(scroll);
        self.append(&imp.canvas);

        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .valign(gtk::Align::Center)
            .hexpand(true)
            .margin_top(16)
            .margin_bottom(16)
            .margin_end(16)
            .build();
        let title = gtk::Label::new(Some("Make every scroll feel right"));
        for (label, class) in [(&title, "title-3"), (&imp.detail, "dim-label")] {
            label.set_xalign(0.0);
            label.set_wrap(true);
            label.add_css_class(class);
            content.append(label);
        }
        imp.try_button.set_label("Try the wheel");
        imp.try_button.set_halign(gtk::Align::Start);
        let hint = "Animate a preview without changing mouse settings";
        imp.try_button.set_tooltip_text(Some(hint));
        imp.try_button.add_css_class("pill");
        imp.try_button.connect_clicked(clone!(
            #[weak(rename_to = preview)]
            self,
            move |_| preview.spin(2.0)
        ));
        content.append(&imp.try_button);
        self.append(&content);

        self.configure(false);
        imp.settings_handler.set(connect_animations(clone!(
            #[weak(rename_to = preview)]
            self,
            move || preview.animations_changed()
        )));
        self.animations_changed();
    }

    /// Describes and imitates the wheel mode of the mouse.
    pub fn configure(&self, free_spin: bool) {
        self.imp().free_spin.set(free_spin);
        self.imp().detail.set_text(if free_spin {
            "Free spin · coast through long pages."
        } else {
            "Ratchet · precise steps, one line at a time."
        });
    }

    fn animations_changed(&self) {
        self.imp().try_button.set_sensitive(animations_enabled());
        if !animations_enabled() {
            self.stop();
        }
    }

    pub fn spin(&self, amount: f64) {
        if !animations_enabled() {
            return;
        }
        let imp = self.imp();
        imp.motion
            .borrow_mut()
            .advance(monotonic(), imp.free_spin.get());
        imp.motion.borrow_mut().impulse(amount);
        if imp.tick_id.borrow().is_none() {
            let id = imp.canvas.add_tick_callback(clone!(
                #[weak(rename_to = preview)]
                self,
                #[upgrade_or]
                glib::ControlFlow::Break,
                move |_, _| preview.tick()
            ));
            imp.tick_id.replace(Some(id));
        }
    }

    fn tick(&self) -> glib::ControlFlow {
        let imp = self.imp();
        let active = imp
            .motion
            .borrow_mut()
            .advance(monotonic(), imp.free_spin.get());
        imp.canvas.queue_draw();
        if active {
            return glib::ControlFlow::Continue;
        }
        imp.tick_id.take();
        glib::ControlFlow::Break
    }

    pub fn stop(&self) {
        if let Some(id) = self.imp().tick_id.take() {
            id.remove();
        }
        self.imp().motion.borrow_mut().stop();
    }

    fn draw(&self, cr: &cairo::Context, width: f64, height: f64) -> Result<(), cairo::Error> {
        let color = self.color();
        let (red, green, blue) = (
            color.red().into(),
            color.green().into(),
            color.blue().into(),
        );
        // Shading and projected grooves suggest depth without a 3D renderer.
        cr.set_source_rgba(red, green, blue, 0.07);
        cr.arc(width / 2.0, height / 2.0, 48.0, 0.0, TAU);
        cr.fill()?;
        cr.save()?;
        cr.translate(width / 2.0, height / 2.0);
        cr.scale(0.56, 1.0);
        cr.arc(0.0, 0.0, 44.0, 0.0, TAU);
        cr.set_source_rgb(0.12, 0.14, 0.18);
        cr.fill_preserve()?;
        cr.set_source_rgba(red, green, blue, 0.25);
        cr.set_line_width(2.0);
        cr.stroke_preserve()?;
        cr.clip();
        for groove in 0..18 {
            let angle = f64::from(groove) * TAU / 18.0 + self.imp().motion.borrow().position;
            let depth = angle.cos();
            if depth < 0.0 {
                continue;
            }
            let y = angle.sin() * 42.0;
            cr.move_to(-34.0, y);
            cr.line_to(34.0, y);
            cr.set_source_rgba(0.74, 0.79, 0.88, 0.25 + 0.65 * depth);
            cr.stroke()?;
        }
        cr.restore()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mouse_view::tests::{gui, pump};

    #[test]
    #[ignore = "needs a display"]
    fn the_wheel_coasts_to_a_stop_and_respects_reduced_motion() {
        gui(|| {
            let preview = WheelPreview::default();
            let window = gtk::Window::builder().child(&preview).build();
            window.present();
            pump(|| preview.is_mapped());
            let ticking = || preview.imp().tick_id.borrow().is_some();
            let position = || preview.imp().motion.borrow().position;
            preview.imp().try_button.emit_clicked();
            assert!(ticking());
            pump(|| !ticking());
            assert!(position() > 1.0);
            preview.configure(true);
            assert!(preview.imp().detail.text().starts_with("Free spin"));
            preview.spin(1.0);
            let settings = gtk::Settings::default().unwrap();
            settings.set_gtk_enable_animations(false);
            assert!(!ticking() && !preview.imp().try_button.is_sensitive());
            preview.spin(1.0);
            assert!(!ticking());
            settings.set_gtk_enable_animations(true);
            assert!(preview.imp().try_button.is_sensitive());
            preview.spin(1.0);
            window.destroy();
            assert!(!ticking());
        });
    }
}
