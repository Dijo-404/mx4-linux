mod appearance;
mod connect;
mod context;
mod home;
mod inspectors;
mod pages;
#[cfg(test)]
mod tests;
mod workspace;

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::{Rc, Weak};

use adw::prelude::*;
use gtk::accessible::Property;
use gtk::{glib, pango};
use mx4_core::config::{Config, resolve_config};
use mx4_core::gltf::View;

use crate::controller::Controller;
use crate::route::{Route, Target};
use crate::widgets::{self, button, label};
use crate::window::Window;

pub use connect::Disconnected;

pub struct ShellParts {
    pub window: Weak<Window>,
    pub widget: adw::ApplicationWindow,
    pub controller: Rc<Controller>,
    pub demo: bool,
    pub profiles: PathBuf,
    pub remembered: PathBuf,
}

pub struct Shell {
    this: Weak<Self>,
    window: Weak<Window>,
    widget: adw::ApplicationWindow,
    controller: Rc<Controller>,
    demo: bool,

    pub toolbar: adw::ToolbarView,
    pub header: adw::HeaderBar,
    stack: gtk::Stack,
    pub controls: gtk::Box,
    pub actions_box: gtk::Box,
    pub profile_controls: gtk::Box,

    back: gtk::Button,
    heading: gtk::Label,
    pause: gtk::ToggleButton,
    utility_buttons: [gtk::Button; 3],
    menu: gtk::MenuButton,
    home: home::Home,
    context: context::ContextBar,
    workspace: RefCell<Option<Rc<workspace::Workspace>>>,
    connect: RefCell<Option<Rc<connect::ConnectPage>>>,
    pose: Cell<View>,
    preferences: Vec<pages::PreferenceRow>,

    context_app: RefCell<Option<String>>,
    narrow: Cell<bool>,
    provider: gtk::CssProvider,
    global_handlers: RefCell<Vec<(glib::Object, glib::SignalHandlerId)>>,
}

impl glib::clone::Downgrade for Shell {
    type Weak = Weak<Self>;

    fn downgrade(&self) -> Self::Weak {
        self.this.clone()
    }
}

fn with_window<F: Fn(&Window) + 'static>(
    window: &Weak<Window>,
    action: F,
) -> impl Fn() + 'static + use<F> {
    let window = window.clone();
    move || {
        if let Some(window) = window.upgrade() {
            action(&window);
        }
    }
}

fn link_to(window: &Weak<Window>, route: Route) -> impl Fn() + 'static + use<> {
    with_window(window, move |window| window.navigate(route))
}

fn orientation(narrow: bool) -> gtk::Orientation {
    if narrow {
        gtk::Orientation::Vertical
    } else {
        gtk::Orientation::Horizontal
    }
}

fn narrow_breakpoint() -> adw::Breakpoint {
    let (kind, unit) = (
        adw::BreakpointConditionLengthType::MaxWidth,
        adw::LengthUnit::Px,
    );
    adw::Breakpoint::new(adw::BreakpointCondition::new_length(kind, 759.0, unit))
}

const UTILITIES: [(Route, &str); 3] = [
    (Route::SmartActions, "view-list-ordered-symbolic"),
    (Route::Ring, "view-grid-symbolic"),
    (Route::Application, "emblem-system-symbolic"),
];

impl Shell {
    pub fn new(parts: ShellParts) -> Rc<Self> {
        let window = &parts.window.clone();
        let config = parts.controller.config();
        let (application, preferences) = pages::application(window, config.as_deref());
        let home = home::Home::new(window, &parts.controller, parts.demo);
        let stack = gtk::Stack::builder()
            .vexpand(true)
            .transition_type(gtk::StackTransitionType::Crossfade)
            .transition_duration(200)
            .build();
        stack.add_named(&home.page, Some(Route::Home.page()));
        stack.add_named(&application, Some(Route::Application.page()));
        let configuration = pages::configuration(
            parts.demo,
            &parts.controller.store.path,
            &parts.profiles,
            &parts.remembered,
        );
        stack.add_named(&configuration, Some(Route::Configuration.page()));
        stack.add_named(&pages::guide(window), Some(Route::Guide.page()));
        let shell = Rc::new_cyclic(|this| Self {
            this: this.clone(),
            toolbar: adw::ToolbarView::new(),
            header: adw::HeaderBar::new(),
            stack,
            controls: gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .hexpand(true)
                .vexpand(true)
                .build(),
            actions_box: widgets::page_box(18, 24),
            profile_controls: gtk::Box::new(gtk::Orientation::Vertical, 24),
            back: button(
                "Back",
                Some("go-previous-symbolic"),
                with_window(window, Window::go_back),
            ),
            heading: label("MX4 Linux", Some("mx4-heading")),
            pause: gtk::ToggleButton::new(),
            utility_buttons: UTILITIES
                .map(|(route, icon)| button(route.title(), Some(icon), link_to(window, route))),
            menu: gtk::MenuButton::builder()
                .icon_name("open-menu-symbolic")
                .tooltip_text("Application menu")
                .build(),
            home,
            context: context::ContextBar::new(window),
            workspace: RefCell::default(),
            connect: RefCell::default(),
            pose: Cell::default(),
            preferences,
            context_app: RefCell::default(),
            narrow: Cell::default(),
            provider: gtk::CssProvider::new(),
            global_handlers: RefCell::default(),
            window: parts.window,
            widget: parts.widget,
            controller: parts.controller,
            demo: parts.demo,
        });
        shell.load_style();
        shell.build_header();
        shell.build_pages();
        shell.update_context();
        shell.sync_motion();
        shell
    }

    fn build_header(&self) {
        self.header.pack_start(&self.back);
        self.heading.set_wrap(false);
        self.heading.set_single_line_mode(true);
        self.heading.set_ellipsize(pango::EllipsizeMode::End);
        self.heading.set_max_width_chars(30);
        self.header.pack_start(&self.heading);
        self.header.set_title_widget(Some(&self.context.header));

        let utilities = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        self.pause.connect_toggled(glib::clone!(
            #[weak(rename_to = shell)]
            self,
            move |_| shell.sync_motion()
        ));
        utilities.append(&self.pause);
        let menu = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .margin_start(8)
            .margin_end(8)
            .margin_top(8)
            .margin_bottom(8)
            .build();
        for ((route, _), shortcut) in UTILITIES.into_iter().zip(&self.utility_buttons) {
            utilities.append(shortcut);
            let open = glib::clone!(
                #[weak(rename_to = shell)]
                self,
                move || {
                    shell.menu.popdown();
                    if let Some(window) = shell.window() {
                        window.navigate(route);
                    }
                }
            );
            menu.append(&button(route.title(), None, open));
        }
        menu.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        let quit = |window: &Window| window.request_quit(false);
        let quit = button("Quit MX4 Linux", None, with_window(&self.window, quit));
        quit.set_tooltip_text(Some("Stop mouse integration and quit · Ctrl+Q"));
        menu.append(&quit);
        self.menu
            .update_property(&[Property::Label("Application menu")]);
        self.menu
            .set_popover(Some(&gtk::Popover::builder().child(&menu).build()));
        utilities.append(&self.menu);
        self.header.pack_end(&utilities);
        self.header.pack_end(&self.home.add_device);
        self.toolbar.add_top_bar(&self.header);
    }

    fn build_pages(&self) {
        let device = gtk::Box::new(gtk::Orientation::Vertical, 0);
        device.append(&self.context.bar);
        device.append(&self.controls);
        self.stack.add_named(&device, Some(Route::Buttons.page()));
        self.actions_box.append(&label(
            "Your shortcuts, one gesture away",
            Some("mx4-heading"),
        ));
        self.actions_box.append(&label(
            "Customize the ring and build local routines. Selecting or editing an action never runs it.",
            Some("mx4-subtle"),
        ));
        self.stack.add_named(
            &widgets::clamped(&self.actions_box, 760),
            Some(Route::Ring.page()),
        );
        let profiles = widgets::page_box(18, 24);
        profiles.append(&label("A setup for every task", Some("mx4-heading")));
        profiles.append(&label(
            "Save confirmed hardware settings for this mouse. Button shortcuts and ring positions are configured separately.",
            Some("mx4-subtle"),
        ));
        profiles.append(&self.profile_controls);
        self.stack.add_named(
            &widgets::clamped(&profiles, 760),
            Some(Route::Profiles.page()),
        );

        let responsive = adw::BreakpointBin::builder()
            .child(&self.stack)
            .width_request(280)
            .height_request(280)
            .build();
        let narrow = narrow_breakpoint();
        narrow.connect_apply(glib::clone!(
            #[weak(rename_to = shell)]
            self,
            move |_| shell.set_narrow(true)
        ));
        narrow.connect_unapply(glib::clone!(
            #[weak(rename_to = shell)]
            self,
            move |_| shell.set_narrow(false)
        ));
        responsive.add_breakpoint(narrow);
        self.toolbar.set_content(Some(&responsive));

        self.home.selector.connect_selected_notify(glib::clone!(
            #[weak(rename_to = shell)]
            self,
            move |_| shell.device_selected()
        ));
        for dropdown in &self.context.dropdowns {
            dropdown.connect_selected_notify(glib::clone!(
                #[weak(rename_to = shell)]
                self,
                move |dropdown| shell.context_changed(dropdown)
            ));
        }
    }

    fn window(&self) -> Option<Rc<Window>> {
        self.window.upgrade()
    }

    fn workspace(&self) -> Option<Rc<workspace::Workspace>> {
        self.workspace.borrow().clone()
    }

    fn working(&self) -> bool {
        !self.controls.get_sensitive()
    }

    pub fn context_app(&self) -> Option<String> {
        self.context_app.borrow().clone()
    }

    pub fn effective_config(&self) -> Option<Config> {
        let config = self.controller.config()?;
        resolve_config(&config, self.context_app().as_deref(), true).ok()
    }

    pub fn has_target(&self, target: Target) -> bool {
        self.workspace()
            .is_some_and(|workspace| workspace.has(target))
    }

    pub fn update_route(&self) {
        let Some(window) = self.window() else { return };
        let route = window.route();
        self.back.set_visible(route != Route::Home);
        self.home.add_device.set_visible(route == Route::Home);
        self.heading.set_text(if route.is_device() {
            "MX Master 4"
        } else {
            route.title()
        });
        self.stack.set_visible_child_name(route.page());
        self.sync_context_reveal();
        self.update_workspace(&window);
    }

    pub fn config_loaded(&self) {
        let Some(config) = self.controller.config() else {
            return;
        };
        for row in &self.preferences {
            row.widget.set_sensitive(true);
        }
        self.sync_local_preferences();
        self.apply_appearance(appearance::preferred(Some(&config)));
    }

    pub fn sync_local_preferences(&self) {
        let Some(config) = self.controller.config() else {
            return;
        };
        for row in &self.preferences {
            row.sync(&config);
        }
        if let Some(workspace) = self.workspace() {
            for row in &workspace.inspectors.preferences {
                row.sync(&config);
            }
        }
    }

    pub fn close(&self) {
        self.clear_workspace();
        self.home.picture.dispose_art();
        for (object, handler) in self.global_handlers.take() {
            object.disconnect(handler);
        }
        gtk::style_context_remove_provider_for_display(
            &gtk::prelude::WidgetExt::display(&self.widget),
            &self.provider,
        );
    }
}
