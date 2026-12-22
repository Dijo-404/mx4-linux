//! The editor of the ring and the Smart Actions.
//!
//! Editing never runs an action. Drafts hold incomplete input until the user saves; the whole
//! document is validated before it is written. Selecting another routine keeps every field of the
//! present one. What needs no widget is in `draft.rs`, and tested there.

#![allow(dead_code, unused_variables, reason = "skeleton")]

mod actions_page;
mod draft;
mod picker;
mod ring_page;
mod save;
mod steps;

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use adw::prelude::*;
use anyhow::Result;
use gtk::glib;
use mx4_core::config::{Config, DesktopConfigStore};

use crate::background::Worker;
use crate::controller::{Controller, EditorPage};

/// What the editor is opened with.
pub struct Options {
    pub parent: gtk::Window,
    pub store: DesktopConfigStore,
    /// For the integration row and to announce a saved document.
    pub controller: Weak<Controller>,
    pub page: EditorPage,
    /// The mouse button to edit.
    pub cid: Option<u16>,
    /// The application whose binding of that button is meant.
    pub context_app: Option<String>,
}

pub struct Editor {
    this: Weak<Self>,
    pub widget: adw::Window,
    store: DesktopConfigStore,
    controller: Weak<Controller>,
    /// Saves; file locks and fsync can wait indefinitely on a slow filesystem.
    worker: Worker,

    /// The edited document. Its actions are placeholders for the drafts, so that the shared
    /// assignment rules can work on it.
    config: RefCell<Config>,
    /// What the file held when the editor opened, or what it saved last.
    opened: RefCell<Config>,
    drafts: RefCell<draft::Drafts>,
    /// The key of the selected routine: its ID when the editor opened, not an edited one.
    selected: RefCell<String>,
    dirty: Cell<bool>,
    saving: Cell<bool>,
    /// Widgets are being filled, so their change handlers do nothing.
    loading: Cell<bool>,
    /// The next close needs no question.
    allow_close: Cell<bool>,
    close_dialog: RefCell<Option<adw::MessageDialog>>,
    compact: Cell<bool>,
    ring_page: ring_page::RingPage,
    actions_page: actions_page::ActionsPage,
}

/// Lets `glib::clone!` capture `self` weakly in methods that take `&self`.
impl glib::clone::Downgrade for Editor {
    type Weak = Weak<Self>;

    fn downgrade(&self) -> Self::Weak {
        self.this.clone()
    }
}

impl Editor {
    /// Show a modal editor. The caller keeps the `Rc` until the widget is hidden.
    pub fn present(options: Options) -> Result<Rc<Self>> {
        // SKELETON: an empty window.
        let config = options.store.read()?;
        let worker = Worker::new()?;
        let widget = adw::Window::builder()
            .title("Actions Ring and Smart Actions")
            .transient_for(&options.parent)
            .modal(true)
            .default_width(840)
            .default_height(760)
            .css_classes(["mx4-shell", "mx4-editor"])
            .build();
        let drafts = draft::Drafts::of(&config);
        let selected = drafts.first().unwrap_or_default().to_owned();
        let editor = Rc::new_cyclic(|this| Self {
            this: this.clone(),
            widget,
            store: options.store,
            controller: options.controller,
            worker,
            config: RefCell::new(config.clone()),
            opened: RefCell::new(config),
            drafts: RefCell::new(drafts),
            selected: RefCell::new(selected),
            dirty: Cell::default(),
            saving: Cell::default(),
            loading: Cell::default(),
            allow_close: Cell::default(),
            close_dialog: RefCell::default(),
            compact: Cell::default(),
            ring_page: ring_page::RingPage::default(),
            actions_page: actions_page::ActionsPage::default(),
        });
        editor.widget.present();
        Ok(editor)
    }

    pub fn visible(&self) -> bool {
        self.widget.is_visible()
    }

    /// It holds changes that are not saved.
    pub fn dirty(&self) -> bool {
        self.dirty.get()
    }

    /// It refuses to close until the save has finished.
    pub fn saving(&self) -> bool {
        self.saving.get()
    }

    /// Close, or ask about unsaved changes first. The question is [`Self::close_question`].
    pub fn close(&self) {
        self.widget.close();
    }

    /// The open question about unsaved changes, for a Quit that waits for its answer:
    /// connect to `response`, which is `confirm` to discard them.
    pub fn close_question(&self) -> Option<adw::MessageDialog> {
        self.close_dialog.borrow().clone()
    }

    /// Follow the controller's state.
    pub fn update_integration_status(&self) {
        crate::not_ported("Editor::update_integration_status");
    }

    /// Something was edited: enable Save and hide the last error.
    fn mark_dirty(&self) {
        self.dirty.set(true);
        todo!("agent editor: _mark_dirty")
    }

    /// Refill every list of routines after one was added, removed or assigned.
    fn refresh_choices(&self) {
        todo!("agent editor: _refresh_choices")
    }

    /// Fill the fields of the actions page with the selected draft.
    fn load_selected(&self) {
        todo!("agent editor: _load_selected")
    }
}
