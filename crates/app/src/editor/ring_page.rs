//! The page of ring positions, groups and button shortcuts.

use std::rc::Weak;

use adw::prelude::*;
use gtk::accessible::Property;
use gtk::glib;
use mx4_core::config::{
    AssignmentTarget, BUTTON_IDS, ButtonAssignment, Config, MAX_ACTIONS, MAX_GROUP_ACTIONS, Step,
    button_name, set_button_assignment,
};

use crate::applications::Application;
use crate::ring_preview::RingPreview;
use crate::widgets::{bounded_dropdown, label, select, selected};

use super::{Choice, Editor, Lists, intro, page, show_alert};

const POSITIONS: [&str; 8] = [
    "Top",
    "Upper right",
    "Right",
    "Lower right",
    "Bottom",
    "Lower left",
    "Left",
    "Upper left",
];

pub(super) struct RingPage {
    pub page: gtk::Box,
    pub scroll: gtk::ScrolledWindow,
    /// How the ring opens at present.
    pub intro: gtk::Label,
    pub status: adw::ActionRow,
    pub toggle: gtk::Button,
    pub preview: RingPreview,
    pub add_application: gtk::Button,
    pub application_box: gtk::Box,
    pub application_notice: gtk::Label,
    pub positions: Vec<Choice>,
    pub groups_row: adw::ExpanderRow,
    /// For each position.
    pub groups: Vec<(adw::ExpanderRow, Vec<Choice>)>,
    pub trigger: adw::ActionRow,
    pub general: adw::PreferencesGroup,
    pub haptics: gtk::Switch,
    pub shortcuts: adw::ExpanderRow,
    pub buttons: Vec<(u16, Choice)>,
}

impl RingPage {
    /// The handlers follow in [`Editor::connect_ring_page`].
    pub fn new(editor: Weak<Editor>, config: &Config, lists: &Lists) -> Self {
        let (page, scroll) = page();
        let (heading, intro) = intro("Your shortcuts, one gesture away", "");
        page.append(&heading);

        let integration = adw::PreferencesGroup::new();
        let status = adw::ActionRow::builder()
            .use_markup(false)
            .title("Mouse integration")
            .subtitle_lines(0)
            .build();
        let toggle = gtk::Button::builder().valign(gtk::Align::Center).build();
        status.add_suffix(&toggle);
        integration.add(&status);
        page.append(&integration);

        let preview = RingPreview::new(config, move |index| {
            if let Some(editor) = editor.upgrade()
                && let Some(choice) = editor.ring_page.positions.get(index)
            {
                choice.dropdown.grab_focus();
            }
        });
        page.append(&preview);

        let add_application = gtk::Button::builder()
            .label("Add application")
            .valign(gtk::Align::Center)
            .tooltip_text("Put an installed application on a ring position")
            .build();
        let application_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .visible(false)
            .build();
        let application_notice = label("", Some("dim-label"));
        application_notice.set_visible(false);
        let group = adw::PreferencesGroup::builder()
            .title("Ring positions")
            .description("Clockwise from the top. Edit steps in Smart Actions.")
            .header_suffix(&add_application)
            .build();
        group.add(&application_row(&application_box, &application_notice));
        let positions: Vec<_> = POSITIONS
            .iter()
            .map(|name| {
                let accessible = format!("Action at {} ring position", name.to_lowercase());
                Choice::new(name, &accessible, &lists.routines)
            })
            .collect();
        for choice in &positions {
            group.add(&choice.row.row);
        }
        page.append(&group);

        let groups_row = adw::ExpanderRow::builder()
            .use_markup(false)
            .title("Action groups")
            .subtitle(
                "Optional. Turn a ring position into a submenu of up to six routines, in display \
                 order. Leave a position empty to run its action directly.",
            )
            .build();
        groups_row.set_subtitle_lines(0);
        let groups = POSITIONS.map(|name| ring_group(name, lists));
        for (row, _) in &groups {
            groups_row.add_row(row);
        }
        group.add(&groups_row);

        let general = adw::PreferencesGroup::builder()
            .title("General assignments")
            .description(general_description(config))
            .build();
        let trigger = adw::ActionRow::builder()
            .use_markup(false)
            .title("Button that opens the ring")
            .build();
        general.add(&trigger);
        let haptics = gtk::Switch::builder()
            .active(config.haptic_feedback)
            .valign(gtk::Align::Center)
            .build();
        haptics.update_property(&[Property::Label("Actions Ring feedback")]);
        let feedback = adw::ActionRow::builder()
            .use_markup(false)
            .title("Actions Ring feedback")
            .subtitle("Turns all ring pulses on or off. Choose events on the Haptic feedback page.")
            .subtitle_lines(0)
            .activatable_widget(&haptics)
            .build();
        feedback.add_suffix(&haptics);
        general.add(&feedback);
        let shortcuts = adw::ExpanderRow::builder()
            .use_markup(false)
            .title("Button shortcuts")
            .subtitle(
                "A shortcut replaces that button's normal function while mouse integration is \
                 enabled.",
            )
            .build();
        shortcuts.set_subtitle_lines(0);
        let buttons: Vec<_> = BUTTON_IDS
            .into_iter()
            .filter_map(|cid| {
                let name = button_name(cid)?;
                let accessible = format!("Smart Action for {}", name.to_lowercase());
                Some((cid, Choice::new(name, &accessible, &lists.buttons)))
            })
            .collect();
        for (_, choice) in &buttons {
            shortcuts.add_row(&choice.row.row);
        }
        general.add(&shortcuts);
        page.append(&general);

        Self {
            page,
            scroll,
            intro,
            status,
            toggle,
            preview,
            add_application,
            application_box,
            application_notice,
            positions,
            groups_row,
            groups: groups.into(),
            trigger,
            general,
            haptics,
            shortcuts,
            buttons,
        }
    }

    pub fn choices(&self) -> impl Iterator<Item = &Choice> {
        let grouped = self.groups.iter().flat_map(|(_, choices)| choices);
        let buttons = self.buttons.iter().map(|(_, choice)| choice);
        self.positions.iter().chain(grouped).chain(buttons)
    }

    /// Focus the assignment of a mouse button.
    pub fn focus_button(&self, cid: u16) {
        let button = self.buttons.iter().find(|(button, _)| *button == cid);
        match button {
            Some((_, choice)) => choice.dropdown.grab_focus(),
            None => self.preview.grab_focus(),
        };
    }

    fn show_group(&self, index: usize, children: &[Option<usize>]) {
        let Some((row, choices)) = self.groups.get(index) else {
            return;
        };
        row.set_subtitle(&if children.is_empty() {
            "No group · runs the assigned action".to_owned()
        } else {
            format!("{} actions · opens a submenu", children.len())
        });
        for (child, choice) in choices.iter().enumerate() {
            let routine = children.get(child).copied().flatten();
            select(&choice.dropdown, Some(routine.map_or(0, |index| index + 1)));
        }
    }
}

/// The list of applications and the notice appear as the first row of the positions, right under
/// the button that opens them.
fn application_row(picker: &gtk::Box, notice: &gtk::Label) -> adw::PreferencesRow {
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_start(4)
        .margin_end(4)
        .margin_top(12)
        .margin_bottom(12)
        .build();
    content.append(picker);
    content.append(notice);
    let row = adw::PreferencesRow::builder()
        .child(&content)
        .activatable(false)
        .focusable(false)
        .visible(false)
        .build();
    let sync = glib::clone!(
        #[weak]
        row,
        #[weak]
        picker,
        #[weak]
        notice,
        move || row.set_visible(picker.get_visible() || notice.get_visible())
    );
    let changed = sync.clone();
    picker.connect_visible_notify(move |_| changed());
    notice.connect_visible_notify(move |_| sync());
    row
}

fn ring_group(name: &str, lists: &Lists) -> (adw::ExpanderRow, Vec<Choice>) {
    let row = adw::ExpanderRow::builder()
        .use_markup(false)
        .title(name)
        .build();
    let choices: Vec<_> = (1..=MAX_GROUP_ACTIONS)
        .map(|number| {
            let position = name.to_lowercase();
            let accessible = format!("Group action {number} at {position} ring position");
            Choice::new(&format!("Action {number}"), &accessible, &lists.grouped)
        })
        .collect();
    for choice in &choices {
        row.add_row(&choice.row.row);
    }
    (row, choices)
}

/// Whether the assignments edited here are in use.
fn general_description(config: &Config) -> &'static str {
    let active = config.active_profiles.iter().flatten();
    let mut description = "Used in every app.";
    for (app_id, _) in active {
        if app_id == "*" {
            return "A General assignment profile is active, so the ring and buttons edited here \
                    take effect only after it is cleared.";
        }
        description = "Used in every app. For one app, switch from General on the device page.";
    }
    description
}

/// Label, tooltip and sensitivity of the integration button. A pending reconnect is active too:
/// Disable must stay possible to cancel it.
pub(super) fn integration_button(
    active: bool,
    starting: bool,
    stopping: bool,
    can_enable: bool,
) -> (&'static str, &'static str, bool) {
    if active {
        let tooltip = "Restore the mouse's previous button behavior";
        ("Disable", tooltip, !stopping)
    } else {
        let tooltip = "Use the saved ring and button assignments";
        ("Enable", tooltip, !stopping && !starting && can_enable)
    }
}

impl Editor {
    pub(super) fn connect_ring_page(&self) {
        let page = &self.ring_page;
        page.toggle.connect_clicked(glib::clone!(
            #[weak(rename_to = editor)]
            self,
            move |_| editor.toggle_integration()
        ));
        page.add_application.connect_clicked(glib::clone!(
            #[weak(rename_to = editor)]
            self,
            move |_| editor.toggle_ring_application_picker()
        ));
        for (index, choice) in page.positions.iter().enumerate() {
            choice.dropdown.connect_selected_notify(glib::clone!(
                #[weak(rename_to = editor)]
                self,
                move |dropdown| editor.position_changed(index, selected(dropdown))
            ));
        }
        for (index, (_, choices)) in page.groups.iter().enumerate() {
            for choice in choices {
                choice.dropdown.connect_selected_notify(glib::clone!(
                    #[weak(rename_to = editor)]
                    self,
                    move |_| editor.group_changed(index)
                ));
            }
        }
        for (cid, choice) in &page.buttons {
            let cid = *cid;
            choice.dropdown.connect_selected_notify(glib::clone!(
                #[weak(rename_to = editor)]
                self,
                move |dropdown| editor.button_changed(cid, selected(dropdown))
            ));
        }
        page.haptics.connect_active_notify(glib::clone!(
            #[weak(rename_to = editor)]
            self,
            move |switch| {
                editor.config.borrow_mut().haptic_feedback = switch.is_active();
                editor.mark_dirty();
            }
        ));
    }

    /// Follow the controller's state.
    pub fn update_integration_status(&self) {
        let Some(controller) = self.controller.upgrade() else {
            return;
        };
        let page = &self.ring_page;
        page.status.set_subtitle(&controller.message());
        let (label, tooltip, sensitive) = integration_button(
            controller.integration_active(),
            controller.starting(),
            controller.session.stopping(),
            (self.can_enable)(),
        );
        page.toggle.set_label(label);
        page.toggle.set_tooltip_text(Some(tooltip));
        page.toggle.set_sensitive(sensitive);
    }

    fn toggle_integration(&self) {
        let Some(controller) = self.controller.upgrade() else {
            return;
        };
        if controller.integration_active() {
            controller.disable();
        } else {
            controller.start(false);
        }
        self.update_integration_status();
    }

    /// Show the document in all dropdowns. The caller holds back their handlers.
    pub(super) fn show_assignments(&self) {
        let config = self.config.borrow().clone();
        let page = &self.ring_page;
        for (choice, action_id) in page.positions.iter().zip(&config.ring) {
            select(&choice.dropdown, self.position(action_id));
        }
        for index in 0..page.groups.len() {
            page.show_group(index, &self.group_positions(&config, index));
        }
        for (cid, choice) in &page.buttons {
            let bound = config.button_bindings.get(cid);
            let routine = bound.and_then(|action_id| self.position(action_id));
            let index = if config.ring_button == Some(*cid) {
                1
            } else {
                routine.map_or(0, |index| index + 2)
            };
            select(&choice.dropdown, Some(index));
        }
        let trigger = config.ring_button.and_then(button_name);
        page.intro.set_text(&match trigger {
            Some(name) => format!(
                "Press the {} once, then click an action in the ring. Choose what each position does below.",
                name.to_lowercase()
            ),
            None => "Set a button to Show Actions Ring under Button shortcuts below, then press it and click an action.".to_owned(),
        });
        page.trigger.set_subtitle(&match trigger {
            Some(name) => format!("{name} · change it in Button shortcuts"),
            None => "No button · set one in Button shortcuts".to_owned(),
        });
    }

    /// The positions of a group's routines in the lists.
    fn group_positions(&self, config: &Config, index: usize) -> Vec<Option<usize>> {
        let children = group(config, index);
        children.iter().map(|id| self.position(id)).collect()
    }

    /// Draw the document with the names of the drafts.
    pub(super) fn refresh_ring_preview(&self) {
        let mut config = self.config.borrow().clone();
        for (key, draft) in &self.drafts.borrow().0 {
            if let Some(action) = config.actions.get_mut(key) {
                action.label.clone_from(&draft.label);
            }
        }
        self.ring_page.preview.update_config(&config);
    }

    /// The user chose a routine for a ring position.
    fn position_changed(&self, index: usize, routine: Option<usize>) {
        if self.loading.get() {
            return;
        }
        let Some(action_id) = routine.and_then(|routine| self.routine_at(routine)) else {
            return;
        };
        self.config.borrow_mut().ring[index] = action_id;
        self.mark_dirty();
        self.refresh_ring_preview();
        self.ring_page.preview.select(index);
    }

    fn button_changed(&self, cid: u16, selected: Option<usize>) {
        if self.loading.get() {
            return;
        }
        let assignment = match selected {
            None => return,
            Some(0) => ButtonAssignment::Default,
            Some(1) => ButtonAssignment::ShowRing,
            Some(index) => match self.routine_at(index - 2) {
                Some(action_id) => ButtonAssignment::Action(action_id),
                None => return,
            },
        };
        let target = AssignmentTarget::Root;
        let result = {
            let mut config = self.config.borrow_mut();
            set_button_assignment(&mut config, cid, assignment, target)
        };
        self.refresh_choices();
        match result {
            Ok(()) => self.mark_dirty(),
            Err(error) => show_alert(&self.error, &error.to_string()),
        }
    }

    fn group_changed(&self, index: usize) {
        if self.loading.get() {
            return;
        }
        let choices = &self.ring_page.groups[index].1;
        let children: Vec<String> = choices
            .iter()
            .filter_map(|choice| selected(&choice.dropdown)?.checked_sub(1))
            .filter_map(|routine| self.routine_at(routine))
            .collect();
        let previous = group(&self.config.borrow(), index).to_vec();
        if children == previous {
            return;
        }
        let repeated = (1..children.len()).any(|end| children[..end].contains(&children[end]));
        if !repeated {
            let mut config = self.config.borrow_mut();
            let groups = config.ring_groups.get_or_insert_default();
            if children.is_empty() {
                groups.shift_remove(&(index as u8));
            } else {
                groups.insert(index as u8, children);
            }
        }
        // Also closes the gap of a cleared entry, or restores the last valid choice.
        let positions = self.group_positions(&self.config.borrow(), index);
        self.quietly(|| self.ring_page.show_group(index, &positions));
        if repeated {
            let message =
                "Each action can appear only once within a group. Choose a different routine.";
            show_alert(&self.error, message);
            return;
        }
        self.mark_dirty();
        self.refresh_ring_preview();
    }

    fn toggle_ring_application_picker(&self) {
        let page = &self.ring_page;
        if page.application_box.get_visible() {
            page.application_box.set_visible(false);
            return;
        }
        let position = bounded_dropdown(&POSITIONS, "Ring position for application", 18);
        select(&position, Some(page.preview.selected().unwrap_or(0)));
        let target = gtk::Box::new(gtk::Orientation::Vertical, 8);
        target.append(&label("Replace the action at", None));
        target.append(&position);
        self.show_application_picker(&page.application_box, move |editor, application| {
            editor.add_application(application, selected(&position));
        });
        page.application_box.prepend(&target);
    }

    /// Create a routine that opens an application, and put it on a ring position.
    pub(super) fn add_application(&self, application: &Application, ring_index: Option<usize>) {
        let steps = vec![Step::Application {
            desktop_id: application.desktop_id.clone(),
        }];
        if !self.add_draft("application", &application.name, steps) {
            return;
        }
        if let Some(index) = ring_index {
            {
                let mut config = self.config.borrow_mut();
                config.ring[index] = self.selected();
                if let Some(groups) = &mut config.ring_groups {
                    groups.shift_remove(&(index as u8));
                }
            }
            let page = &self.ring_page;
            page.preview.select(index);
            page.application_notice.set_text(&format!(
                "{} assigned to {}. Save changes to use it.",
                application.name,
                POSITIONS[index].to_lowercase()
            ));
            page.application_notice.set_visible(true);
        }
        self.refresh_choices();
        self.load_selected();
        if ring_index.is_none() {
            self.actions_page.name.grab_focus();
        }
    }

    /// Enable what the number of routines allows.
    pub(super) fn update_limits(&self, routines: usize) {
        self.actions_page.delete.set_sensitive(routines > 1);
        self.actions_page
            .create
            .set_sensitive(routines < MAX_ACTIONS);
        self.ring_page
            .add_application
            .set_sensitive(routines < MAX_ACTIONS);
    }
}

fn group(config: &Config, index: usize) -> &[String] {
    let groups = config.ring_groups.as_ref();
    groups
        .and_then(|groups| groups.get(&(index as u8)))
        .map_or(&[], Vec::as_slice)
}
