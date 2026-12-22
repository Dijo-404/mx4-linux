//! The frame of the window: header, pages, the workspace around the mouse and its inspectors.
//!
//! It builds and routes widgets only. Every change of the mouse or of a file goes through
//! [`Window`]; no animation performs device I/O.

#![allow(dead_code, unused_variables, reason = "skeleton")]

mod appearance;
mod connect;
mod context;
mod home;
mod pages;
mod workspace;

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::{Rc, Weak};

use adw::prelude::*;
use gtk::glib;
use mx4_core::config::Config;

use crate::controller::Controller;
use crate::route::{Route, Target};
use crate::widgets;
use crate::window::Window;

pub use connect::Disconnected;

/// What the shell is built from. The window does not exist yet: `window` upgrades only later.
pub struct ShellParts {
    pub window: Weak<Window>,
    pub widget: adw::ApplicationWindow,
    pub controller: Rc<Controller>,
    pub demo: bool,
    /// Shown on the configuration page.
    pub profiles: PathBuf,
    pub remembered: PathBuf,
}

pub struct Shell {
    this: Weak<Self>,
    window: Weak<Window>,
    /// The window's widget, for its style classes.
    widget: adw::ApplicationWindow,
    controller: Rc<Controller>,
    demo: bool,

    pub toolbar: adw::ToolbarView,
    pub header: adw::HeaderBar,
    stack: gtk::Stack,
    /// The device page: a workspace or a page about connecting.
    pub controls: gtk::Box,
    /// The body of the actions page and of the profiles page, filled by the window.
    pub actions_box: gtk::Box,
    pub profile_controls: gtk::Box,

    back: gtk::Button,
    heading: gtk::Label,
    home: home::Home,
    context: context::ContextBar,
    /// The device page of an awake mouse, rebuilt with every scan.
    workspace: RefCell<Option<Rc<workspace::Workspace>>>,
    connect: RefCell<Option<connect::ConnectPage>>,
    /// The switches of the application page; those of a workspace are in the workspace.
    preferences: RefCell<Vec<pages::PreferenceRow>>,

    /// The application whose assignments the workspace shows; `None` for General.
    context_app: RefCell<Option<String>>,
    /// The window is narrower than 760 pixels.
    narrow: Cell<bool>,
    /// The user's own pause; the system setting counts as well.
    motion_enabled: Cell<bool>,
    provider: gtk::CssProvider,
    /// Handlers on objects that outlive the window, disconnected by [`Self::close`].
    global_handlers: RefCell<Vec<(glib::Object, glib::SignalHandlerId)>>,
}

/// Lets `glib::clone!` capture `self` weakly in methods that take `&self`.
impl glib::clone::Downgrade for Shell {
    type Weak = Weak<Self>;

    fn downgrade(&self) -> Self::Weak {
        self.this.clone()
    }
}

impl Shell {
    pub fn new(parts: ShellParts) -> Rc<Self> {
        let shell = Rc::new_cyclic(|this| Self {
            this: this.clone(),
            window: parts.window,
            widget: parts.widget,
            controller: parts.controller,
            demo: parts.demo,
            toolbar: adw::ToolbarView::new(),
            header: adw::HeaderBar::new(),
            stack: gtk::Stack::builder()
                .vexpand(true)
                .transition_type(gtk::StackTransitionType::Crossfade)
                .transition_duration(200)
                .build(),
            controls: gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .hexpand(true)
                .vexpand(true)
                .build(),
            actions_box: widgets::page_box(18, 24),
            profile_controls: gtk::Box::new(gtk::Orientation::Vertical, 24),
            back: gtk::Button::from_icon_name("go-previous-symbolic"),
            heading: widgets::label("MX4 Linux", Some("mx4-heading")),
            home: home::Home::default(),
            context: context::ContextBar::default(),
            workspace: RefCell::default(),
            connect: RefCell::default(),
            preferences: RefCell::default(),
            context_app: RefCell::default(),
            narrow: Cell::default(),
            motion_enabled: Cell::new(true),
            provider: gtk::CssProvider::new(),
            global_handlers: RefCell::default(),
        });
        shell.load_style();
        shell.build(&parts.profiles, &parts.remembered);
        shell
    }

    /// The header and the pages of the stack.
    fn build(&self, profiles: &std::path::Path, remembered: &std::path::Path) {
        // SKELETON: empty pages. The agent adds the header buttons, the menu, the breakpoints and
        // the build_* functions of the submodules.
        self.back.connect_clicked(glib::clone!(
            #[weak(rename_to = shell)]
            self,
            move |_| {
                if let Some(window) = shell.window() {
                    window.go_back();
                }
            }
        ));
        self.header.pack_start(&self.back);
        self.header.pack_start(&self.heading);
        self.toolbar.add_top_bar(&self.header);
        for route in [
            Route::Home,
            Route::Application,
            Route::Configuration,
            Route::Guide,
        ] {
            let page = widgets::page_box(18, 24);
            page.append(&widgets::label(route.title(), Some("mx4-heading")));
            self.stack
                .add_named(&widgets::clamped(&page, 760), Some(route.page()));
        }
        self.stack
            .add_named(&self.controls, Some(Route::Buttons.page()));
        self.stack.add_named(
            &widgets::clamped(&self.actions_box, 760),
            Some(Route::Ring.page()),
        );
        self.stack.add_named(
            &widgets::clamped(&self.profile_controls, 760),
            Some(Route::Profiles.page()),
        );
        self.toolbar.set_content(Some(&self.stack));
    }

    /// `None` only while the window is built or after it is gone.
    fn window(&self) -> Option<Rc<Window>> {
        self.window.upgrade()
    }

    fn workspace(&self) -> Option<Rc<workspace::Workspace>> {
        self.workspace.borrow().clone()
    }

    /// The application of the assignments shown, `None` for General.
    pub fn context_app(&self) -> Option<String> {
        self.context_app.borrow().clone()
    }

    /// The assignments that the workspace shows and edits, or `None` while `desktop.json` cannot
    /// be read: then the pages show the native functions and preserve the invalid file.
    pub fn effective_config(&self) -> Option<Config> {
        crate::not_ported("Shell::effective_config");
        self.controller.config().map(|config| (*config).clone())
    }

    /// Whether the present workspace has an inspector for it.
    pub fn has_target(&self, target: Target) -> bool {
        self.workspace()
            .is_some_and(|workspace| workspace.has(target))
    }

    /// Show the window's route and target: page, heading, callouts, inspector.
    pub fn update_route(&self) {
        // SKELETON: only the page and the heading.
        let Some(window) = self.window() else { return };
        let route = window.route();
        self.back.set_visible(route != Route::Home);
        self.heading.set_text(if route.is_device() {
            "MX Master 4"
        } else {
            route.title()
        });
        self.stack.set_visible_child_name(route.page());
    }

    /// Show changed values and assignments without a rebuild.
    pub fn update_readback(&self) {
        crate::not_ported("Shell::update_readback");
    }

    /// `desktop.json` could be read: enable the preferences and show their values.
    pub fn config_loaded(&self) {
        crate::not_ported("Shell::config_loaded");
    }

    /// Show the saved preferences again, after a change that was refused.
    pub fn sync_local_preferences(&self) {
        crate::not_ported("Shell::sync_local_preferences");
    }

    /// Disconnect from everything that outlives the window and stop its drawings.
    pub fn close(&self) {
        self.clear_workspace();
        self.connect.take();
        for (object, handler) in self.global_handlers.take() {
            object.disconnect(handler);
        }
        gtk::style_context_remove_provider_for_display(
            &gtk::prelude::WidgetExt::display(&self.widget),
            &self.provider,
        );
    }
}
