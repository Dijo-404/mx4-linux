use std::fs;
use std::path::PathBuf;

use gtk::subclass::prelude::ObjectSubclassIsExt;
use mx4_core::config::{MAX_ACTIONS, Step, default_config};
use mx4_core::storage::file_lock;
use serde_json::{Value, json};
use tempfile::TempDir;

use super::draft::{StepForm, StepKind, Steps};
use super::ring_page::integration_button;
use super::*;
use crate::controller::Host;
use crate::setup::Setup;
use crate::testing::{application, gui, pump, pump_dialog};
use crate::window::Window;

struct Opened {
    editor: Rc<Editor>,
    parent: gtk::Window,
    directory: TempDir,
}

impl Drop for Opened {
    fn drop(&mut self) {
        self.editor.widget.destroy();
        self.parent.destroy();
    }
}

impl std::ops::Deref for Opened {
    type Target = Editor;

    fn deref(&self) -> &Editor {
        &self.editor
    }
}

fn open(fields: Value) -> Opened {
    let directory = tempfile::tempdir().unwrap();
    let store = DesktopConfigStore::new(directory.path().join("desktop.json"));
    let mut document = serde_json::to_value(default_config()).unwrap();
    for (key, value) in fields.as_object().unwrap() {
        document[key] = value.clone();
    }
    store.save(&Config::from_value(document).unwrap()).unwrap();
    let parent = gtk::Window::new();
    let editor = Editor::new(Options {
        parent: parent.clone(),
        store,
        controller: Weak::new(),
        can_enable: Box::new(|| true),
        applications: || {
            let application = |name: &str, desktop_id: &str, description: &str| Application {
                desktop_id: desktop_id.to_owned(),
                name: name.to_owned(),
                description: description.to_owned(),
                icon: None,
            };
            vec![
                application("Browser", "browser.desktop", "Visit the web"),
                application("Editor", "org.editor.desktop", "Edit code"),
            ]
        },
    })
    .unwrap();
    editor.show(EditorPage::Actions, None, None);
    Opened {
        editor,
        parent,
        directory,
    }
}

impl Opened {
    fn path(&self) -> PathBuf {
        self.directory.path().join("desktop.json")
    }

    fn saved(&self) -> Config {
        self.store.read().unwrap()
    }

    fn untouched(&self) -> bool {
        self.saved() == self.opened
    }

    fn result(&self) -> Config {
        let candidate = self.drafts.borrow().candidate(&self.config.borrow());
        let candidate = candidate.map_err(|error| error.message).unwrap();
        mx4_core::config::validate_config(&candidate).unwrap();
        candidate
    }

    fn choose(&self, dropdown: &gtk::DropDown, special: usize, action_id: &str) {
        select(dropdown, Some(self.position(action_id).unwrap() + special));
    }

    fn select(&self, action_id: &str) {
        self.choose(&self.actions_page.chooser, 0, action_id);
    }

    fn group(&self, position: usize, child: usize) -> &gtk::DropDown {
        &self.ring_page.groups[position].1[child].dropdown
    }

    fn button(&self, cid: u16) -> &gtk::DropDown {
        let mut buttons = self.ring_page.buttons.iter();
        &buttons
            .find(|(button, _)| *button == cid)
            .unwrap()
            .1
            .dropdown
    }

    fn field(&self, title: &str) -> adw::EntryRow {
        let steps = self.actions_page.steps.upcast_ref();
        let field = find(steps, &|entry: &adw::EntryRow| entry.title() == title);
        field.unwrap_or_else(|| panic!("no field {title}"))
    }

    fn form(&self) -> Vec<StepForm> {
        match self.draft().unwrap().steps {
            Steps::Form(steps) => steps,
            Steps::Json(text) => panic!("edited as JSON: {text}"),
        }
    }

    fn click(&self, name: &str) {
        click(self.widget.upcast_ref(), name);
    }

    fn press(&self, key: gdk::Key, modifiers: gdk::ModifierType) -> bool {
        self.key_pressed(key, modifiers) == glib::Propagation::Stop
    }

    fn shown_error(&self) -> Option<String> {
        self.error.get_visible().then(|| self.error.text().into())
    }

    fn step_error(&self) -> Option<String> {
        let error = &self.actions_page.step_error;
        error.get_visible().then(|| error.text().into())
    }
}

fn find<T: IsA<gtk::Widget>>(widget: &gtk::Widget, matches: &dyn Fn(&T) -> bool) -> Option<T> {
    let mut child = widget.first_child();
    while let Some(widget) = child {
        let found = widget.downcast_ref::<T>().filter(|widget| matches(widget));
        if let Some(found) = found.cloned().or_else(|| find(&widget, matches)) {
            return Some(found);
        }
        child = widget.next_sibling();
    }
    None
}

#[track_caller]
fn click(widget: &gtk::Widget, name: &str) {
    let named = |button: &gtk::Button| {
        button.label().is_some_and(|label| label == name)
            || button.tooltip_text().is_some_and(|text| text == name)
    };
    let button = find(widget, &named).unwrap_or_else(|| panic!("no button {name}"));
    assert!(button.is_sensitive(), "{name} is insensitive");
    button.emit_clicked();
}

fn applications(container: &gtk::Box) -> gtk::ListBox {
    find(container.upcast_ref(), &|_: &gtk::ListBox| true).unwrap()
}

fn activate(list: &gtk::ListBox, index: i32) {
    let row = list.row_at_index(index).unwrap();
    list.emit_by_name::<()>("row-activated", &[&row]);
}

fn is_marked_invalid(row: &impl IsA<gtk::Widget>) -> bool {
    row.has_css_class("error")
        && gtk::test_accessible_has_state(
            row.upcast_ref::<gtk::Widget>(),
            gtk::AccessibleState::Invalid,
        )
}

#[test]
#[ignore = "needs a display"]
fn incomplete_input_survives_another_routine_and_is_not_saved() {
    gui(|| {
        let editor = open(json!({}));
        let command = "kitty --title \"incomplete";
        editor.select("terminal");
        editor.field("Command").set_text(command);
        assert!(
            editor
                .step_error()
                .unwrap()
                .contains("Check the text and the quotes")
        );
        let marked = || {
            let rows = editor.actions_page.step_rows.borrow().clone();
            rows.iter().map(is_marked_invalid).collect::<Vec<_>>()
        };
        assert_eq!(marked(), [true]);
        editor.click("Add step");
        assert_eq!(marked(), [true, false]);
        editor.select("copy");
        assert_eq!(editor.step_error(), None);
        assert_eq!(marked(), [false]);
        editor.save();
        assert_eq!(editor.selected(), "terminal");
        let error = editor.shown_error().unwrap();
        assert!(error.starts_with("Cannot read steps for Terminal: Step 1: "));
        assert_eq!(editor.field("Command").text(), command);
        assert!(!editor.saving() && editor.dirty() && editor.untouched());
    });
}

#[test]
#[ignore = "needs a display"]
fn json_survives_another_routine_and_returns_to_the_builder() {
    gui(|| {
        let editor = open(json!({}));
        let page = &editor.actions_page;
        editor.select("copy");
        page.json_toggle.set_active(true);
        assert!(page.json_box.get_visible() && !page.steps.get_visible());
        assert!(!editor.dirty());
        page.json.set_text("[{");
        page.json_toggle.set_active(false);
        assert!(page.json_toggle.is_active());
        editor.select("paste");
        assert!(!page.json_toggle.is_active() && page.steps.get_visible());
        editor.select("copy");
        assert!(page.json_toggle.is_active());
        assert_eq!(actions_page::text_of(&page.json), "[{");

        page.json
            .set_text(r#"[{"type": "clipboard", "operation": "clear"}]"#);
        assert_eq!(editor.step_error(), None);
        page.json_toggle.set_active(false);
        assert!(page.json_toggle.is_active());
        let error = editor.step_error().unwrap();
        assert!(error.contains("can only be edited as JSON"));

        page.json
            .set_text(r#"[{"type": "text", "text": "First\nSecond"}]"#);
        page.json_toggle.set_active(false);
        assert!(!page.json_toggle.is_active() && !page.json_box.get_visible());
        assert_eq!(editor.form()[0].value, "First\nSecond");
    });
}

#[test]
#[ignore = "needs a display"]
fn steps_are_added_moved_and_removed_and_a_rename_is_saved_everywhere() {
    gui(|| {
        let editor = open(json!({"button_bindings": {"83": "copy"}}));
        let page = &editor.actions_page;
        editor.select("copy");
        select(&page.step_kind, Some(3));
        editor.click("Add step");
        assert!(page.step_rows.borrow()[1].is_expanded());
        editor.click("Move step up: step 2");
        assert!(page.step_rows.borrow()[0].is_expanded());
        let kinds = || {
            editor
                .form()
                .iter()
                .map(|step| step.kind)
                .collect::<Vec<_>>()
        };
        assert_eq!(kinds(), [StepKind::Delay, StepKind::Shortcut]);
        editor.field("Milliseconds (0–30000)").set_text("200");
        assert_eq!(page.step_rows.borrow()[0].subtitle(), "200 ms");
        editor.click("Remove step: step 1");
        assert_eq!(kinds(), [StepKind::Shortcut]);

        page.id.set_text("copy-selection");
        let expected = editor.result();
        assert_eq!(expected.ring[5], "copy-selection");
        assert_eq!(expected.button_bindings[&83], "copy-selection");
        assert_eq!(
            expected.actions["copy-selection"].steps,
            default_config().actions["copy"].steps
        );
        assert!(editor.save_button.is_sensitive() && editor.untouched());
        editor.save();
        pump(|| !editor.saving());
        assert_eq!(editor.saved(), expected);
        assert!(!editor.dirty() && !editor.visible());
    });
}

#[test]
#[ignore = "needs a display"]
fn a_routine_without_steps_or_a_name_cannot_be_saved() {
    gui(|| {
        let editor = open(json!({}));
        let page = &editor.actions_page;
        editor.select("copy");
        editor.click("Remove step: step 1");
        assert_eq!(
            editor.step_error().unwrap(),
            "action copy needs 1–64 steps."
        );
        editor.save();
        assert!(editor.shown_error().is_some() && !editor.saving());
        editor.click("Add step");
        assert_eq!((editor.step_error(), editor.shown_error()), (None, None));

        page.name.set_text("");
        assert!(is_marked_invalid(&page.name));
        let control = gdk::ModifierType::CONTROL_MASK;
        assert!(editor.press(gdk::Key::s, control));
        assert_eq!(page.name.text(), "");
        assert!(page.details_error.get_visible());
        assert_eq!(editor.shown_error().unwrap(), "Give this routine a name.");
        page.name.set_text("Copy selection");
        assert!(!is_marked_invalid(&page.name) && !page.details_error.get_visible());

        page.id.set_text("paste");
        assert!(is_marked_invalid(&page.id) && page.advanced.is_expanded());
        assert!(page.id_error.get_visible() && !page.details_error.get_visible());
        page.id.set_text("copy");
        let expected = editor.result();
        assert!(editor.press(gdk::Key::S, control));
        pump(|| !editor.saving());
        assert_eq!(editor.saved(), expected);
    });
}

#[test]
#[ignore = "needs a display"]
fn names_reach_the_preview_and_the_lists_without_losing_a_selection() {
    gui(|| {
        let editor =
            open(json!({"button_bindings": {"83": "copy"}, "ring_groups": {"2": ["copy"]}}));
        let label = |index: usize| editor.ring_page.preview.imp().slots[index].label.text();
        let (page, ring) = (&editor.actions_page, &editor.ring_page);
        assert!(!editor.dirty());
        editor.select("copy");
        assert!(!editor.dirty());
        page.name.set_text("Copy selection");
        assert_eq!(label(5), "Copy selection");
        for dropdown in [
            &page.chooser,
            &ring.positions[5].dropdown,
            editor.group(2, 0),
            editor.button(83),
        ] {
            let item = dropdown.selected_item().and_downcast::<gtk::StringObject>();
            assert_eq!(item.unwrap().string(), "Copy selection");
        }
        editor.click("Create a routine from this template");
        let added = editor.selected();
        assert_eq!(added, "shortcut-1");
        page.name.set_text("My shortcut");
        editor.choose(&ring.positions[0].dropdown, 0, &added);
        assert_eq!(
            (label(0).as_str(), ring.preview.selected()),
            ("My shortcut", Some(0))
        );
        editor.choose(editor.button(86), 2, &added);
        let result = editor.result();
        assert_eq!(result.button_bindings[&86], added);
        assert_eq!(
            result.actions[&added].steps,
            default_config().actions["copy"].steps
        );
        assert!(editor.untouched());
    });
}

#[test]
#[ignore = "needs a display"]
fn groups_keep_their_order_without_gaps_or_repeats() {
    gui(|| {
        let editor = open(json!({"ring_groups": {"7": ["paste", "copy"]}}));
        let (copy, paste) = (editor.position("copy"), editor.position("paste"));
        let shown = |position: usize| -> Vec<Option<usize>> {
            let choices = editor.ring_page.groups[position].1.iter();
            choices
                .map(|choice| crate::widgets::selected(&choice.dropdown)?.checked_sub(1))
                .collect()
        };
        let groups = || json!(editor.config.borrow().ring_groups);
        let nested = editor.ring_page.groups[0].0.parent().unwrap();
        let all = nested.ancestor(adw::ExpanderRow::static_type()).unwrap();
        assert!(!all.downcast::<adw::ExpanderRow>().unwrap().is_expanded());
        assert!(!editor.dirty());
        assert_eq!(shown(7), [paste, copy, None, None, None, None]);

        editor.choose(editor.group(2, 0), 1, "copy");
        editor.choose(editor.group(2, 2), 1, "paste");
        assert_eq!(
            groups(),
            json!({"7": ["paste", "copy"], "2": ["copy", "paste"]})
        );
        assert_eq!(shown(2), [copy, paste, None, None, None, None]);
        let subtitle = editor.ring_page.groups[2].0.subtitle();
        assert_eq!(subtitle, "Opens 2 actions");

        editor.choose(editor.group(2, 4), 1, "copy");
        assert_eq!(shown(2), [copy, paste, None, None, None, None]);
        assert!(
            editor
                .shown_error()
                .unwrap()
                .contains("already in the group")
        );

        select(editor.group(2, 0), Some(0));
        assert_eq!(shown(2), [paste, None, None, None, None, None]);
        assert_eq!(editor.shown_error(), None);
        select(editor.group(2, 0), Some(0));
        assert_eq!(groups(), json!({"7": ["paste", "copy"]}));
        assert_eq!(editor.config.borrow().ring[2], default_config().ring[2]);
    });
}

#[test]
#[ignore = "needs a display"]
fn one_button_opens_the_ring_and_the_others_run_routines() {
    gui(|| {
        let editor = open(json!({}));
        let page = &editor.ring_page;
        let config = || editor.config.borrow().clone();
        assert_eq!(page.buttons.len(), 6);
        assert_eq!(editor.button(416).selected(), 1);
        editor.choose(editor.button(416), 2, "copy");
        assert_eq!(config().ring_button, None);
        assert_eq!(config().button_bindings[&416], "copy");
        let subtitle = page.trigger.subtitle().unwrap();
        assert_eq!(subtitle, "No button · set one in Button shortcuts");
        assert!(page.intro.text().contains("Set one to Show Actions Ring"));

        select(editor.button(83), Some(1));
        select(editor.button(86), Some(1));
        assert_eq!(config().ring_button, Some(86));
        assert_eq!(json!(config().button_bindings), json!({"416": "copy"}));
        assert_eq!(editor.button(83).selected(), 0);
        let subtitle = page.trigger.subtitle().unwrap();
        assert!(subtitle.starts_with("Forward button"));
        assert!(page.intro.text().contains("Press the forward button, then"));
        select(editor.button(416), Some(0));
        assert!(config().button_bindings.is_empty());
        page.haptics.set_active(false);
        assert!(!editor.result().haptic_feedback);
    });
}

#[test]
#[ignore = "needs a display"]
fn a_general_profile_is_mentioned_where_it_matters() {
    gui(|| {
        let profiles = |app_id: &str| {
            let ring = default_config().ring;
            json!({
                "active_profiles": {app_id: "p"},
                "assignment_profiles": {"p": {
                    "label": "P", "app_id": app_id, "ring": ring, "button_bindings": {},
                }},
            })
        };
        for (fields, start, switching) in [
            (json!({}), "Used in every app.", false),
            (profiles("kitty"), "Used in every app.", true),
            (
                profiles("*"),
                "A General assignment profile is active",
                false,
            ),
        ] {
            let editor = open(fields);
            let row = &editor.ring_page.trigger;
            let group = row.ancestor(adw::PreferencesGroup::static_type());
            let group = group.and_downcast::<adw::PreferencesGroup>().unwrap();
            let description = group.description().unwrap();
            assert!(description.starts_with(start), "{description}");
            assert_eq!(description.contains("switch from General"), switching);
        }
    });
}

#[test]
#[ignore = "needs a display"]
fn deleting_asks_first_and_makes_room_at_the_limit() {
    gui(|| {
        let editor = open(json!({"button_bindings": {"83": "copy"}}));
        while editor.drafts.borrow().0.len() < MAX_ACTIONS {
            let steps = vec![Step::Delay { milliseconds: 0 }];
            assert!(editor.add_draft("extra", "Extra", steps));
        }
        assert!(!editor.add_draft("extra", "Extra", Vec::new()));
        editor.refresh_choices();
        let (page, ring) = (&editor.actions_page, &editor.ring_page);
        assert!(!page.create.is_sensitive() && !ring.add_application.is_sensitive());
        editor.select("copy");
        let answer = |response: &str| {
            let dialog = editor.delete_selected().unwrap();
            assert_eq!(dialog.heading().unwrap(), "Delete Copy?");
            assert!(dialog.body().contains("will use Overview."));
            dialog.emit_by_name::<()>("response", &[&response]);
            dialog.force_close();
        };
        answer("cancel");
        assert!(editor.position("copy").is_some());
        answer("confirm");
        assert_eq!(editor.selected(), "overview");
        assert_eq!(page.chooser.selected(), 0);
        assert!(page.create.is_sensitive());
        let application = &(editor.applications)()[1];
        editor.add_application(application, Some(0));
        let result = editor.result();
        assert_eq!(result.actions.len(), MAX_ACTIONS);
        assert_eq!(result.ring[5], "overview");
        assert!(result.button_bindings.is_empty());
        assert_eq!(result.ring[0], "application-1");
        assert!(editor.untouched());
    });
}

#[test]
#[ignore = "needs a display"]
fn the_window_stays_responsive_and_closed_to_edits_while_saving() {
    gui(|| {
        let editor = open(json!({}));
        editor.select("copy");
        editor.actions_page.name.set_text("Copy selection");
        let expected = editor.result();
        let lock = file_lock(&editor.path().with_extension("json.lock"), true).unwrap();
        editor.save();
        assert!(editor.saving() && editor.dirty());
        assert!(!editor.stack.is_sensitive() && !editor.save_button.is_sensitive());
        assert_eq!(editor.save_button.label().unwrap(), "Saving…");
        editor.close();
        assert!(editor.press(gdk::Key::Escape, gdk::ModifierType::empty()));
        editor.save();
        assert!(editor.visible() && editor.close_question().is_none());
        let pulse = Rc::new(Cell::new(false));
        let beat = pulse.clone();
        glib::idle_add_local_once(move || beat.set(true));
        pump(|| pulse.get());
        assert!(editor.saving() && editor.untouched());
        drop(lock);
        pump(|| !editor.saving());
        assert_eq!(editor.saved(), expected);
        assert!(!editor.dirty() && !editor.visible());
    });
}

#[test]
#[ignore = "needs a display"]
fn a_failed_save_keeps_the_drafts_and_can_be_repeated() {
    gui(|| {
        let editor = open(json!({}));
        editor.select("copy");
        editor.actions_page.name.set_text("Copy selection");
        let (path, drafts) = (editor.path(), editor.drafts.borrow().clone());
        fs::write(&path, "broken").unwrap();
        editor.save();
        pump(|| !editor.saving());
        let error = editor.shown_error().unwrap();
        assert!(error.starts_with("Cannot read "), "{error}");
        assert!(editor.dirty() && editor.visible());
        assert!(editor.stack.is_sensitive() && editor.save_button.is_sensitive());
        assert_eq!(*editor.drafts.borrow(), drafts);
        assert_eq!(fs::read_to_string(&path).unwrap(), "broken");

        let mut latest = default_config();
        latest.adapt_to_app = Some(false);
        fs::write(&path, serde_json::to_string(&latest).unwrap()).unwrap();
        editor.save();
        pump(|| !editor.saving());
        let saved = editor.saved();
        assert_eq!(saved.adapt_to_app, Some(false));
        assert_eq!(saved.actions["copy"].label, "Copy selection");
    });
}

#[test]
#[ignore = "needs a display"]
fn unsaved_changes_are_only_discarded_after_a_question() {
    gui(|| {
        let editor = open(json!({}));
        editor.ring_page.haptics.set_active(false);
        editor.close();
        let question = editor.close_question().unwrap();
        pump_dialog(&question);
        click(question.upcast_ref(), "Keep editing");
        pump(|| editor.close_question().is_none());
        assert!(editor.visible() && editor.dirty());
        editor.close();
        pump_dialog(&editor.close_question().unwrap());
        editor.close();
        pump(|| editor.close_question().is_none());
        assert!(editor.visible() && editor.dirty());
        editor.close();
        let question = editor.close_question().unwrap();
        pump_dialog(&question);
        click(question.upcast_ref(), "Discard changes");
        pump(|| !editor.visible());
        assert!(editor.untouched());
    });
}

#[test]
#[ignore = "needs a display"]
fn applications_are_found_by_name_id_and_description() {
    gui(|| {
        let editor = open(json!({"ring_groups": {"2": ["copy"], "5": ["paste"]}}));
        let ring = &editor.ring_page;
        let row = ring
            .application_box
            .ancestor(adw::PreferencesRow::static_type());
        let row = row.unwrap();
        editor.show(EditorPage::Ring, None, None);
        assert!(!row.get_visible());
        ring.preview.select(2);
        ring.add_application.emit_clicked();
        assert!(row.get_visible());
        let list = applications(&ring.application_box);
        let search = find(
            ring.application_box.upcast_ref(),
            &|entry: &gtk::SearchEntry| {
                entry
                    .placeholder_text()
                    .is_some_and(|text| text == "Search installed applications")
            },
        );
        let search = search.unwrap();
        let shown = || [0, 1].map(|index| list.row_at_index(index).unwrap().is_child_visible());
        for (query, expected) in [
            (" edit CODE", [false, true]),
            ("browser.desk", [true, false]),
            ("", [true, true]),
        ] {
            search.set_text(query);
            search.emit_by_name::<()>("search-changed", &[]);
            assert_eq!(shown(), expected, "{query}");
        }
        search.set_text("unavailable");
        search.emit_by_name::<()>("search-changed", &[]);
        let scroll = list.ancestor(gtk::ScrolledWindow::static_type()).unwrap();
        assert!(!scroll.get_visible() && !editor.dirty());

        activate(&list, 1);
        assert_eq!(editor.config.borrow().ring[2], "application-1");
        let groups = json!(editor.config.borrow().ring_groups);
        assert_eq!(groups, json!({"5": ["paste"]}));
        assert_eq!(
            ring.application_notice.text(),
            "Editor assigned to right. Save changes to use it. Its name and logo are in Smart Actions."
        );
        assert!(row.get_visible() && !ring.application_box.get_visible());
        assert_eq!(
            editor.result().actions["application-1"].steps,
            [Step::Application {
                desktop_id: "org.editor.desktop".to_owned()
            }]
        );
    });
}

#[test]
#[ignore = "needs a display"]
fn escape_closes_the_application_list_before_the_editor() {
    gui(|| {
        let editor = open(json!({}));
        let page = &editor.actions_page;
        let none = gdk::ModifierType::empty();
        assert!(!editor.press(gdk::Key::s, none));
        let before = editor.drafts.borrow().clone();
        select(&page.template, Some(1));
        page.create.grab_focus();
        page.create.emit_clicked();
        assert!(page.application_box.get_visible());
        assert!(editor.press(gdk::Key::Escape, none));
        assert!(!page.application_box.get_visible() && editor.visible());
        assert!(page.create.is_focus());
        page.create.emit_clicked();
        let search = find(
            page.application_box.upcast_ref(),
            &|_: &gtk::SearchEntry| true,
        );
        search.unwrap().emit_by_name::<()>("stop-search", &[]);
        assert!(!page.application_box.get_visible() && editor.visible());
        assert!(*editor.drafts.borrow() == before && !editor.dirty());
        assert!(editor.press(gdk::Key::Escape, none));
        assert!(!editor.visible());
    });
}

#[test]
#[ignore = "needs a display"]
fn a_chosen_application_changes_only_the_step_it_was_asked_for() {
    gui(|| {
        let editor = open(json!({}));
        let page = &editor.actions_page;
        editor.select("terminal");
        let incomplete = "kitty \"incomplete";
        editor.field("Command").set_text(incomplete);
        select(&page.step_kind, Some(5));
        editor.click("Add step");
        activate(&applications(&page.step_application_box), 1);
        let form = editor.form();
        assert_eq!(form[0].value, incomplete);
        let id = "org.editor.desktop".to_owned();
        assert_eq!(form[1], StepForm::new(StepKind::Application, id));
        assert!(editor.step_error().is_some());

        editor.click("Choose application");
        let container = editor.picker.borrow().as_ref().unwrap().0.clone();
        activate(&applications(&container), 0);
        assert_eq!(editor.form()[0].value, "browser.desktop");
        assert_eq!(editor.step_error(), None);
    });
}

#[test]
#[ignore = "needs a display"]
fn a_late_choice_of_an_application_is_ignored() {
    gui(|| {
        let editor = open(json!({}));
        let page = &editor.actions_page;
        select(&page.step_kind, Some(5));
        type Leave = fn(&Opened);
        let leaves: [Leave; 3] = [
            |editor| editor.select("paste"),
            |editor| {
                editor.actions_page.json_toggle.set_active(true);
                editor.actions_page.json_toggle.set_active(false);
            },
            |editor| editor.click("Remove step: step 1"),
        ];
        for (number, leave) in leaves.into_iter().enumerate() {
            editor.select("terminal");
            editor.click(if number == 2 {
                "Choose application"
            } else {
                "Add step"
            });
            let container = editor.picker.borrow().as_ref().unwrap().0.clone();
            let list = applications(&container);
            leave(&editor);
            let before = editor.drafts.borrow().clone();
            activate(&list, 0);
            assert!(*editor.drafts.borrow() == before);
        }
    });
}

#[test]
#[ignore = "needs a display"]
fn it_opens_at_the_button_or_at_the_routine_that_it_runs() {
    gui(|| {
        let editor = open(json!({
            "button_bindings": {"83": "copy"},
            "active_profiles": {"kitty": "term"},
            "assignment_profiles": {"term": {
                "label": "Term", "app_id": "kitty", "ring": default_config().ring,
                "button_bindings": {"83": "paste"},
            }},
        }));
        for (app, routine) in [(Some("kitty"), "paste"), (None, "copy")] {
            editor.show(EditorPage::Actions, Some(83), app);
            assert_eq!(editor.selected(), routine);
            assert_eq!(
                editor.actions_page.name.text(),
                editor.draft().unwrap().label
            );
        }
        assert_eq!(editor.title.subtitle(), "General · Back button");
        editor.show(EditorPage::Ring, Some(83), None);
        assert!(editor.ring_page.shortcuts.is_expanded() && !editor.dirty());
        let focus = gtk::prelude::GtkWindowExt::focus(&editor.widget).unwrap();
        assert!(focus.is_ancestor(editor.button(83)));

        let editor = open(json!({
            "button_bindings": {"83": "copy"},
            "active_profiles": {"*": "all"},
            "assignment_profiles": {"all": {
                "label": "All", "app_id": "*", "ring": default_config().ring,
                "button_bindings": {"83": "paste"},
            }},
        }));
        editor.show(EditorPage::Actions, Some(83), None);
        assert_eq!(editor.selected(), "paste");
    });
}

#[test]
#[ignore = "needs a display"]
fn an_application_is_edited_without_touching_the_others() {
    gui(|| {
        let editor = open(json!({
            "active_profiles": {"kitty": "term"},
            "assignment_profiles": {"term": {
                "label": "Term", "app_id": "kitty", "ring": default_config().ring,
                "button_bindings": {"83": "paste"}, "ring_groups": {"3": ["copy"]},
            }},
        }));
        let ring = &editor.ring_page;
        editor.show(EditorPage::Ring, None, Some("kitty"));
        assert_eq!(editor.title.subtitle(), "kitty");
        assert!(ring.intro.text().contains("only in kitty"));
        assert_eq!(ring.group.title(), "Ring positions for kitty");
        assert_eq!(Some(editor.button(83).selected() as usize), {
            editor.position("paste").map(|index| index + 2)
        });
        assert_eq!(ring.groups[3].0.subtitle(), "Opens 1 action");
        assert!(!editor.dirty());

        editor.choose(&ring.positions[0].dropdown, 0, "copy");
        editor.choose(editor.group(3, 1), 1, "paste");
        select(editor.button(86), Some(1));
        editor.add_application(&(editor.applications)()[0], Some(1));
        let slot = &ring.preview.imp().slots[1];
        assert_eq!(slot.label.text(), "Browser");
        let mut result = editor.result();
        let profile = result.assignment_profiles.take().unwrap()["term"].clone();
        assert_eq!(profile.ring[..2], ["copy", "application-1"]);
        assert_eq!(json!(profile.ring_groups), json!({"3": ["copy", "paste"]}));
        assert_eq!(profile.ring_button, Some(Some(86)));
        let root = default_config();
        assert_eq!(result.ring, root.ring);
        assert_eq!(result.ring_button, root.ring_button);
        assert!(result.button_bindings.is_empty() && result.ring_groups.is_none());

        editor.show(EditorPage::Ring, None, None);
        assert_eq!(ring.group.title(), "Ring positions");
        assert_eq!(editor.button(83).selected(), 0);
        assert_eq!(slot.label.text(), "Screenshot");
        editor.show(EditorPage::Ring, None, Some("without a profile"));
        assert_eq!(ring.group.title(), "Ring positions");
    });
}

#[test]
#[ignore = "needs a display"]
fn styled_widgets_keep_the_classes_of_gtk() {
    gui(|| {
        let editor = open(json!({}));
        let widgets: [(&gtk::Widget, &str, &str); 3] = [
            (editor.widget.upcast_ref(), "background", "mx4-editor"),
            (
                editor.save_button.upcast_ref(),
                "text-button",
                "suggested-action",
            ),
            (
                editor.actions_page.delete.upcast_ref(),
                "image-button",
                "mx4-delete",
            ),
        ];
        for (widget, native, own) in widgets {
            assert!(widget.has_css_class(native), "{native}");
            assert!(widget.has_css_class(own), "{own}");
        }
    });
}

#[test]
#[ignore = "needs a display"]
fn the_details_of_a_routine_have_a_maximum_length() {
    gui(|| {
        let editor = open(json!({}));
        let page = &editor.actions_page;
        for (entry, length) in [(&page.name, 80), (&page.id, 64), (&page.app, 256)] {
            entry.set_text(&"x".repeat(300));
            assert_eq!(entry.text().len(), length);
        }
    });
}

#[test]
#[ignore = "needs a display"]
fn a_narrow_window_puts_controls_below_their_names() {
    gui(|| {
        let editor = open(json!({}));
        let choice = &editor.ring_page.positions[0];
        for (compact, orientation, title) in [
            (true, gtk::Orientation::Vertical, "Edit actions"),
            (false, gtk::Orientation::Horizontal, TITLE),
        ] {
            editor.set_compact(compact);
            assert_eq!(choice.row.body.orientation(), orientation);
            assert_eq!(editor.actions_page.step_row.orientation(), orientation);
            assert_eq!(choice.dropdown.hexpands(), compact);
            assert_eq!(editor.title.title(), title);
        }
    });
}

#[test]
#[ignore = "needs a display"]
fn it_follows_the_theme_and_reduced_motion_until_it_is_gone() {
    gui(|| {
        let editor = open(json!({}));
        let style = adw::StyleManager::default();
        let settings = gtk::Settings::default().unwrap();
        let scheme = style.color_scheme();
        style.set_color_scheme(adw::ColorScheme::ForceLight);
        assert!(editor.widget.has_css_class("mx4-light"));
        style.set_color_scheme(adw::ColorScheme::ForceDark);
        assert!(!editor.widget.has_css_class("mx4-light"));
        settings.set_gtk_enable_animations(false);
        assert_eq!(editor.stack.transition_duration(), 0);
        assert!(editor.widget.has_css_class("reduced-motion"));
        settings.set_gtk_enable_animations(true);
        assert!(editor.stack.transition_duration() > 0);
        style.set_color_scheme(scheme);

        let handlers = editor.global_handlers.borrow();
        assert_eq!(handlers.len(), 2);
        drop(handlers);
        let (weak, widget) = (Rc::downgrade(&editor.editor), editor.widget.downgrade());
        editor.close();
        drop(editor);
        assert!(weak.upgrade().is_none());
        pump(|| widget.upgrade().is_none());
    });
}

#[test]
#[ignore = "needs a display"]
fn the_save_button_is_filled_in_both_themes() {
    gui(|| {
        let window = Window::new(&application(), Setup::demo().unwrap()).unwrap();
        pump(|| !window.busy());
        let style = adw::StyleManager::default();
        for scheme in [adw::ColorScheme::ForceLight, adw::ColorScheme::ForceDark] {
            style.set_color_scheme(scheme);
            let editor = open(json!({}));
            let button = &editor.save_button;
            button.set_sensitive(true);
            pump(|| button.width() > 0);
            let (width, height) = (button.width(), button.height());
            let snapshot = gtk::Snapshot::new();
            let paintable = gtk::WidgetPaintable::new(Some(button));
            paintable.snapshot(&snapshot, width.into(), height.into());
            let renderer = button.native().unwrap().renderer().unwrap();
            let texture = renderer.render_texture(snapshot.to_node().unwrap(), None);
            let mut pixels = vec![0; (texture.width() * texture.height() * 4) as usize];
            let stride = texture.width() as usize * 4;
            texture.download(&mut pixels, stride);
            let inside = texture.height() as usize / 2 * stride + 4 * 4;
            assert_eq!(pixels[inside + 3], 255, "{scheme:?}");
        }
        window.request_quit(true);
    });
}

#[test]
#[ignore = "needs a display"]
fn the_window_owns_one_editor_and_forgets_it_when_it_closes() {
    gui(|| {
        let window = Window::new(&application(), Setup::demo().unwrap()).unwrap();
        window.widget.present();
        pump(|| !window.busy());
        let editors = || -> Vec<gtk::Window> {
            gtk::Window::list_toplevels()
                .into_iter()
                .filter_map(|widget| widget.downcast::<gtk::Window>().ok())
                .filter(|other| other.is_visible() && other.has_css_class("mx4-editor"))
                .collect()
        };
        window.open_editor(None, EditorPage::Ring).unwrap();
        window.open_editor(Some(83), EditorPage::Actions).unwrap();
        assert_eq!(editors().len(), 1);
        let editor = editors().remove(0);
        let enable = find(editor.upcast_ref(), &|button: &gtk::Button| {
            button.label().is_some_and(|label| label == "Enable")
        });
        assert!(!enable.unwrap().is_sensitive());
        let name = find(editor.upcast_ref(), &|entry: &adw::EntryRow| {
            entry.title() == "Name"
        });
        name.unwrap().set_text("All windows");
        click(editor.upcast_ref(), "Save changes");
        let weak = editor.downgrade();
        drop(editor);
        pump(|| editors().is_empty());
        let config = window.controller.config().unwrap();
        assert_eq!(config.actions["overview"].label, "All windows");
        pump(|| weak.upgrade().is_none());
        window.request_quit(true);
    });
}

#[test]
fn integration_can_be_retried_and_disabled_when_that_is_possible() {
    for ((active, starting, stopping, can_enable), (label, sensitive)) in [
        ((false, false, false, true), ("Enable", true)),
        ((false, false, false, false), ("Enable", false)),
        ((false, true, false, true), ("Enable", false)),
        ((false, false, true, true), ("Enable", false)),
        ((true, false, false, false), ("Disable", true)),
        ((true, true, false, false), ("Disable", true)),
        ((true, false, true, true), ("Disable", false)),
    ] {
        let (shown, _, enabled) = integration_button(active, starting, stopping, can_enable);
        assert_eq!((shown, enabled), (label, sensitive));
    }
}

#[test]
#[ignore = "needs a display"]
fn a_program_file_and_its_logo_are_saved_for_the_ring() {
    gui(|| {
        use std::os::unix::fs::PermissionsExt;
        let editor = open(json!({}));
        let page = &editor.actions_page;
        let directory = tempfile::tempdir().unwrap();
        let program = directory.path().join("My App.AppImage");
        fs::write(&program, "").unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o600)).unwrap();
        let program_path = program.to_str().unwrap();
        let launcher = directory.path().join("Browser.desktop");
        fs::write(&launcher, "").unwrap();
        fs::set_permissions(&launcher, fs::Permissions::from_mode(0o700)).unwrap();
        editor.ring_page.add_application.emit_clicked();
        let picker = &editor.ring_page.application_box;
        editor.add_program(launcher.to_str().unwrap(), Some(3));
        assert!(editor.error.text().contains("from the list") && !editor.dirty());
        for refused in [program_path, directory.path().to_str().unwrap()] {
            editor.add_program(refused, Some(3));
            assert!(editor.error.text().contains("not a program"), "{refused}");
            assert!(!editor.dirty() && picker.get_visible());
        }
        fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
        editor.add_program(program_path, Some(3));
        assert!(!picker.get_visible());
        assert_eq!(editor.config.borrow().ring[3], "application-1");
        assert_eq!(page.name.text(), "My App");
        assert!(!page.reset_logo.get_visible());
        assert_eq!(page.logo.subtitle().unwrap(), "A symbol for the first step");

        let logo = directory.path().join("logo.svg");
        fs::write(&logo, "<svg xmlns='http://www.w3.org/2000/svg'/>").unwrap();
        let logo = logo.to_str().unwrap();
        editor.set_logo(Some(logo.to_owned()));
        assert!(page.reset_logo.get_visible());
        assert_eq!(page.logo.subtitle().unwrap(), "Chosen for this routine");
        editor.set_logo(Some("/nowhere/logo.svg".to_owned()));
        assert_eq!(page.logo.subtitle().unwrap(), "The picture cannot be found");
        editor.set_logo(Some(logo.to_owned()));
        editor.save();
        pump(|| !editor.saving());
        let saved = editor.saved();
        let action = &saved.actions["application-1"];
        assert_eq!(action.icon.as_deref(), Some(logo));
        let argv = vec![program_path.to_owned()];
        assert_eq!(action.steps, [Step::Command { argv }]);

        editor.show(EditorPage::Actions, None, None);
        editor.select("application-1");
        page.reset_logo.emit_clicked();
        assert!(editor.dirty() && !page.reset_logo.get_visible());
        assert_eq!(editor.result().actions["application-1"].icon, None);
    });
}

#[test]
#[ignore = "needs a display"]
fn only_a_new_application_can_be_a_program_file() {
    gui(|| {
        let editor = open(json!({}));
        let offered = |container: &gtk::Box| {
            let choose =
                |button: &gtk::Button| button.label().as_deref() == Some("Choose a program file");
            find(container.upcast_ref(), &choose).is_some()
        };
        editor.ring_page.add_application.emit_clicked();
        assert!(offered(&editor.ring_page.application_box));
        select(&editor.actions_page.template, Some(1));
        editor.actions_page.create.emit_clicked();
        assert!(offered(&editor.actions_page.application_box));
    });
}
