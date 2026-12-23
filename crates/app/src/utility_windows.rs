use std::cell::RefCell;
use std::ops::ControlFlow;
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use anyhow::{Context, Result, bail};
use gtk::{gdk, glib};
use mx4_core::config::LocalStep;
use mx4_core::utilities::{Stopwatch, TapTempo};

use crate::mouse_view::animations_enabled;
use crate::timer::{self, Timer};
use crate::widgets::set_css_class;

pub struct UtilityWindows {
    parent: glib::WeakRef<gtk::Window>,
    stopwatch: RefCell<Option<Rc<StopwatchWindow>>>,
    tempo: RefCell<Option<adw::Window>>,
}

impl UtilityWindows {
    pub fn new(parent: &gtk::Window) -> Self {
        Self {
            parent: parent.downgrade(),
            stopwatch: RefCell::default(),
            tempo: RefCell::default(),
        }
    }

    pub fn show(&self, step: &LocalStep) -> Result<()> {
        match step {
            LocalStep::Bell => gdk::Display::default()
                .context("A graphical display is required to request the system bell.")?
                .beep(),
            LocalStep::Stopwatch => present(&self.stopwatch().parts.window),
            LocalStep::TapTempo => present(&self.tempo()),
            LocalStep::SwitchProfile { .. } | LocalStep::AdaptToApp { .. } => {
                bail!("Unsupported native utility.")
            }
        }
        Ok(())
    }

    fn stopwatch(&self) -> Rc<StopwatchWindow> {
        let known = self.stopwatch.borrow().clone();
        known.unwrap_or_else(|| {
            let window = StopwatchWindow::new(self.parent.upgrade().as_ref());
            self.stopwatch.replace(Some(window.clone()));
            window
        })
    }

    fn tempo(&self) -> adw::Window {
        let known = self.tempo.borrow().clone();
        known.unwrap_or_else(|| {
            let window = tempo_window(self.parent.upgrade().as_ref());
            self.tempo.replace(Some(window.clone()));
            window
        })
    }

    pub fn close(&self) {
        if let Some(stopwatch) = self.stopwatch.take() {
            stopwatch.pause();
            stopwatch.parts.window.destroy();
        }
        if let Some(window) = self.tempo.take() {
            window.destroy();
        }
    }
}

fn present(window: &adw::Window) {
    set_css_class(window, "reduced-motion", !animations_enabled());
    window.present();
}

struct Parts {
    window: adw::Window,
    label: gtk::Label,
    primary: gtk::Button,
    reset: gtk::Button,
}

impl Parts {
    fn new(
        parent: Option<&gtk::Window>,
        title: &str,
        text: &str,
        description: &str,
        primary: &str,
    ) -> Self {
        let label = gtk::Label::builder()
            .label(text)
            .css_classes(["title-1"])
            .build();
        let description = gtk::Label::builder()
            .label(description)
            .wrap(true)
            .justify(gtk::Justification::Center)
            .css_classes(["dim-label"])
            .build();
        let primary = gtk::Button::with_label(primary);
        primary.add_css_class("suggested-action");
        let reset = gtk::Button::with_label("Reset");
        reset.add_css_class("mx4-secondary");
        let buttons = gtk::Box::builder()
            .spacing(12)
            .halign(gtk::Align::Center)
            .build();
        buttons.append(&primary);
        buttons.append(&reset);
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(18)
            .margin_start(24)
            .margin_end(24)
            .margin_top(24)
            .margin_bottom(24)
            .build();
        content.append(&label);
        content.append(&description);
        content.append(&buttons);
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.append(&adw::HeaderBar::new());
        root.append(&content);
        let window = adw::Window::builder()
            .title(title)
            .default_width(340)
            .default_height(240)
            .hide_on_close(true)
            .content(&root)
            .build();
        window.add_css_class("mx4-shell");
        let style = adw::StyleManager::default();
        set_css_class(&window, "mx4-light", !style.is_dark());
        style.connect_closure(
            "notify::dark",
            false,
            glib::closure_local!(
                #[watch]
                window,
                move |style: adw::StyleManager, _: glib::ParamSpec| {
                    set_css_class(window, "mx4-light", !style.is_dark());
                }
            ),
        );
        window.set_transient_for(parent);
        window.set_application(parent.and_then(GtkWindowExt::application).as_ref());
        Self {
            window,
            label,
            primary,
            reset,
        }
    }
}

struct StopwatchWindow {
    parts: Parts,
    clock: RefCell<Stopwatch>,
    timer: Timer,
}

impl StopwatchWindow {
    fn new(parent: Option<&gtk::Window>) -> Rc<Self> {
        let parts = Parts::new(
            parent,
            "Stopwatch",
            "00:00.0",
            "Pauses when you close this window.",
            "Start",
        );
        let this = Rc::new(Self {
            parts,
            clock: RefCell::default(),
            timer: Timer::default(),
        });
        this.parts.primary.connect_clicked(glib::clone!(
            #[weak]
            this,
            move |_| this.toggle()
        ));
        this.parts.reset.connect_clicked(glib::clone!(
            #[weak]
            this,
            move |_| {
                this.clock.borrow_mut().reset(timer::now());
                this.update();
            }
        ));
        this.parts.window.connect_visible_notify(glib::clone!(
            #[weak]
            this,
            move |window| {
                if !window.get_visible() {
                    this.pause();
                }
            }
        ));
        this
    }

    fn toggle(self: &Rc<Self>) {
        self.clock.borrow_mut().toggle(timer::now());
        self.update();
        if !self.clock.borrow().running() {
            self.timer.cancel();
            return;
        }
        let this = Rc::downgrade(self);
        self.timer.repeat(Duration::from_millis(100), move || {
            let Some(this) = this.upgrade() else {
                return ControlFlow::Break(());
            };
            this.update();
            ControlFlow::Continue(())
        });
    }

    fn pause(&self) {
        self.clock.borrow_mut().pause(timer::now());
        self.timer.cancel();
        self.update();
    }

    fn update(&self) {
        let (text, running) = {
            let clock = self.clock.borrow();
            (clock.text(timer::now()), clock.running())
        };
        self.parts.label.set_text(&text);
        let action = if running { "Pause" } else { "Start" };
        self.parts.primary.set_label(action);
    }
}

fn tempo_window(parent: Option<&gtk::Window>) -> adw::Window {
    const INVITATION: &str = "Tap to measure BPM";
    let parts = Parts::new(
        parent,
        "Tap tempo",
        INVITATION,
        "Tap in time with the music. Measures your last 8 taps and starts again after a pause of 3 seconds.",
        "Tap",
    );
    let tempo = Rc::new(RefCell::new(TapTempo::default()));
    parts.primary.connect_clicked(glib::clone!(
        #[strong]
        tempo,
        #[weak(rename_to = label)]
        parts.label,
        move |_| {
            let bpm = tempo.borrow_mut().tap(timer::now());
            let text = bpm.map_or("Tap again".to_owned(), |bpm| format!("{bpm:.1} BPM"));
            label.set_text(&text);
        }
    ));
    parts.reset.connect_clicked(glib::clone!(
        #[weak(rename_to = label)]
        parts.label,
        move |_| {
            tempo.borrow_mut().reset();
            label.set_text(INVITATION);
        }
    ));
    parts.window
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::gui;
    use crate::timer::virtual_time::VirtualTime;

    const TICK: Duration = Duration::from_millis(100);

    fn button(widget: &impl IsA<gtk::Widget>, label: &str) -> Option<gtk::Button> {
        let widget = widget.as_ref();
        if let Some(button) = widget.downcast_ref::<gtk::Button>()
            && button.label().is_some_and(|text| text == label)
        {
            return Some(button.clone());
        }
        let mut child = widget.first_child();
        while let Some(current) = child {
            if let Some(button) = button(&current, label) {
                return Some(button);
            }
            child = current.next_sibling();
        }
        None
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_hidden_or_closed_stopwatch_stops_its_clock_and_timer() {
        gui(|| {
            let time = VirtualTime::new();
            let parent = gtk::Window::new();
            let utilities = UtilityWindows::new(&parent);
            utilities.show(&LocalStep::Stopwatch).unwrap();
            let watch = utilities.stopwatch.borrow().clone().unwrap();
            let Parts {
                window,
                label,
                primary,
                reset,
            } = &watch.parts;
            assert!(window.get_visible() && window.transient_for().as_ref() == Some(&parent));
            primary.emit_clicked();
            time.advance(13 * TICK);
            assert_eq!(
                (label.text().as_str(), primary.label().unwrap().as_str()),
                ("00:01.3", "Pause")
            );
            reset.emit_clicked();
            time.advance(2 * TICK);
            assert_eq!(label.text(), "00:00.2");

            window.close();
            assert!(!window.get_visible() && !watch.timer.is_set());
            assert_eq!(primary.label().unwrap(), "Start");
            time.advance(20 * TICK);
            utilities.show(&LocalStep::Stopwatch).unwrap();
            assert_eq!(label.text(), "00:00.2");
            primary.emit_clicked();
            time.advance(TICK);
            assert_eq!(label.text(), "00:00.3");
            primary.emit_clicked();
            assert!(!watch.timer.is_set());

            primary.emit_clicked();
            utilities.close();
            assert!(!watch.timer.is_set() && utilities.stopwatch.borrow().is_none());
            let weak = (Rc::downgrade(&watch), window.downgrade());
            drop(watch);
            assert!(weak.0.upgrade().is_none() && weak.1.upgrade().is_none());
            parent.destroy();
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn taps_are_counted_and_the_bell_opens_nothing() {
        gui(|| {
            let time = VirtualTime::new();
            let parent = gtk::Window::new();
            let utilities = UtilityWindows::new(&parent);
            utilities.show(&LocalStep::Bell).unwrap();
            let assignment = LocalStep::AdaptToApp { enabled: true };
            assert!(utilities.show(&assignment).is_err());
            assert!(utilities.stopwatch.borrow().is_none() && utilities.tempo.borrow().is_none());

            utilities.show(&LocalStep::TapTempo).unwrap();
            let window = utilities.tempo.borrow().clone().unwrap();
            let tap = button(&window, "Tap").unwrap();
            let text = || {
                let content = tap.parent().unwrap().parent().unwrap();
                let label = content.first_child().and_downcast::<gtk::Label>();
                label.unwrap().text()
            };
            tap.emit_clicked();
            assert_eq!(text(), "Tap again");
            time.advance(5 * TICK);
            tap.emit_clicked();
            assert_eq!(text(), "120.0 BPM");
            button(&window, "Reset").unwrap().emit_clicked();
            assert_eq!(text(), "Tap to measure BPM");
            tap.emit_clicked();
            assert_eq!(text(), "Tap again");
            utilities.close();
            parent.destroy();
        });
    }
}
