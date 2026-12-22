//! The device page of an awake mouse: sidebar, artwork with callouts, and the inspectors.

use std::rc::Rc;

use adw::prelude::*;
use gtk::accessible::{Property, State};
use gtk::glib;
use mx4_core::config::Config;
use mx4_core::gltf::View;

use crate::backend::Device;
use crate::mouse_view::{BUTTONS, Callout, MouseView};
use crate::route::{Route, Target};
use crate::widgets::{self, button, label};
use crate::window::Window;

use super::inspectors::Inspectors;
use super::{Shell, link_to, with_window};

/// The widgets of one build. Dropping it stops the artwork.
pub(super) struct Workspace {
    pub art: MouseView,
    pub split: adw::OverlaySplitView,
    pub sidebar: gtk::Revealer,
    nav: Vec<(Route, gtk::Button)>,
    /// The pages when the window is too narrow for the sidebar.
    pub compact_nav: gtk::DropDown,
    compact_handler: glib::SignalHandlerId,
    pub notice: gtk::Label,
    pub battery: gtk::Label,
    /// Animates the illustration only.
    pub preview: gtk::Button,
    pub title: gtk::Label,
    pub inspectors: Inspectors,
}

impl Workspace {
    pub fn has(&self, target: Target) -> bool {
        self.inspectors.targets.contains_key(&target)
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        self.art.dispose_art();
    }
}

/// A row of the sidebar. The marker is decoration.
fn nav_button(title: &str, marker: &str, clicked: impl Fn() + 'static) -> gtk::Button {
    let item = button(title, None, clicked);
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 9);
    let marker = label(marker, Some("mx4-nav-marker"));
    marker.update_state(&[State::Hidden(true)]);
    content.append(&marker);
    content.append(&label(title, None));
    item.set_child(Some(&content));
    item
}

impl Shell {
    /// Build the page of the shown mouse into `controls`. The artwork keeps its present pose
    /// instead of repeating the page turn.
    pub fn build_workspace(&self) {
        let Some((window, device)) = self
            .window()
            .and_then(|window| Some((window.clone(), window.current()?)))
        else {
            return;
        };
        let inspectors = self.build_inspectors(&window, &device);
        let inspector = gtk::Box::new(gtk::Orientation::Vertical, 0);
        inspector.add_css_class("mx4-inspector");
        let head = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        head.add_css_class("mx4-inspector-header");
        head.append(&button(
            "Close inspector",
            Some("go-previous-symbolic"),
            with_window(&self.window, Window::close_inspector),
        ));
        let title = label("", Some("mx4-inspector-heading"));
        title.set_hexpand(true);
        head.append(&title);
        inspector.append(&head);
        inspector.append(&inspectors.stack);

        let content = gtk::Box::default();
        let (sidebar, nav) = self.build_sidebar();
        content.append(&sidebar);
        let stage = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .hexpand(true)
            .vexpand(true)
            .css_classes(["mx4-stage"])
            .build();
        let pages = Route::DEVICE.map(Route::title);
        let compact_nav = widgets::bounded_dropdown(&pages, "Mouse settings page", 25);
        compact_nav.set_halign(gtk::Align::Fill);
        compact_nav.set_margin_start(18);
        compact_nav.set_margin_end(18);
        compact_nav.set_margin_top(8);
        compact_nav.set_visible(self.narrow.get());
        let compact_handler = compact_nav.connect_selected_notify(glib::clone!(
            #[strong(rename_to = window)]
            self.window,
            move |pages| {
                let route = Route::DEVICE.get(pages.selected() as usize);
                if let (Some(window), Some(route)) = (window.upgrade(), route) {
                    window.navigate(*route);
                }
            }
        ));
        stage.append(&compact_nav);
        let notice = label(
            "This mouse did not report controls for this page. Wake it and refresh.",
            Some("mx4-subtle"),
        );
        notice.set_halign(gtk::Align::Center);
        stage.append(&notice);
        let art = MouseView::new(glib::clone!(
            #[strong(rename_to = window)]
            self.window,
            move |key| {
                if let (Some(window), Some(target)) = (window.upgrade(), Target::from_key(key)) {
                    window.select_target(target);
                }
            }
        ));
        art.picture().restore_view(self.pose.get());
        stage.append(&art);
        let foot = gtk::Box::builder()
            .spacing(10)
            .margin_start(18)
            .margin_end(18)
            .margin_bottom(14)
            .build();
        let battery = label("", Some("battery-chip"));
        battery.set_halign(gtk::Align::Start);
        foot.append(&battery);
        foot.append(&gtk::Box::builder().hexpand(true).build());
        let preview = button(
            "Preview wheel",
            None,
            glib::clone!(
                #[weak(rename_to = shell)]
                self,
                move || shell.preview_art()
            ),
        );
        preview.add_css_class("mx4-secondary");
        preview.set_tooltip_text(Some("Animate the illustration without changing the mouse"));
        foot.append(&preview);
        stage.append(&foot);
        content.append(&stage);

        let split = adw::OverlaySplitView::builder()
            .sidebar(&inspector)
            .sidebar_position(gtk::PackType::End)
            .min_sidebar_width(300.0)
            .max_sidebar_width(370.0)
            .sidebar_width_fraction(0.34)
            .show_sidebar(false)
            .pin_sidebar(true)
            .enable_show_gesture(false)
            .content(&content)
            .build();
        // Backdrop and Escape dismissal in narrow mode must update the state at once, just like
        // the explicit Back button of the inspector.
        split.connect_show_sidebar_notify(glib::clone!(
            #[strong(rename_to = window)]
            self.window,
            move |split| {
                if let Some(window) = window.upgrade().filter(|_| !split.shows_sidebar())
                    && (window.selected_target().is_some() || window.route() == Route::Settings)
                {
                    window.close_inspector();
                }
            }
        ));
        let responsive = adw::BreakpointBin::builder()
            .child(&split)
            .width_request(280)
            .height_request(250)
            .build();
        let narrow = super::narrow_breakpoint();
        narrow.add_setter(&split, "collapsed", Some(&true.to_value()));
        responsive.add_breakpoint(narrow);
        self.controls.append(&responsive);
        self.workspace.replace(Some(Rc::new(Workspace {
            art,
            split,
            sidebar,
            nav,
            compact_nav,
            compact_handler,
            notice,
            battery,
            preview,
            title,
            inspectors,
        })));
        self.sync_motion();
    }

    fn build_sidebar(&self) -> (gtk::Revealer, Vec<(Route, gtk::Button)>) {
        let list = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(4)
            .width_request(200)
            .css_classes(["mx4-sidebar"])
            .build();
        let mut nav = Vec::new();
        for (index, route) in Route::DEVICE.into_iter().enumerate() {
            let marker = format!("[{}]", index + 1);
            let item = nav_button(route.title(), &marker, link_to(&self.window, route));
            list.append(&item);
            nav.push((route, item));
        }
        list.append(&gtk::Box::builder().vexpand(true).build());
        let guide = nav_button("Feature guide", "[?]", link_to(&self.window, Route::Guide));
        guide.add_css_class("mx4-nav-secondary");
        list.append(&guide);
        let sidebar = gtk::Revealer::builder()
            .transition_type(gtk::RevealerTransitionType::SlideRight)
            .transition_duration(250)
            .reveal_child(true)
            .child(&list)
            .build();
        (sidebar, nav)
    }

    /// Forget the workspace or the page about connecting. The window removes its widgets from
    /// `controls`.
    pub fn clear_workspace(&self) {
        if let Some(workspace) = self.workspace.take() {
            self.pose.set(workspace.art.picture().view());
        }
        self.connect.take();
    }

    /// Move the keyboard focus into the inspector that was opened.
    pub fn focus_inspector(&self) {
        if let Some(workspace) = self.workspace() {
            let stack = &workspace.inspectors.stack;
            stack.child_focus(gtk::DirectionType::TabForward);
        }
    }

    /// The device page follows the route and the target of the window.
    pub(super) fn update_workspace(&self, window: &Window) {
        let (Some(workspace), Some(device)) = (self.workspace(), window.current()) else {
            return;
        };
        let route = window.route();
        for (page, item) in &workspace.nav {
            let title = page.title();
            if *page == route {
                item.add_css_class("active");
                let name = format!("{title}, current page");
                item.update_property(&[Property::Label(&name)]);
            } else {
                item.remove_css_class("active");
                item.update_property(&[Property::Label(title)]);
            }
        }
        if let Some(index) = Route::DEVICE.iter().position(|page| *page == route) {
            let pages = &workspace.compact_nav;
            pages.block_signal(&workspace.compact_handler);
            widgets::select(pages, Some(index));
            pages.unblock_signal(&workspace.compact_handler);
        }
        let target = window.selected_target().filter(|t| workspace.has(*t));
        let callouts = self.callouts(window, &device, &workspace);
        let expected = matches!(route, Route::Buttons | Route::Point | Route::Haptics);
        workspace
            .notice
            .set_visible(expected && callouts.is_empty());
        self.show_callouts(&workspace, callouts, route, target);
        let channel = device.easy_switch.current.map(usize::from);
        workspace.art.set_indicators(channel, device.unit.online);
        let preview = &workspace.preview;
        preview.set_visible(matches!(route, Route::Point | Route::Haptics));
        let text = if route == Route::Haptics {
            "Preview feedback"
        } else {
            "Preview wheel"
        };
        preview.set_label(text);
        preview.update_property(&[Property::Label(text)]);
        self.update_battery();

        let settings = route == Route::Settings;
        let split = &workspace.split;
        let show = settings || target.is_some();
        if split.width() == 0 {
            // A rebuild can enter a selected inspector before its first allocation. Set the split
            // state while it is hidden, so that its reveal animation cannot divide a zero-sized
            // content area.
            let visible = split.get_visible();
            split.set_visible(false);
            split.set_show_sidebar(show);
            split.set_visible(visible);
        } else {
            split.set_show_sidebar(show);
        }
        self.sync_sidebar();
        let stack = &workspace.inspectors.stack;
        if settings {
            stack.set_visible_child_name(super::inspectors::DEVICE_SETTINGS);
            workspace.title.set_text(route.title());
        } else if let Some(target) = target {
            stack.set_visible_child_name(&target.key());
            workspace.title.set_text(target.title());
        }
    }

    /// The inspector and the compact pages replace the sidebar.
    pub(super) fn sync_sidebar(&self) {
        if let (Some(workspace), Some(window)) = (self.workspace(), self.window()) {
            let room = !self.narrow.get() && window.selected_target().is_none();
            workspace.sidebar.set_reveal_child(room);
        }
    }

    fn show_callouts(
        &self,
        workspace: &Workspace,
        callouts: Vec<Callout>,
        route: Route,
        target: Option<Target>,
    ) {
        let view = match route {
            Route::Haptics => View::Haptic,
            Route::EasySwitch => View::Underside,
            _ => View::Overview,
        };
        let target = target.map(Target::key);
        workspace.art.set_targets(callouts, target.as_deref(), view);
    }

    /// The labels on the mouse for the present page, with their assignments and values.
    fn callouts(&self, window: &Window, device: &Device, workspace: &Workspace) -> Vec<Callout> {
        let callout = |target: Target, label: String, anchor, offset| {
            workspace.has(target).then(|| Callout {
                key: target.key(),
                label,
                anchor,
                offset,
            })
        };
        let value = |name| {
            let value = device.setting(name).map(|setting| &setting.value);
            let known = value.filter(|value| !value.is_null());
            known.map_or("—".to_owned(), ToString::to_string)
        };
        let callouts = match window.route() {
            Route::Buttons => {
                let config = self.effective_config();
                let mut callouts: Vec<_> = BUTTONS
                    .iter()
                    .map(|button| {
                        let assigned = config
                            .as_ref()
                            .and_then(|config| assigned_label(config, button.cid));
                        let label =
                            assigned.unwrap_or_else(|| native_label(device, button.cid).to_owned());
                        let target = Target::Button(button.cid);
                        callout(target, label, button.anchor, button.offset)
                    })
                    .collect();
                let scroll = "Horizontal scroll".to_owned();
                callouts.push(callout(Target::Thumb, scroll, "thumb_wheel", (60.0, 45.0)));
                callouts
            }
            Route::Point => vec![
                callout(
                    Target::Wheel,
                    "Scroll wheel".to_owned(),
                    "main_wheel",
                    (22.0, -20.0),
                ),
                callout(
                    Target::Thumb,
                    "Thumb wheel".to_owned(),
                    "thumb_wheel",
                    (-160.0, 0.0),
                ),
                callout(
                    Target::Pressure,
                    "Press sensitivity".to_owned(),
                    "haptic_panel",
                    (-170.0, 50.0),
                ),
                callout(
                    Target::Pointer,
                    format!("Pointer speed · {} DPI", value("dpi")),
                    "wheel_mode",
                    (45.0, 75.0),
                ),
            ],
            Route::Haptics => vec![callout(
                Target::Haptics,
                format!("Haptic feedback · {}", value("haptic-level")),
                "haptic_panel",
                (-165.0, 30.0),
            )],
            Route::EasySwitch => vec![callout(
                Target::Hosts,
                "Switch computer".to_owned(),
                "easy_switch",
                (25.0, 35.0),
            )],
            _ => Vec::new(),
        };
        callouts.into_iter().flatten().collect()
    }

    fn preview_art(&self) {
        let (Some(window), Some(workspace)) = (self.window(), self.workspace()) else {
            return;
        };
        if window.route() == Route::Haptics {
            workspace.art.pulse();
        } else {
            workspace.art.spin();
        }
    }

    /// Show changed values and assignments without a rebuild.
    pub fn update_readback(&self) {
        let shown = self.window().zip(self.workspace());
        if let Some((window, workspace)) = shown
            && let Some(device) = window.current()
        {
            workspace
                .inspectors
                .update(&device, self.effective_config().as_ref());
            let callouts = self.callouts(&window, &device, &workspace);
            let target = window.selected_target().filter(|t| workspace.has(*t));
            self.show_callouts(&workspace, callouts, window.route(), target);
        }
        self.update_home();
    }
}

/// The local assignment of a button.
fn assigned_label(config: &Config, cid: u16) -> Option<String> {
    if config.ring_button == Some(cid) {
        return Some("Show Actions Ring".to_owned());
    }
    let action = config.actions.get(config.button_bindings.get(&cid)?)?;
    Some(action.label.clone())
}

/// The function that the mouse itself reports for a button.
fn native_label(device: &Device, cid: u16) -> &str {
    let own = Target::Button(cid).title();
    let Some(setting) = device.setting("reprogrammable-keys") else {
        return own;
    };
    let mapped = setting.value.get(cid.to_string());
    let Some(mapped) = mapped.and_then(serde_json::Value::as_i64) else {
        return own;
    };
    if mapped == i64::from(cid) {
        return own;
    }
    // A label that only repeats the number says nothing.
    super::inspectors::key_choices(setting, cid)
        .and_then(|key| key.choices.iter().find(|choice| choice.value == mapped))
        .map(|choice| choice.label.as_str())
        .filter(|label| !label.is_empty() && *label != mapped.to_string())
        .or_else(|| {
            let known = BUTTONS
                .iter()
                .find(|button| i64::from(button.cid) == mapped);
            known.map(|button| button.title)
        })
        .unwrap_or("Reported mouse function")
}
