use std::cell::RefCell;
use std::ffi::CString;
use std::io::Write as _;
use std::ops::ControlFlow;
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use anyhow::bail;
use gtk::glib::translate::ToGlibPtr;
use gtk::{gdk, gio, glib};
use tempfile::TempDir;

use crate::assets;
use crate::controller::Host;
use crate::setup::Setup;
use crate::timer::Timer;
use crate::window::Window;

const ID: &str = "io.github.mx4linux.Control";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Options {
    pub demo: bool,
    pub ring: bool,
    pub preview: bool,
    pub background: bool,
}

struct Instance {
    demo: bool,
    window: RefCell<Option<Rc<Window>>>,
    ring_timer: Timer,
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

    fn window(&self) -> Option<Rc<Window>> {
        self.window
            .borrow()
            .clone()
            .filter(|window| !window.is_closed())
    }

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

    fn open(&self, application: &adw::Application, options: Options) -> anyhow::Result<()> {
        let (window, created) = self.ensure_window(application)?;
        if window.is_quitting() {
            return Ok(());
        }
        if options.ring {
            return self.open_ring(&window, options.preview, created && !options.background);
        }
        if !options.background {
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

    fn open_ring(&self, window: &Rc<Window>, preview: bool, alone: bool) -> anyhow::Result<()> {
        let in_use = window.controller.ring_in_use();
        window.controller.open_ring(preview, false);
        if let Some(error) = window.controller.error().filter(|_| !in_use) {
            if alone {
                window.request_quit(true);
            }
            bail!(error);
        }
        if alone {
            self.quit_after_ring(window);
        }
        Ok(())
    }

    fn terminate(&self, application: &adw::Application) {
        match self.window() {
            Some(window) => window.request_quit(true),
            None => application.quit(),
        }
    }

    fn quit_after_ring(&self, window: &Rc<Window>) {
        let window = Rc::downgrade(window);
        self.ring_timer.repeat(Duration::from_millis(500), move || {
            let Some(window) = window.upgrade() else {
                return ControlFlow::Break(());
            };
            let over = window.is_closed() || window.is_quitting();
            if over || window.widget.is_visible() || window.controller.integration_active() {
                return ControlFlow::Break(());
            }
            let windows = window.widget.application().map(|app| app.windows());
            let shown = windows.is_some_and(|all| all.iter().any(|other| other.is_visible()));
            if shown || window.busy() || window.controller.ring_in_use() {
                return ControlFlow::Continue(());
            }
            window.request_quit(false);
            ControlFlow::Break(())
        });
    }
}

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
                    print_error(command, &error);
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

pub fn run(options: Options) -> glib::ExitCode {
    // SAFETY: No other thread allocates yet. With an arena per thread, memory of the window stays scattered.
    unsafe { libc::mallopt(libc::M_ARENA_MAX, 2) };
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
    drop(instance);
    crate::background::finish();
    code
}

fn print_error(command: &gio::ApplicationCommandLine, error: &anyhow::Error) {
    let message = CString::new(format!("mx4-linux: {error}\n")).unwrap_or_default();
    // SAFETY: `%s` takes the one NUL-terminated string that follows and both outlive the call.
    unsafe {
        gio::ffi::g_application_command_line_printerr(
            command.to_glib_none().0,
            c"%s".as_ptr(),
            message.as_ptr(),
        );
    }
}

fn install_icon() -> Option<TempDir> {
    gtk::Window::set_default_icon_name(ID);
    let theme = gtk::IconTheme::for_display(&gdk::Display::default()?);
    if theme.has_icon(ID) {
        return None;
    }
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

    use mx4_core::config::LocalStep;

    use super::*;
    use crate::testing::{application, gui, pump};

    #[test]
    #[ignore = "needs a display"]
    fn a_background_start_stays_hidden_until_a_plain_one_and_a_signal_quits() {
        gui(|| {
            let application = application();
            let instance = Instance::new(true);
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
                let opened = Instant::now();
                pump(|| opened.elapsed() > Duration::from_millis(700));
                assert!(instance.ring_timer.is_set() && !window.is_closed());
                if shown {
                    instance.open(&application, Options::default()).unwrap();
                }
                instance.open(&application, ring).unwrap();
                pump(|| !instance.ring_timer.is_set());
                assert_eq!(window.is_closed(), !shown);
                window.request_quit(true);
            });
        }
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_ring_only_instance_waits_for_its_stopwatch() {
        gui(|| {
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
            window.show_utility(&LocalStep::Stopwatch).unwrap();
            instance.open(&application, ring).unwrap();
            pump(|| !window.controller.ring_in_use());
            let closed = Instant::now();
            pump(|| closed.elapsed() > Duration::from_millis(1200));
            assert!(!window.is_closed());
            let stopwatch = application.windows().into_iter().find(|w| w.is_visible());
            stopwatch.unwrap().close();
            pump(|| window.is_closed());
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_ring_that_cannot_open_is_a_failure() {
        gui(|| {
            let application = application();
            let instance = Instance::new(true);
            let (window, _) = instance.ensure_window(&application).unwrap();
            pump(|| !window.busy());
            std::fs::write(&window.controller.store.path, "{").unwrap();
            for alone in [false, true] {
                let error = instance.open_ring(&window, false, alone).unwrap_err();
                assert!(error.to_string().contains("desktop.json"), "{error}");
                assert_eq!(window.is_closed(), alone);
            }
        });
    }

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
