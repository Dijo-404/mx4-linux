//! Saving in the background and closing with unsaved changes.

use adw::prelude::*;
use anyhow::Result;
use gtk::glib;
use mx4_core::config::{Config, validate_config};

use crate::widgets::Question;

use super::draft::{merge, reason};
use super::{Editor, show_alert};

impl Editor {
    pub(super) fn save(&self) {
        if self.saving.get() {
            return;
        }
        let candidate = match self.candidate() {
            Ok(candidate) => candidate,
            Err(message) => {
                show_alert(&self.error, &message);
                self.error.grab_focus();
                return;
            }
        };
        self.saving.set(true);
        self.stack.set_sensitive(false);
        self.save_button.set_sensitive(false);
        self.update_save_label();
        self.title.set_subtitle("Saving changes…");
        show_alert(&self.error, "");
        let (store, opened) = (self.store.clone(), self.opened.clone());
        self.worker.run(
            move || store.update(|document| merge(document, &candidate, &opened)),
            glib::clone!(
                #[weak(rename_to = editor)]
                self,
                move |result| editor.save_finished(result)
            ),
        );
    }

    /// The document to save. A routine that prevents it is shown.
    fn candidate(&self) -> Result<Config, String> {
        let result = self.drafts.borrow().candidate(&self.config.borrow());
        let candidate = result.map_err(|error| {
            self.select_routine(&error.action_id);
            self.stack.set_visible_child_name("actions");
            error.message
        })?;
        validate_config(&candidate).map_err(|error| reason(&error))?;
        Ok(candidate)
    }

    fn save_finished(&self, result: Result<Config>) {
        self.saving.set(false);
        self.stack.set_sensitive(true);
        self.update_save_label();
        if let Err(error) = result {
            self.save_button.set_sensitive(true);
            self.title.set_subtitle("Unsaved changes");
            show_alert(&self.error, &error.to_string());
            self.error.grab_focus();
            return;
        }
        self.dirty.set(false);
        self.title.set_subtitle("Changes saved");
        if let Some(controller) = self.controller.upgrade() {
            controller.saved();
        }
        self.allow_close.set(true);
        self.close();
    }

    /// Keep the window open while saving, and ask about unsaved changes.
    pub(super) fn close_requested(&self) -> glib::Propagation {
        if self.saving.get() {
            return glib::Propagation::Stop;
        }
        if self.allow_close.get() || !self.dirty.get() {
            return glib::Propagation::Proceed;
        }
        if self.close_question().is_none() {
            let question = Question {
                heading: "Discard unsaved changes?",
                body: "Your ring assignments and routines have not been saved.",
                cancel: "Keep editing",
                confirm: "Discard changes",
            };
            let dialog = self.ask(&question, |editor, confirmed| {
                editor.close_dialog.take();
                if confirmed {
                    editor.allow_close.set(true);
                    editor.close();
                }
            });
            self.close_dialog.replace(Some(dialog));
        }
        glib::Propagation::Stop
    }
}
