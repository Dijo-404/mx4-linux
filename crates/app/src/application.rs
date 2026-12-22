//! The GTK application: one instance per user, its command line, signals and its one window.

use std::cell::RefCell;
use std::io::Write as _;
use std::ops::ControlFlow;
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::{gio, glib};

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
}

impl Instance {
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

    fn command_line(
        self: &Rc<Self>,
        application: &adw::Application,
        command: &gio::ApplicationCommandLine,
    ) -> glib::ExitCode {
        let (window, created) = match self.ensure_window(application) {
            Ok(window) => window,
            Err(error) => {
                // Only the first instance builds a window, so this is the terminal of the user.
                let _ = writeln!(std::io::stderr(), "mx4-linux: {error}");
                return glib::ExitCode::FAILURE;
            }
        };
        if window.is_quitting() {
            return glib::ExitCode::SUCCESS;
        }
        let options = command.options_dict();
        if options.contains("ring") {
            window
                .controller
                .open_ring(options.contains("preview-ring"), false);
            if created && !options.contains("background") {
                self.quit_after_ring(&window);
            }
        } else if !options.contains("background") {
            // A repeated --background stays hidden: the hidden window keeps the integration alive.
            if !window.busy()
                && !window.controller.requested()
                && !window.controller.session.running()
            {
                window.reload();
            }
            window.widget.present();
        }
        glib::ExitCode::SUCCESS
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

/// Run the application until it quits. Options given to a second instance reach the first one.
pub fn run(options: Options) -> glib::ExitCode {
    let id = if options.demo {
        format!("{ID}.Demo")
    } else {
        ID.to_owned()
    };
    let application = adw::Application::builder()
        .application_id(id)
        .flags(gio::ApplicationFlags::HANDLES_COMMAND_LINE)
        .build();
    let instance = Rc::new(Instance {
        demo: options.demo,
        window: RefCell::default(),
        ring_timer: Timer::default(),
    });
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
            install_icon();
            let quit = gio::SimpleAction::new("quit", None);
            quit.connect_activate(move |_, _| {
                if let Some(window) = instance.window() {
                    window.request_quit(false);
                }
            });
            application.add_action(&quit);
            application.set_accels_for_action("app.quit", &["<Primary>q"]);
        }
    ));
    application.connect_command_line(glib::clone!(
        #[weak]
        instance,
        #[upgrade_or]
        glib::ExitCode::FAILURE,
        move |application, command| instance.command_line(application, command)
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
    // `systemctl stop` and logout: restore the buttons like Quit, but keep the saved intent.
    for signal in [libc::SIGTERM, libc::SIGINT] {
        let (application, instance) = (application.downgrade(), Rc::downgrade(&instance));
        glib_unix::unix_signal_add_local(signal, move || {
            let window = instance.upgrade().and_then(|instance| instance.window());
            match (window, application.upgrade()) {
                (Some(window), _) => window.request_quit(true),
                (None, Some(application)) => application.quit(),
                (None, None) => {}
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

/// Offer the embedded application icon to the icon theme of this process.
fn install_icon() {
    crate::not_ported("application::install_icon");
    gtk::Window::set_default_icon_name(ID);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{application, gui, pump};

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
