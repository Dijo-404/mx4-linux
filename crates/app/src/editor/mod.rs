mod actions_page;
mod draft;
mod picker;
mod ring_page;
mod save;
mod steps;
#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use adw::prelude::*;
use anyhow::Result;
use gtk::accessible::Property;
use gtk::{gdk, glib};
use mx4_core::config::{Config, DesktopConfigStore, button_name, resolve_config};

use crate::applications::Application;
use crate::background::Worker;
use crate::controller::{Controller, EditorPage};
use crate::mouse_view::{animations_enabled, connect_animations};
use crate::widgets::{self, ChoiceRow, Question, bounded_dropdown, choice_row, select};

use draft::{Draft, Drafts};

const TITLE: &str = "Actions Ring and Smart Actions";

pub struct Options {
    pub parent: gtk::Window,
    pub store: DesktopConfigStore,
    pub controller: Weak<Controller>,
    pub can_enable: Box<dyn Fn() -> bool>,
    pub applications: fn() -> Vec<Application>,
}

pub struct Editor {
    this: Weak<Self>,
    pub widget: adw::Window,
    store: DesktopConfigStore,
    controller: Weak<Controller>,
    can_enable: Box<dyn Fn() -> bool>,
    applications: fn() -> Vec<Application>,
    worker: Worker,

    config: RefCell<Config>,
    opened: Config,
    drafts: RefCell<Drafts>,
    selected: RefCell<String>,
    application: RefCell<Option<String>>,
    dirty: Cell<bool>,
    saving: Cell<bool>,
    loading: Cell<bool>,
    allow_close: Cell<bool>,
    close_dialog: RefCell<Option<adw::AlertDialog>>,
    compact: Cell<bool>,
    picker: RefCell<Option<(gtk::Box, Option<gtk::Widget>)>>,

    title: adw::WindowTitle,
    save_button: gtk::Button,
    stack: gtk::Stack,
    error: gtk::Label,
    lists: Lists,
    ring_page: ring_page::RingPage,
    actions_page: actions_page::ActionsPage,
    global_handlers: RefCell<Vec<(glib::Object, glib::SignalHandlerId)>>,
}

#[derive(Default)]
struct Lists {
    routines: gtk::StringList,
    grouped: gtk::StringList,
    buttons: gtk::StringList,
}

impl Lists {
    fn update(&self, routines: &[&str]) {
        set_strings(&self.routines, routines);
        set_strings(&self.grouped, &[&["No action"], routines].concat());
        let special = ["Normal button function", "Show Actions Ring"];
        set_strings(&self.buttons, &[&special, routines].concat());
    }
}

fn set_strings(list: &gtk::StringList, strings: &[&str]) {
    if list.n_items() as usize != strings.len() {
        list.splice(0, list.n_items(), strings);
        return;
    }
    for (index, string) in (0..).zip(strings) {
        if list.string(index).as_deref() != Some(*string) {
            list.splice(index, 1, &[*string]);
        }
    }
}

struct Choice {
    row: ChoiceRow,
    dropdown: gtk::DropDown,
}

impl Choice {
    fn new(title: &str, accessible_name: &str, list: &gtk::StringList) -> Self {
        let dropdown = dropdown(accessible_name, list);
        let row = choice_row(title, "", &dropdown);
        row.copy.set_valign(gtk::Align::Center);
        let choice = Self { row, dropdown };
        choice.set_compact(false);
        choice
    }

    fn set_compact(&self, compact: bool) {
        self.row.body.set_orientation(orientation(compact));
        self.row.copy.set_hexpand(!compact);
        self.dropdown.set_hexpand(compact);
        self.dropdown
            .set_size_request(if compact { -1 } else { 230 }, -1);
    }
}

fn dropdown(accessible_name: &str, list: &gtk::StringList) -> gtk::DropDown {
    let dropdown = bounded_dropdown(&[], accessible_name, 18);
    dropdown.set_model(Some(list));
    dropdown
}

fn orientation(compact: bool) -> gtk::Orientation {
    if compact {
        gtk::Orientation::Vertical
    } else {
        gtk::Orientation::Horizontal
    }
}

fn page() -> (gtk::Box, gtk::ScrolledWindow) {
    let page = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(24)
        .margin_start(24)
        .margin_end(24)
        .margin_top(24)
        .margin_bottom(24)
        .css_classes(["mx4-editor-page"])
        .build();
    let clamp = adw::Clamp::builder()
        .child(&page)
        .maximum_size(760)
        .tightening_threshold(560)
        .build();
    let scroll = widgets::scroll(&clamp);
    scroll.set_overlay_scrolling(false);
    (page, scroll)
}

fn alert() -> gtk::Label {
    gtk::Label::builder()
        .accessible_role(gtk::AccessibleRole::Alert)
        .wrap(true)
        .xalign(0.0)
        .visible(false)
        .css_classes(["error"])
        .build()
}

fn show_alert(alert: &gtk::Label, text: &str) {
    alert.set_text(text);
    alert.set_visible(!text.is_empty());
}

impl glib::clone::Downgrade for Editor {
    type Weak = Weak<Self>;

    fn downgrade(&self) -> Self::Weak {
        self.this.clone()
    }
}

impl Drop for Editor {
    fn drop(&mut self) {
        for (object, handler) in self.global_handlers.take() {
            object.disconnect(handler);
        }
    }
}

impl Editor {
    pub fn new(options: Options) -> Result<Rc<Self>> {
        let config = options.store.read()?;
        let drafts = Drafts::of(&config)?;
        let selected = drafts.first().unwrap_or_default().to_owned();
        let worker = Worker::new()?;
        let widget = adw::Window::builder()
            .title(TITLE)
            .transient_for(&options.parent)
            .modal(true)
            .default_width(840)
            .default_height(760)
            .build();
        widget.add_css_class("mx4-shell");
        widget.add_css_class("mx4-editor");
        let lists = Lists::default();
        let editor = Rc::new_cyclic(|this| Self {
            this: this.clone(),
            widget,
            store: options.store,
            controller: options.controller,
            can_enable: options.can_enable,
            applications: options.applications,
            worker,
            ring_page: ring_page::RingPage::new(this.clone(), &config, &lists),
            actions_page: actions_page::ActionsPage::new(&lists),
            lists,
            opened: config.clone(),
            config: RefCell::new(config),
            drafts: RefCell::new(drafts),
            selected: RefCell::new(selected),
            application: RefCell::default(),
            dirty: Cell::default(),
            saving: Cell::default(),
            loading: Cell::default(),
            allow_close: Cell::default(),
            close_dialog: RefCell::default(),
            compact: Cell::default(),
            picker: RefCell::default(),
            title: adw::WindowTitle::new(TITLE, ""),
            save_button: gtk::Button::builder()
                .label("Save changes")
                .sensitive(false)
                .tooltip_text("Save changes · Ctrl+S")
                .build(),
            stack: gtk::Stack::builder()
                .vexpand(true)
                .transition_type(gtk::StackTransitionType::Crossfade)
                .build(),
            error: alert(),
            global_handlers: RefCell::default(),
        });
        editor.build();
        editor.connect_ring_page();
        editor.connect_actions_page();
        editor.follow_preferences();
        editor.refresh_choices();
        editor.load_selected();
        editor.update_integration_status();
        Ok(editor)
    }

    fn build(&self) {
        self.save_button.add_css_class("suggested-action");
        self.save_button
            .update_property(&[Property::Label("Save changes")]);
        self.save_button.connect_clicked(glib::clone!(
            #[weak(rename_to = editor)]
            self,
            move |_| editor.save()
        ));
        let header = adw::HeaderBar::builder().title_widget(&self.title).build();
        header.pack_end(&self.save_button);

        let ring = &self.ring_page.scroll;
        self.stack.add_titled(ring, Some("ring"), "Actions Ring");
        let actions = &self.actions_page.scroll;
        self.stack
            .add_titled(actions, Some("actions"), "Smart Actions");
        let switcher = gtk::StackSwitcher::builder()
            .stack(&self.stack)
            .halign(gtk::Align::Center)
            .margin_top(10)
            .margin_bottom(10)
            .build();
        self.error.set_selectable(true);
        self.error.set_focusable(true);
        self.error.set_margin_start(24);
        self.error.set_margin_end(24);
        self.error.set_margin_top(10);
        self.error.set_margin_bottom(14);
        let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
        content.append(&switcher);
        content.append(&self.stack);
        content.append(&self.error);

        let toolbar = adw::ToolbarView::builder().content(&content).build();
        toolbar.add_top_bar(&header);
        let compact = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
            adw::BreakpointConditionLengthType::MaxWidth,
            620.0,
            adw::LengthUnit::Px,
        ));
        compact.connect_apply(glib::clone!(
            #[weak(rename_to = editor)]
            self,
            move |_| editor.set_compact(true)
        ));
        compact.connect_unapply(glib::clone!(
            #[weak(rename_to = editor)]
            self,
            move |_| editor.set_compact(false)
        ));
        let responsive = adw::BreakpointBin::builder()
            .child(&toolbar)
            .width_request(320)
            .height_request(300)
            .build();
        responsive.add_breakpoint(compact);
        self.widget.set_content(Some(&responsive));

        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(glib::clone!(
            #[weak(rename_to = editor)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, modifiers| editor.key_pressed(key, modifiers)
        ));
        self.widget.add_controller(keys);
        self.widget.connect_close_request(glib::clone!(
            #[weak(rename_to = editor)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_| editor.close_requested()
        ));
    }

    fn follow_preferences(&self) {
        let style = adw::StyleManager::default();
        let theme = style.connect_dark_notify(glib::clone!(
            #[weak(rename_to = editor)]
            self,
            move |_| editor.sync_appearance()
        ));
        let motion = connect_animations(glib::clone!(
            #[weak(rename_to = editor)]
            self,
            move || editor.sync_motion()
        ));
        let handlers = motion.into_iter().chain([(style.upcast(), theme)]);
        self.global_handlers.replace(handlers.collect());
        self.sync_appearance();
        self.sync_motion();
    }

    fn sync_appearance(&self) {
        let light = !adw::StyleManager::default().is_dark();
        widgets::set_css_class(&self.widget, "mx4-light", light);
    }

    fn sync_motion(&self) {
        let enabled = animations_enabled();
        self.stack
            .set_transition_duration(if enabled { 180 } else { 0 });
        widgets::set_css_class(&self.widget, "reduced-motion", !enabled);
    }

    fn set_compact(&self, compact: bool) {
        self.compact.set(compact);
        self.title
            .set_title(if compact { "Edit actions" } else { TITLE });
        self.update_save_label();
        for page in [&self.ring_page.page, &self.actions_page.page] {
            page.set_margin_start(if compact { 16 } else { 24 });
            page.set_margin_end(if compact { 16 } else { 24 });
        }
        for row in [&self.actions_page.create_row, &self.actions_page.step_row] {
            row.set_orientation(orientation(compact));
        }
        for choice in self.ring_page.choices() {
            choice.set_compact(compact);
        }
    }

    fn update_save_label(&self) {
        self.save_button
            .set_label(match (self.saving.get(), self.compact.get()) {
                (true, _) => "Saving…",
                (false, true) => "Save",
                (false, false) => "Save changes",
            });
    }

    fn key_pressed(&self, key: gdk::Key, modifiers: gdk::ModifierType) -> glib::Propagation {
        let modifiers = modifiers & gtk::accelerator_get_default_mod_mask();
        if modifiers == gdk::ModifierType::CONTROL_MASK && matches!(key, gdk::Key::s | gdk::Key::S)
        {
            if self.dirty.get() {
                self.save();
            }
            return glib::Propagation::Stop;
        }
        if key == gdk::Key::Escape && modifiers.is_empty() {
            if !self.close_picker() && !self.saving.get() {
                self.close();
            }
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    }

    pub fn show(&self, page: EditorPage, cid: Option<u16>, context_app: Option<&str>) {
        self.stack.set_visible_child_name(match page {
            EditorPage::Ring => "ring",
            EditorPage::Actions => "actions",
        });
        let config = self.config.borrow().clone();
        let own = config.active_profiles.unwrap_or_default();
        let application = context_app.filter(|app_id| own.contains_key(*app_id));
        self.application.replace(application.map(str::to_owned));
        self.refresh_choices();
        let mut subtitle = application.unwrap_or_default().to_owned();
        if let Some(cid) = cid {
            self.ring_page.shortcuts.set_expanded(true);
            if page == EditorPage::Actions
                && let Some(bound) = self.bound_routine(cid, context_app)
            {
                self.select_routine(&bound);
            }
            let name = button_name(cid).map_or_else(|| format!("button {cid}"), str::to_owned);
            subtitle = format!("{} · {name}", application.unwrap_or("General"));
        }
        if !self.dirty.get() {
            self.title.set_subtitle(&subtitle);
        }
        self.widget.present();
        if let (EditorPage::Ring, Some(cid)) = (page, cid) {
            self.ring_page.focus_button(cid);
        }
    }

    fn bound_routine(&self, cid: u16, context_app: Option<&str>) -> Option<String> {
        let config = resolve_config(&self.config.borrow(), context_app, true).ok()?;
        config.button_bindings.get(&cid).cloned()
    }

    fn shown_config(&self) -> Config {
        let config = self.config.borrow().clone();
        let application = self.application.borrow();
        let own = application.as_deref();
        own.and_then(|app_id| resolve_config(&config, Some(app_id), true).ok())
            .unwrap_or(config)
    }

    pub fn visible(&self) -> bool {
        self.widget.is_visible()
    }

    pub fn dirty(&self) -> bool {
        self.dirty.get()
    }

    pub fn saving(&self) -> bool {
        self.saving.get()
    }

    pub fn close(&self) {
        self.widget.close();
    }

    pub fn close_question(&self) -> Option<adw::AlertDialog> {
        self.close_dialog.borrow().clone()
    }

    fn ask(
        &self,
        question: &Question,
        answered: impl Fn(&Self, bool) + 'static,
    ) -> adw::AlertDialog {
        widgets::confirm(
            &self.widget,
            question,
            glib::clone!(
                #[weak(rename_to = editor)]
                self,
                move |confirmed| answered(&editor, confirmed)
            ),
        )
    }

    fn quietly(&self, change: impl FnOnce()) {
        let before = self.loading.replace(true);
        change();
        self.loading.set(before);
    }

    fn mark_dirty(&self) {
        self.dirty.set(true);
        self.save_button.set_sensitive(true);
        self.title.set_subtitle("Unsaved changes");
        show_alert(&self.error, "");
    }

    fn selected(&self) -> String {
        self.selected.borrow().clone()
    }

    fn draft(&self) -> Option<Draft> {
        let drafts = self.drafts.borrow();
        drafts.0.get(self.selected.borrow().as_str()).cloned()
    }

    fn edit_draft<T>(&self, edit: impl FnOnce(&mut Draft) -> T) -> Option<T> {
        let mut drafts = self.drafts.borrow_mut();
        drafts.0.get_mut(self.selected.borrow().as_str()).map(edit)
    }

    fn routine_at(&self, index: usize) -> Option<String> {
        let drafts = self.drafts.borrow();
        drafts.0.get_index(index).map(|(key, _)| key.clone())
    }

    fn position(&self, action_id: &str) -> Option<usize> {
        self.drafts.borrow().0.get_index_of(action_id)
    }

    fn refresh_choices(&self) {
        let labels: Vec<String> = {
            let drafts = self.drafts.borrow();
            drafts.0.values().map(|d| d.title().to_owned()).collect()
        };
        let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
        self.quietly(|| {
            self.lists.update(&labels);
            self.show_assignments();
            let chooser = &self.actions_page.chooser;
            select(chooser, self.position(&self.selected()));
        });
        self.update_limits(labels.len());
        self.refresh_ring_preview();
    }
}
