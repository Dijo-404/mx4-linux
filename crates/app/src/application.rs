//! The GTK application: one instance per user, its command line, signals and its one window.

use std::cell::RefCell;
use std::io::Write as _;
use std::ops::ControlFlow;
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::{gdk, gio, glib};
use tempfile::TempDir;

use crate::assets;
use crate::controller::Host;
use crate::setup::Setup;
use crate::timer::Timer;
use crate::window::Window;

const ID: &str = "io.github.mx4linux.Control";

/// What the command line asks for. The first instance gets it from every later one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Options {
    /// A preview, which is an application of its own.
    pub demo: bool,
    /// Open the ring instead of the window.
    pub ring: bool,
    pub preview: bool,
    /// Stay hidden, for the login autostart.
    pub background: bool,
}

struct Instance {
    demo: bool,
    /// The only strong reference to the window.
    window: RefCell<Option<Rc<Window>>>,
    ring_timer: Timer,
    /// Holds the application icon where it is not installed.
    icons: RefCell<Option<TempDir>>,
}

impl Instance {
    fn new(demo: bool) -> Rc<Self> {
        Rc::new(Self {
            demo,
            window: RefCell::default(),
            ring_timer: Timer::default(),
            icons: RefCell::default(),
        })
    }

    /// The window that is not closed yet.
    fn window(&self) -> Option<Rc<Window>> {
        self.window
            .borrow()
            .clone()
            .filter(|window| !window.is_closed())
    }

    /// The window, built when it is needed first, and whether that was now.
    fn ensure_window(&self, application: &adw::Application) -> anyhow::Result<(Rc<Window>, bool)> {
        if let Some(window) = self.window() {
            return Ok((window, false));
        }
        let setup = if self.demo {
            Setup::demo()?
        } else {
            Setup::user()
        };
        let window = Window::new(application, setup)?;
        self.window.replace(Some(window.clone()));
        Ok((window, true))
    }

    /// Do what the first or a later command line asks for.
    fn open(&self, application: &adw::Application, options: Options) -> anyhow::Result<()> {
        let (window, created) = self.ensure_window(application)?;
        if window.is_quitting() {
            return Ok(());
        }
        if options.ring {
            window.controller.open_ring(options.preview, false);
            if created && !options.background {
                self.quit_after_ring(&window);
            }
        } else if !options.background {
            // A repeated --background stays hidden: the hidden window keeps the integration alive.
            if !window.busy()
                && !window.controller.requested()
                && !window.controller.session.running()
            {
                window.reload();
            }
            window.widget.present();
        }
        Ok(())
    }

    /// `systemctl stop` and logout: restore the buttons like Quit, but keep the saved intent.
    fn terminate(&self, application: &adw::Application) {
        match self.window() {
            Some(window) => window.request_quit(true),
            None => application.quit(),
        }
    }

    /// Exit a process that `mx4-linux ring` started once its ring and action have finished.
    fn quit_after_ring(&self, window: &Rc<Window>) {
        let window = Rc::downgrade(window);
        self.ring_timer.repeat(Duration::from_millis(500), move || {
            let Some(window) = window.upgrade() else {
                return ControlFlow::Break(());
            };
            let over = window.is_closed() || window.is_quitting();
            // It is an ordinary instance now if it was shown or listens.
            if over || window.widget.is_visible() || window.controller.integration_active() {
                return ControlFlow::Break(());
            }
            if window.busy() || window.controller.ring_in_use() {
                return ControlFlow::Continue(());
            }
            window.request_quit(false);
            ControlFlow::Break(())
        });
    }
}

/// The application with its handlers. They only know the instance, so that it can be dropped.
fn build(demo: bool) -> (adw::Application, Rc<Instance>) {
    let id = if demo {
        format!("{ID}.Demo")
    } else {
        ID.to_owned()
    };
    let application = adw::Application::builder()
        .application_id(id)
        .flags(gio::ApplicationFlags::HANDLES_COMMAND_LINE)
        .build();
    let instance = Instance::new(demo);
    for (name, description) in [
        ("ring", "Open Actions Ring"),
        ("preview-ring", "Preview without executing actions"),
        ("background", "Start without showing the window"),
    ] {
        application.add_main_option(
            name,
            glib::Char::from(0),
            glib::OptionFlags::NONE,
            glib::OptionArg::None,
            description,
            None,
        );
    }
    application.connect_startup(glib::clone!(
        #[weak]
        instance,
        move |application| {
            instance.icons.replace(install_icon());
            let quit = gio::SimpleAction::new("quit", None);
            quit.connect_activate(glib::clone!(
                #[weak]
                instance,
                move |_, _| {
                    if let Some(window) = instance.window() {
                        window.request_quit(false);
                    }
                }
            ));
            application.add_action(&quit);
            application.set_accels_for_action("app.quit", &["<Primary>q"]);
        }
    ));
    application.connect_command_line(glib::clone!(
        #[weak]
        instance,
        #[upgrade_or]
        glib::ExitCode::FAILURE,
        move |application, command| {
            let given = command.options_dict();
            let options = Options {
                demo: instance.demo,
                ring: given.contains("ring"),
                preview: given.contains("preview-ring"),
                background: given.contains("background"),
            };
            match instance.open(application, options) {
                Ok(()) => glib::ExitCode::SUCCESS,
                Err(error) => {
                    // Only the first instance builds a window, so this is the terminal of the user.
                    let _ = writeln!(std::io::stderr(), "mx4-linux: {error}");
                    glib::ExitCode::FAILURE
                }
            }
        }
    ));
    application.connect_activate(glib::clone!(
        #[weak]
        instance,
        move |application| match instance.ensure_window(application) {
            Ok((window, _)) => window.widget.present(),
            Err(error) => {
                let _ = writeln!(std::io::stderr(), "mx4-linux: {error}");
            }
        }
    ));
    application.connect_shutdown(glib::clone!(
        #[weak]
        instance,
        move |_| {
            if let Some(window) = instance.window.take() {
                window.shutdown();
            }
        }
    ));
    (application, instance)
}

/// Run the application until it quits. Options given to a second instance reach the first one.
pub fn run(options: Options) -> glib::ExitCode {
    let (application, instance) = build(options.demo);
    for signal in [libc::SIGTERM, libc::SIGINT] {
        let (application, instance) = (application.downgrade(), Rc::downgrade(&instance));
        glib_unix::unix_signal_add_local(signal, move || {
            if let (Some(instance), Some(application)) = (instance.upgrade(), application.upgrade())
            {
                instance.terminate(&application);
            }
            glib::ControlFlow::Continue
        });
    }
    let mut arguments = vec!["mx4-linux"];
    arguments.extend(options.ring.then_some("--ring"));
    arguments.extend(options.preview.then_some("--preview-ring"));
    arguments.extend(options.background.then_some("--background"));
    let code = application.run_with_args(&arguments);
    // Normally `shutdown` took the window already.
    drop(instance);
    crate::background::finish();
    code
}

/// Offer the embedded application icon to this process, unless the installer has put it into the
/// icon theme. The returned directory holds it.
fn install_icon() -> Option<TempDir> {
    gtk::Window::set_default_icon_name(ID);
    let theme = gtk::IconTheme::for_display(&gdk::Display::default()?);
    if theme.has_icon(ID) {
        return None;
    }
    // Without the icon everything still works.
    let directory = tempfile::Builder::new()
        .prefix("mx4-linux-icons-")
        .tempdir()
        .ok()?;
    std::fs::write(directory.path().join(format!("{ID}.svg")), assets::APP_ICON).ok()?;
    theme.add_search_path(directory.path());
    Some(directory)
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;
    use crate::testing::{application, gui, pump};

    #[test]
    #[ignore = "needs a display"]
    fn a_background_start_stays_hidden_until_a_plain_one_and_a_signal_quits() {
        gui(|| {
            let application = application();
            let instance = Instance::new(true);
            // Without a window there is nothing to restore.
            instance.terminate(&application);
            let background = Options {
                background: true,
                ..Options::default()
            };
            for _ in 0..2 {
                instance.open(&application, background).unwrap();
                assert!(!instance.window().unwrap().widget.is_visible());
            }
            let window = instance.window().unwrap();
            instance.open(&application, Options::default()).unwrap();
            assert!(window.widget.is_visible());
            assert!(Rc::ptr_eq(&window, &instance.window().unwrap()));
            instance.terminate(&application);
            assert!(window.is_closed() && instance.window().is_none());
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_ring_only_instance_ends_with_its_ring_unless_it_was_shown() {
        for shown in [false, true] {
            gui(move || {
                let application = application();
                let instance = Instance::new(true);
                let ring = Options {
                    ring: true,
                    preview: true,
                    ..Options::default()
                };
                instance.open(&application, ring).unwrap();
                let window = instance.window().unwrap();
                pump(|| window.controller.ring_visible());
                // Longer than the interval of the timer.
                let opened = Instant::now();
                pump(|| opened.elapsed() > Duration::from_millis(700));
                assert!(instance.ring_timer.is_set() && !window.is_closed());
                if shown {
                    instance.open(&application, Options::default()).unwrap();
                }
                instance.open(&application, ring).unwrap(); // Closes the open ring.
                pump(|| !instance.ring_timer.is_set());
                assert_eq!(window.is_closed(), !shown);
                window.request_quit(true);
            });
        }
    }

    /// On a session bus the application outlives `run`, so its handlers must not keep the files.
    #[test]
    #[ignore = "needs a display"]
    fn the_handlers_do_not_keep_the_instance() {
        gui(|| {
            let (application, instance) = build(true);
            application.register(gio::Cancellable::NONE).unwrap();
            assert!(application.lookup_action("quit").is_some());
            assert_eq!(Rc::strong_count(&instance), 1);
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn the_icon_is_available_without_an_installation() {
        gui(|| {
            let directory = install_icon();
            let display = gdk::Display::default().unwrap();
            assert!(gtk::IconTheme::for_display(&display).has_icon(ID));
            drop(directory);
        });
    }

    /// Any strong reference cycle between window, shell, controller and handlers fails this.
    #[test]
    #[ignore = "needs a display"]
    fn the_preview_opens_reads_its_mouse_and_leaves_nothing_behind() {
        gui(|| {
            let application = application();
            let setup = Setup::demo().unwrap();
            let files = setup.directory.as_ref().unwrap().path().to_owned();
            let window = Window::new(&application, setup).unwrap();
            window.widget.present();
            assert!(window.busy());
            pump(|| !window.busy());
            assert_eq!(window.awake().unwrap().name, "MX Master 4 · Demo");
            let (controller, shell) = (
                Rc::downgrade(&window.controller),
                Rc::downgrade(&window.shell),
            );
            let widget = window.widget.downgrade();
            window.request_quit(true);
            assert!(window.is_closed());
            let window = {
                let weak = Rc::downgrade(&window);
                drop(window);
                weak
            };
            pump(|| widget.upgrade().is_none());
            assert!(window.upgrade().is_none());
            assert!(controller.upgrade().is_none() && shell.upgrade().is_none());
            assert!(!files.exists());
        });
    }
}
