use std::cell::RefCell;
use std::path::Path;

use adw::prelude::*;
use anyhow::{Result, bail, ensure};
use gtk::accessible::{Property, State};
use gtk::{glib, pango};
use mx4_core::config::{Action, MAX_ACTIONS, Step, valid_icon};
use serde_json::json;

use crate::ring_icons::{show_icon, shows_logo};
use crate::widgets::{Question, bounded_dropdown, label, selected, set_css_class};

use super::draft::{self, Field, StepKind, Steps};
use super::{Editor, Lists, alert, dropdown, page, show_alert};

pub(super) struct ActionsPage {
    pub page: gtk::Box,
    pub scroll: gtk::ScrolledWindow,
    pub chooser: gtk::DropDown,
    pub delete: gtk::Button,
    pub template: gtk::DropDown,
    pub create: gtk::Button,
    pub create_row: gtk::Box,
    pub application_box: gtk::Box,
    pub name: adw::EntryRow,
    pub id: adw::EntryRow,
    pub app: adw::EntryRow,
    pub logo: adw::ActionRow,
    pub logo_image: gtk::Image,
    pub choose_logo: gtk::Button,
    pub reset_logo: gtk::Button,
    pub details_error: gtk::Label,
    pub id_error: gtk::Label,
    pub advanced: adw::ExpanderRow,
    pub steps: adw::PreferencesGroup,
    pub step_rows: RefCell<Vec<adw::ExpanderRow>>,
    pub step_error: gtk::Label,
    pub step_kind: gtk::DropDown,
    pub add_step: gtk::Button,
    pub step_row: gtk::Box,
    pub step_application_box: gtk::Box,
    pub json_box: gtk::Box,
    pub json: gtk::TextBuffer,
    pub json_toggle: gtk::CheckButton,
}

impl ActionsPage {
    pub fn new(lists: &Lists) -> Self {
        let (page, scroll) = page();
        page.append(&label(
            "A routine runs one or more steps. Put it on a ring position or a mouse button in the \
             Actions Ring tab. Nothing runs while you edit.",
            Some("dim-label"),
        ));

        let routines = column(12);
        routines.append(&label("Routine", Some("heading")));
        let chooser = dropdown("Routine to edit", &lists.routines);
        chooser.set_hexpand(true);
        let delete = gtk::Button::builder()
            .icon_name("user-trash-symbolic")
            .tooltip_text("Delete selected routine")
            .build();
        delete.add_css_class("mx4-delete");
        delete.update_property(&[Property::Label("Delete selected routine")]);
        let chooser_row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        chooser_row.append(&chooser);
        chooser_row.append(&delete);
        routines.append(&chooser_row);
        let new_routine = label("New routine", Some("heading"));
        new_routine.set_margin_top(12);
        routines.append(&new_routine);
        let template = bounded_dropdown(&draft::TEMPLATES, "New routine template", 18);
        template.set_tooltip_text(Some("Starting point for a new routine"));
        let create = gtk::Button::builder()
            .label("Create")
            .valign(gtk::Align::Center)
            .tooltip_text("Create a routine from this template")
            .build();
        create.update_property(&[Property::Label("Create routine")]);
        let create_row = add_row(&template, &create);
        routines.append(&create_row);
        let application_box = column(12);
        application_box.set_visible(false);
        routines.append(&application_box);
        page.append(&routines);

        let details = adw::PreferencesGroup::builder()
            .title("Routine details")
            .description(
                "Leave the application empty to use the routine everywhere. To find the app ID of an \
                 open window, run niri msg focused-window.",
            )
            .build();
        let name = entry("Name", 80);
        let id = entry("Action ID", 64);
        let app = entry("Only in this application (app ID, optional)", 256);
        details.add(&name);
        details.add(&app);
        let logo = adw::ActionRow::builder()
            .use_markup(false)
            .title("Logo in the ring")
            .build();
        let logo_image = gtk::Image::builder().pixel_size(32).build();
        logo.add_prefix(&logo_image);
        let logo_button = |text: &str| {
            let button = gtk::Button::builder()
                .label(text)
                .valign(gtk::Align::Center)
                .build();
            logo.add_suffix(&button);
            button
        };
        let reset_logo = logo_button("Reset");
        reset_logo.update_property(&[Property::Label("Reset the logo")]);
        let choose_logo = logo_button("Choose picture");
        details.add(&logo);
        let details_error = alert();
        page.append(&with_error(&details, &details_error));

        let steps_section = column(12);
        let steps = adw::PreferencesGroup::builder().title("Steps").build();
        steps_section.append(&steps);
        let step_error = alert();
        steps_section.append(&step_error);
        let step_kind = bounded_dropdown(&StepKind::ALL.map(StepKind::name), "New step type", 18);
        step_kind.set_tooltip_text(Some("Type of step to add"));
        let add_step = gtk::Button::builder()
            .label("Add step")
            .valign(gtk::Align::Center)
            .build();
        let step_row = add_row(&step_kind, &add_step);
        steps_section.append(&step_row);
        let step_application_box = column(12);
        step_application_box.set_visible(false);
        steps_section.append(&step_application_box);
        page.append(&steps_section);

        let json_view = gtk::TextView::builder()
            .monospace(true)
            .wrap_mode(gtk::WrapMode::None)
            .accepts_tab(false)
            .left_margin(12)
            .right_margin(12)
            .top_margin(12)
            .bottom_margin(12)
            .build();
        json_view.update_property(&[Property::Label("Routine steps JSON")]);
        let json_box = column(8);
        json_box.set_visible(false);
        json_box.append(&label("Steps (JSON)", Some("heading")));
        json_box.append(
            &gtk::ScrolledWindow::builder()
                .min_content_height(230)
                .vexpand(true)
                .css_classes(["card"])
                .child(&json_view)
                .build(),
        );
        page.append(&json_box);

        let more = adw::PreferencesGroup::new();
        let json_toggle = gtk::CheckButton::builder()
            .valign(gtk::Align::Center)
            .build();
        json_toggle.update_property(&[Property::Label("Edit steps as JSON")]);
        let json_row = adw::ActionRow::builder()
            .use_markup(false)
            .title("Edit steps as JSON")
            .activatable_widget(&json_toggle)
            .build();
        json_row.add_suffix(&json_toggle);
        more.add(&json_row);
        let advanced = adw::ExpanderRow::builder()
            .use_markup(false)
            .title("Advanced routine settings")
            .build();
        advanced.add_row(&id);
        advanced.add_row(&hint(
            "The name of this routine in the settings file and in mx4-linux commands. Use \
             lowercase letters, numbers, hyphens and underscores.",
        ));
        more.add(&help());
        more.add(&advanced);
        let id_error = alert();
        page.append(&with_error(&more, &id_error));

        Self {
            page,
            scroll,
            chooser,
            delete,
            template,
            create,
            create_row,
            application_box,
            name,
            id,
            app,
            logo,
            logo_image,
            choose_logo,
            reset_logo,
            details_error,
            id_error,
            advanced,
            steps,
            step_rows: RefCell::default(),
            step_error,
            step_kind,
            add_step,
            step_row,
            step_application_box,
            json_box,
            json: json_view.buffer(),
            json_toggle,
        }
    }
}

fn column(spacing: i32) -> gtk::Box {
    gtk::Box::new(gtk::Orientation::Vertical, spacing)
}

fn with_error(group: &adw::PreferencesGroup, error: &gtk::Label) -> gtk::Box {
    let section = column(8);
    section.append(group);
    section.append(error);
    section
}

fn add_row(dropdown: &gtk::DropDown, button: &gtk::Button) -> gtk::Box {
    dropdown.set_hexpand(true);
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    row.append(dropdown);
    row.append(button);
    row
}

fn entry(title: &str, max_length: i32) -> adw::EntryRow {
    let entry = adw::EntryRow::builder().title(title).build();
    if let Some(text) = entry.delegate().and_downcast::<gtk::Text>() {
        text.set_max_length(max_length);
    }
    entry
}

fn mark_invalid(row: &impl IsA<gtk::Widget>, invalid: bool) {
    let row = row.upcast_ref::<gtk::Widget>();
    set_css_class(row, "error", invalid);
    if invalid {
        row.update_state(&[State::Invalid(gtk::AccessibleInvalidState::True)]);
    } else {
        row.reset_state(gtk::AccessibleState::Invalid);
    }
}

pub(super) fn hint(text: &str) -> adw::ActionRow {
    adw::ActionRow::builder()
        .use_markup(false)
        .subtitle(text)
        .subtitle_lines(0)
        .build()
}

fn help() -> adw::ExpanderRow {
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(10)
        .margin_end(4)
        .margin_top(12)
        .margin_bottom(12)
        .build();
    content.append(&label(
        "When you edit steps as JSON, write a list of steps like these:",
        Some("dim-label"),
    ));
    let examples = json!([
        {"type": "shortcut", "keys": ["CTRL", "SHIFT", "S"]},
        {"type": "command", "argv": ["kitty"]},
        {"type": "text", "text": "Hello"},
        {"type": "delay", "milliseconds": 500},
        {"type": "niri", "action": "focus-workspace-down", "args": []},
    ]);
    content.append(
        &gtk::Label::builder()
            .label(format!("{examples:#}"))
            .xalign(0.0)
            .selectable(true)
            .wrap(true)
            .wrap_mode(pango::WrapMode::WordChar)
            .max_width_chars(1)
            .margin_start(12)
            .margin_end(12)
            .margin_top(8)
            .margin_bottom(8)
            .css_classes(["monospace"])
            .build(),
    );
    content.append(&label(
        "Key names are CTRL, ALT, SHIFT, SUPER, ENTER, F1 and so on. Super, media, volume, \
         brightness and Print keys, and Alt+Tab, Alt+Grave and Alt+F4, work only after you run \
         mx4-linux setup keyboard-access in a terminal. A routine can have up to 64 steps. One \
         wait can take 30 seconds, all waits together 60 seconds.",
        Some("dim-label"),
    ));
    let row = adw::ExpanderRow::builder()
        .use_markup(false)
        .title("Step examples and help")
        .build();
    row.add_row(
        &gtk::ListBoxRow::builder()
            .child(&content)
            .activatable(false)
            .focusable(false)
            .build(),
    );
    row
}

impl Editor {
    pub(super) fn connect_actions_page(&self) {
        let page = &self.actions_page;
        page.chooser.connect_selected_notify(glib::clone!(
            #[weak(rename_to = editor)]
            self,
            move |chooser| {
                let index = selected(chooser);
                if !editor.loading.get()
                    && let Some(key) = index.and_then(|index| editor.routine_at(index))
                {
                    editor.selected.replace(key);
                    editor.load_selected();
                }
            }
        ));
        page.delete.connect_clicked(glib::clone!(
            #[weak(rename_to = editor)]
            self,
            move |_| {
                editor.delete_selected();
            }
        ));
        page.create.connect_clicked(glib::clone!(
            #[weak(rename_to = editor)]
            self,
            move |_| editor.add_routine()
        ));
        page.choose_logo.connect_clicked(glib::clone!(
            #[weak(rename_to = editor)]
            self,
            move |_| {
                let pictures = gtk::FileFilter::new();
                pictures.set_name(Some("Pictures"));
                pictures.add_pixbuf_formats();
                editor.choose_file("Choose a picture", Some(&pictures), |editor, path| {
                    editor.set_logo(Some(path.to_owned()));
                });
            }
        ));
        page.reset_logo.connect_clicked(glib::clone!(
            #[weak(rename_to = editor)]
            self,
            move |_| editor.set_logo(None)
        ));
        page.add_step.connect_clicked(glib::clone!(
            #[weak(rename_to = editor)]
            self,
            move |_| editor.add_step()
        ));
        for entry in [&page.name, &page.id, &page.app] {
            entry.connect_changed(glib::clone!(
                #[weak(rename_to = editor)]
                self,
                move |_| editor.details_changed()
            ));
        }
        page.json.connect_changed(glib::clone!(
            #[weak(rename_to = editor)]
            self,
            move |buffer| editor.json_changed(text_of(buffer))
        ));
        page.json_toggle.connect_toggled(glib::clone!(
            #[weak(rename_to = editor)]
            self,
            move |_| editor.toggle_json()
        ));
    }

    pub(super) fn select_routine(&self, key: &str) {
        self.selected.replace(key.to_owned());
        self.refresh_choices();
        self.load_selected();
    }

    pub(super) fn load_selected(&self) {
        let Some(draft) = self.draft() else {
            return;
        };
        let page = &self.actions_page;
        page.application_box.set_visible(false);
        self.quietly(|| {
            page.name.set_text(&draft.label);
            page.id.set_text(&draft.id);
            page.app.set_text(&draft.app_id);
        });
        self.show_steps(&draft.steps);
        self.validate_selected();
    }

    fn show_steps(&self, steps: &Steps) {
        let page = &self.actions_page;
        page.step_application_box.set_visible(false);
        let json = match steps {
            Steps::Form(_) => None,
            Steps::Json(text) => Some(text.as_str()),
        };
        self.quietly(|| {
            page.json.set_text(json.unwrap_or_default());
            page.json_toggle.set_active(json.is_some());
        });
        page.steps.set_visible(json.is_none());
        page.step_row.set_visible(json.is_none());
        page.json_box.set_visible(json.is_some());
        self.render_steps(None);
    }

    fn details_changed(&self) {
        if self.loading.get() {
            return;
        }
        let page = &self.actions_page;
        let (id, label) = (page.id.text(), page.name.text());
        let app_id = page.app.text();
        let renamed = self.edit_draft(|draft| {
            draft.id = id.into();
            draft.app_id = app_id.into();
            let before = std::mem::replace(&mut draft.label, label.into());
            before != draft.label
        });
        self.mark_dirty();
        if renamed == Some(true) {
            self.refresh_choices();
        }
        self.validate_selected();
    }

    fn json_changed(&self, text: String) {
        if self.loading.get() {
            return;
        }
        self.edit_draft(|draft| draft.steps = Steps::Json(text));
        self.mark_dirty();
        self.validate_selected();
    }

    pub(super) fn validate_selected(&self) -> bool {
        let page = &self.actions_page;
        let result = {
            let drafts = self.drafts.borrow();
            drafts.check(&self.config.borrow(), &self.selected.borrow())
        };
        let (failed, message) = match result {
            Ok(()) => (None, String::new()),
            Err((field, message)) => (Some(field), message),
        };
        let name = failed == Some(Field::Name);
        let id = failed == Some(Field::Id);
        let steps = matches!(failed, Some(Field::Steps | Field::Step(_)));
        for (shown, alert) in [
            (name, &page.details_error),
            (id, &page.id_error),
            (steps, &page.step_error),
        ] {
            show_alert(alert, if shown { &message } else { "" });
        }
        mark_invalid(&page.name, name);
        mark_invalid(&page.id, id);
        let rows = page.step_rows.borrow().clone();
        for (number, row) in (1..).zip(&rows) {
            mark_invalid(row, failed == Some(Field::Step(number)));
        }
        if id {
            page.advanced.set_expanded(true);
        }
        self.refresh_ring_preview();
        failed.is_none()
    }

    pub(super) fn set_logo(&self, icon: Option<String>) {
        if icon.as_deref().is_some_and(|icon| !valid_icon(icon)) {
            show_alert(&self.error, "The name of this picture cannot be saved.");
            return;
        }
        if let Some(action) = self.config.borrow_mut().actions.get_mut(&self.selected()) {
            action.icon = icon;
        }
        self.mark_dirty();
        self.refresh_ring_preview();
    }

    pub(super) fn show_logo(&self, action: &Action) {
        let page = &self.actions_page;
        show_icon(&page.logo_image, action, false);
        page.reset_logo.set_visible(action.icon.is_some());
        page.logo
            .set_subtitle(match (&action.icon, shows_logo(&page.logo_image)) {
                (Some(icon), _) if icon.starts_with('/') && !Path::new(icon).is_file() => {
                    "The picture cannot be found"
                }
                (Some(_), _) => "Chosen for this routine",
                (None, true) => "From the application",
                (None, false) => "A symbol for the first step",
            });
    }

    fn toggle_json(&self) {
        if self.loading.get() {
            return;
        }
        let toggle = &self.actions_page.json_toggle;
        let use_json = toggle.is_active();
        match self.converted_steps(use_json) {
            Ok(steps) => {
                self.edit_draft(|draft| draft.steps = steps.clone());
                self.show_steps(&steps);
                self.validate_selected();
            }
            Err(error) => {
                self.actions_page.step_application_box.set_visible(false);
                self.quietly(|| toggle.set_active(!use_json));
                show_alert(&self.actions_page.step_error, &error.to_string());
            }
        }
    }

    fn converted_steps(&self, use_json: bool) -> Result<Steps> {
        let steps = self.draft().map(|draft| draft.steps.value());
        let steps = steps.unwrap_or_else(|| Ok(json!([])))?;
        if use_json {
            return Ok(Steps::Json(format!("{steps:#}")));
        }
        ensure!(
            self.validate_selected(),
            "Fix the JSON before you go back to the list of steps."
        );
        let steps: Vec<Step> = serde_json::from_value(steps)?;
        let steps = Steps::of(&steps)?;
        if matches!(steps, Steps::Json(_)) {
            bail!(
                "This routine has steps that can only be edited as JSON (date, clipboard, pointer or \
                 local)."
            );
        }
        Ok(steps)
    }

    fn add_routine(&self) {
        let index = selected(&self.actions_page.template).unwrap_or(0);
        let Some((prefix, label, steps)) = draft::template(index) else {
            let container = &self.actions_page.application_box;
            self.show_application_picker(container, |editor, application| {
                editor.add_application(application, None);
            });
            self.offer_program(container, || None);
            return;
        };
        if self.add_draft(prefix, label, steps) {
            self.refresh_choices();
            self.load_selected();
            self.actions_page.name.grab_focus();
        }
    }

    pub(super) fn add_draft(&self, prefix: &str, label: &str, steps: Vec<Step>) -> bool {
        let result = {
            let mut drafts = self.drafts.borrow_mut();
            if drafts.0.len() >= MAX_ACTIONS {
                return false;
            }
            drafts.add(&mut self.config.borrow_mut(), prefix, label, steps)
        };
        match result {
            Ok(key) => {
                self.selected.replace(key);
                self.mark_dirty();
                true
            }
            Err(error) => {
                show_alert(&self.error, &error.to_string());
                false
            }
        }
    }

    pub(super) fn delete_selected(&self) -> Option<adw::AlertDialog> {
        let key = self.selected();
        let (fallback, label, replacement) = {
            let drafts = self.drafts.borrow();
            let fallback = drafts.fallback(&key)?.to_owned();
            let name = |key: &String| {
                let label = drafts.0.get(key).map(|draft| draft.label.clone());
                label.filter(|l| !l.is_empty()).unwrap_or(key.clone())
            };
            (fallback.clone(), name(&key), name(&fallback))
        };
        let question = Question {
            heading: &format!("Delete {label}?"),
            body: &format!(
                "Its ring positions will use {replacement}. Its button shortcuts and group \
                 entries will be removed. Changes apply when you save."
            ),
            cancel: "Cancel",
            confirm: "Delete routine",
        };
        Some(self.ask(&question, move |editor, confirmed| {
            if !confirmed {
                return;
            }
            editor.drafts.borrow_mut().0.shift_remove(&key);
            draft::remove_action(&mut editor.config.borrow_mut(), &key, &fallback);
            editor.mark_dirty();
            editor.select_routine(&fallback);
        }))
    }
}

pub(super) fn text_of(buffer: &gtk::TextBuffer) -> String {
    let (start, end) = buffer.bounds();
    buffer.text(&start, &end, true).into()
}
