//! The step builder of the selected routine.

use adw::prelude::*;
use gtk::accessible::Property;
use gtk::glib;
use mx4_core::config::MAX_STEPS;

use crate::widgets::{button, selected};

use super::Editor;
use super::actions_page::{hint, text_of};
use super::draft::{StepForm, StepKind, Steps};

impl Editor {
    /// Change the fields of the selected routine, unless it is edited as JSON.
    fn edit_steps<T>(&self, edit: impl FnOnce(&mut Vec<StepForm>) -> Option<T>) -> Option<T> {
        self.edit_draft(|draft| match &mut draft.steps {
            Steps::Form(steps) => edit(steps),
            Steps::Json(_) => None,
        })
        .flatten()
    }

    /// Rebuild the rows of the steps, with one of them expanded.
    pub(super) fn render_steps(&self, expanded: Option<usize>) {
        let page = &self.actions_page;
        for row in page.step_rows.take() {
            page.steps.remove(&row);
        }
        let steps = self.edit_steps(|steps| Some(steps.clone()));
        let steps = steps.unwrap_or_default();
        page.steps.set_description(Some(if steps.is_empty() {
            "Add your first step below."
        } else {
            "Run from top to bottom. Expand a step to edit it."
        }));
        page.add_step.set_sensitive(steps.len() < MAX_STEPS);
        for (index, step) in steps.iter().enumerate() {
            let row = self.step_row(index, step, steps.len());
            page.steps.add(&row);
            row.set_expanded(expanded == Some(index));
            page.step_rows.borrow_mut().push(row);
        }
    }

    fn step_row(&self, index: usize, step: &StepForm, count: usize) -> adw::ExpanderRow {
        let number = index + 1;
        let row = adw::ExpanderRow::builder()
            .use_markup(false)
            .title(format!("{number}. {}", step.kind.name()))
            .subtitle(step.summary())
            .build();
        row.set_title_lines(2);
        row.set_subtitle_lines(1);
        let up = index.checked_sub(1);
        let down = Some(number).filter(|number| *number < count);
        for (icon, text, target, enabled) in [
            ("user-trash-symbolic", "Remove step", None, true),
            ("go-down-symbolic", "Move step down", down, down.is_some()),
            ("go-up-symbolic", "Move step up", up, up.is_some()),
        ] {
            let text = format!("{text}: step {number}");
            let button = button(
                &text,
                Some(icon),
                glib::clone!(
                    #[weak(rename_to = editor)]
                    self,
                    move || editor.move_step(index, target)
                ),
            );
            button.add_css_class("flat");
            button.set_sensitive(enabled);
            row.add_suffix(&button);
        }
        match step.kind {
            StepKind::Text => row.add_row(&self.text_field(index, &step.value, &row)),
            StepKind::Application => row.add_row(
                &adw::ActionRow::builder()
                    .use_markup(false)
                    .title("Installed application")
                    .subtitle(&step.value)
                    .subtitle_lines(0)
                    .build(),
            ),
            StepKind::Shortcut => {
                self.add_field(&row, "Keys, separated by +", index, step, |step| {
                    &mut step.value
                });
            }
            StepKind::Command => {
                self.add_field(&row, "Application and arguments", index, step, |step| {
                    &mut step.value
                });
            }
            StepKind::Delay => {
                self.add_field(
                    &row,
                    "Wait in milliseconds (0–30000)",
                    index,
                    step,
                    |step| &mut step.value,
                );
            }
            StepKind::Niri => {
                self.add_field(&row, "Niri action", index, step, |step| &mut step.value);
                self.add_field(&row, "Arguments (optional)", index, step, |step| {
                    &mut step.extra
                });
            }
        }
        if matches!(step.kind, StepKind::Application | StepKind::Command) {
            row.add_row(&self.application_chooser(index));
        }
        row.add_row(&hint(match step.kind {
            StepKind::Shortcut => {
                "For example: CTRL + SHIFT + S. Use Linux key names such as ENTER, F1 and SPACE."
            }
            StepKind::Command => {
                "For example: kitty --title \"My terminal\". Quote arguments with spaces; commands run directly."
            }
            StepKind::Application => {
                "Opens the installed application's desktop launcher when this routine runs."
            }
            StepKind::Text => {
                "Insert this text into the focused application. Line breaks are preserved."
            }
            StepKind::Delay => {
                "1000 milliseconds = 1 second. Keep waits short for responsive routines."
            }
            StepKind::Niri => {
                "For example: toggle-overview or focus-workspace-down. Requires Niri."
            }
        }));
        row
    }

    /// An entry for one field of a step.
    fn add_field(
        &self,
        row: &adw::ExpanderRow,
        title: &str,
        index: usize,
        step: &StepForm,
        field: fn(&mut StepForm) -> &mut String,
    ) {
        let entry = adw::EntryRow::builder()
            .title(title)
            .text(field(&mut step.clone()).as_str())
            .build();
        entry.connect_changed(glib::clone!(
            #[weak(rename_to = editor)]
            self,
            #[weak]
            row,
            move |entry| editor.step_changed(index, &row, field, entry.text().into())
        ));
        row.add_row(&entry);
    }

    fn text_field(&self, index: usize, text: &str, row: &adw::ExpanderRow) -> gtk::ScrolledWindow {
        let view = gtk::TextView::builder()
            .wrap_mode(gtk::WrapMode::WordChar)
            .accepts_tab(false)
            .top_margin(10)
            .bottom_margin(10)
            .left_margin(12)
            .right_margin(12)
            .tooltip_text("Text to insert, including line breaks")
            .build();
        let name = format!("Text to insert in step {}", index + 1);
        view.update_property(&[Property::Label(&name)]);
        let buffer = view.buffer();
        buffer.set_text(text);
        buffer.connect_changed(glib::clone!(
            #[weak(rename_to = editor)]
            self,
            #[weak]
            row,
            move |buffer| {
                editor.step_changed(index, &row, |step| &mut step.value, text_of(buffer));
            }
        ));
        gtk::ScrolledWindow::builder()
            .min_content_height(100)
            .child(&view)
            .build()
    }

    /// Replaces the step by one that opens an installed application.
    fn application_chooser(&self, index: usize) -> gtk::Box {
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .margin_start(12)
            .margin_end(12)
            .margin_top(12)
            .margin_bottom(12)
            .build();
        let container = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .visible(false)
            .build();
        let choose = button(
            "Choose application",
            None,
            glib::clone!(
                #[weak(rename_to = editor)]
                self,
                #[weak]
                container,
                move || editor.choose_step_application(Some(index), &container)
            ),
        );
        choose.set_halign(gtk::Align::Start);
        content.append(&choose);
        content.append(&container);
        content
    }

    fn step_changed(
        &self,
        index: usize,
        row: &adw::ExpanderRow,
        field: fn(&mut StepForm) -> &mut String,
        text: String,
    ) {
        let summary = self.edit_steps(|steps| {
            let step = steps.get_mut(index)?;
            *field(step) = text;
            Some(step.summary())
        });
        if let Some(summary) = summary {
            row.set_subtitle(&summary);
            self.mark_dirty();
            self.validate_selected();
        }
    }

    /// Move a step to another position, or remove it.
    fn move_step(&self, index: usize, target: Option<usize>) {
        self.edit_steps(|steps| {
            match target {
                Some(target) => steps.swap(index, target),
                None => drop(steps.remove(index)),
            }
            Some(())
        });
        self.steps_edited(target.unwrap_or(index));
    }

    fn steps_edited(&self, expanded: usize) {
        self.mark_dirty();
        self.render_steps(Some(expanded));
        self.validate_selected();
    }

    pub(super) fn add_step(&self) {
        let kind =
            selected(&self.actions_page.step_kind).and_then(|index| StepKind::ALL.get(index));
        match kind.and_then(|kind| kind.example()) {
            Some(step) => self.set_step(None, step),
            None => {
                self.choose_step_application(None, &self.actions_page.step_application_box);
            }
        }
    }

    /// Replace a step, or append one if there is room.
    fn set_step(&self, index: Option<usize>, step: StepForm) {
        let index = self.edit_steps(|steps| {
            let index = index.unwrap_or(steps.len());
            if let Some(place) = steps.get_mut(index) {
                *place = step;
            } else if index < MAX_STEPS {
                steps.push(step);
            } else {
                return None;
            }
            Some(index)
        });
        if let Some(index) = index {
            self.steps_edited(index);
        }
    }

    fn choose_step_application(&self, index: Option<usize>, container: &gtk::Box) {
        self.show_application_picker(container, move |editor, application| {
            let id = application.desktop_id.clone();
            editor.set_step(index, StepForm::new(StepKind::Application, id));
        });
    }
}
