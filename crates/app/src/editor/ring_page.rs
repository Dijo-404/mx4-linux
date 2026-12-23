use std::path::Path;
use std::rc::Weak;

use adw::prelude::*;
use anyhow::{Context, Result, ensure};
use gtk::accessible::Property;
use gtk::{gio, glib};
use mx4_core::config::{
    AssignmentTarget, BUTTON_IDS, ButtonAssignment, Config, MAX_ACTIONS, MAX_GROUP_ACTIONS,
    RingGroups, Step, assignment_scope, button_name, set_button_assignment,
};

use crate::applications::Application;
use crate::ring_preview::RingPreview;
use crate::widgets::{bounded_dropdown, counted, label, select, selected};

use super::{Choice, Editor, Lists, page, show_alert};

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
    pub intro: gtk::Label,
    pub status: adw::ActionRow,
    pub toggle: gtk::Button,
    pub preview: RingPreview,
    pub add_application: gtk::Button,
    pub application_box: gtk::Box,
    pub application_notice: gtk::Label,
    pub group: adw::PreferencesGroup,
    pub positions: Vec<Choice>,
    pub groups: Vec<(adw::ExpanderRow, Vec<Choice>)>,
    pub assignments: adw::PreferencesGroup,
    pub trigger: adw::ActionRow,
    pub haptics: gtk::Switch,
    pub shortcuts: adw::ExpanderRow,
    pub buttons: Vec<(u16, Choice)>,
}

impl RingPage {
    pub fn new(editor: Weak<Editor>, config: &Config, lists: &Lists) -> Self {
        let (page, scroll) = page();
        let intro = label("", Some("dim-label"));
        page.append(&intro);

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
            .description("Clockwise from the top. Change what a routine does in Smart Actions.")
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
                "Optional. A ring position can open up to six more actions instead of running one.",
            )
            .build();
        groups_row.set_subtitle_lines(0);
        let groups = POSITIONS.map(|name| ring_group(name, lists));
        for (row, _) in &groups {
            groups_row.add_row(row);
        }
        group.add(&groups_row);

        let assignments = adw::PreferencesGroup::new();
        let trigger = adw::ActionRow::builder()
            .use_markup(false)
            .title("Button that opens the ring")
            .build();
        assignments.add(&trigger);
        let haptics = gtk::Switch::builder()
            .active(config.haptic_feedback)
            .valign(gtk::Align::Center)
            .build();
        haptics.update_property(&[Property::Label("Actions Ring feedback")]);
        let feedback = adw::ActionRow::builder()
            .use_markup(false)
            .title("Actions Ring feedback")
            .subtitle("Vibrates while you use the ring. Choose when on the Haptic feedback page.")
            .subtitle_lines(0)
            .activatable_widget(&haptics)
            .build();
        feedback.add_suffix(&haptics);
        assignments.add(&feedback);
        let shortcuts = adw::ExpanderRow::builder()
            .use_markup(false)
            .title("Button shortcuts")
            .subtitle(
                "A shortcut replaces the button's normal function while mouse integration is on.",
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
        assignments.add(&shortcuts);
        page.append(&assignments);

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
            group,
            positions,
            groups: groups.into(),
            assignments,
            trigger,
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
            "No group · runs its own action".to_owned()
        } else {
            format!("Opens {}", counted(children.len(), "action"))
        });
        for (child, choice) in choices.iter().enumerate() {
            let routine = children.get(child).copied().flatten();
            select(&choice.dropdown, Some(routine.map_or(0, |index| index + 1)));
        }
    }
}

fn application_row(picker: &gtk::Box, notice: &gtk::Label) -> adw::PreferencesRow {
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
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

fn general_description(config: &Config) -> &'static str {
    let active = config.active_profiles.iter().flatten();
    let mut description = "Used in every app.";
    for (app_id, _) in active {
        if app_id == "*" {
            return "A General assignment profile is active. The ring and buttons you edit here work \
                    only after it is cleared.";
        }
        description = "Used in every app. For one app, switch from General on the Buttons page.";
    }
    description
}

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

    pub(super) fn show_assignments(&self) {
        let config = self.shown_config();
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
        let mut intro = match trigger {
            Some(name) => format!(
                "Press the {}, then click an action in the ring. Choose what each position does below.",
                name.to_lowercase()
            ),
            None => "No button opens the ring yet. Set one to Show Actions Ring in Button shortcuts below.".to_owned(),
        };
        let application = self.application.borrow().clone();
        if let Some(app_id) = application {
            intro = format!("This ring and these buttons work only in {app_id}. {intro}");
            page.group.set_title(&glib::markup_escape_text(&format!(
                "Ring positions for {app_id}"
            )));
            page.assignments
                .set_title(&glib::markup_escape_text(&format!("Buttons for {app_id}")));
            page.assignments.set_description(Some(
                "Used only in this app. Actions Ring feedback is the same in every app.",
            ));
        } else {
            page.group.set_title("Ring positions");
            page.assignments.set_title("General assignments");
            page.assignments
                .set_description(Some(general_description(&config)));
        }
        page.intro.set_text(&intro);
        page.trigger.set_subtitle(&match trigger {
            Some(name) => format!("{name} · change it in Button shortcuts"),
            None => "No button · set one in Button shortcuts".to_owned(),
        });
    }

    fn group_positions(&self, config: &Config, index: usize) -> Vec<Option<usize>> {
        let children = group(config, index);
        children.iter().map(|id| self.position(id)).collect()
    }

    pub(super) fn refresh_ring_preview(&self) {
        let mut config = self.shown_config();
        for (key, draft) in &self.drafts.borrow().0 {
            if let Some(action) = config.actions.get_mut(key) {
                action.label.clone_from(&draft.label);
                let steps = draft.steps.value().ok();
                if let Some(steps) = steps.and_then(|steps| serde_json::from_value(steps).ok()) {
                    action.steps = steps;
                }
            }
        }
        self.ring_page.preview.update_config(&config);
        if let Some(action) = config.actions.get(&self.selected()) {
            self.show_logo(action);
        }
    }

    fn edit_ring(&self, change: impl FnOnce(&mut Vec<String>, &mut Option<RingGroups>)) {
        let application = self.application.borrow();
        let config = &mut *self.config.borrow_mut();
        let own = application.as_deref();
        let id = own.and_then(|app_id| Some(assignment_scope(config, Some(app_id))?.0.to_owned()));
        let profiles = config.assignment_profiles.as_mut();
        match id.and_then(|id| profiles?.get_mut(&id)) {
            Some(profile) => change(&mut profile.ring, &mut profile.ring_groups),
            None => change(&mut config.ring, &mut config.ring_groups),
        }
    }

    fn position_changed(&self, index: usize, routine: Option<usize>) {
        if self.loading.get() {
            return;
        }
        let Some(action_id) = routine.and_then(|routine| self.routine_at(routine)) else {
            return;
        };
        self.edit_ring(|ring, _| ring[index] = action_id);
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
        let result = {
            let application = self.application.borrow();
            let target = match application.as_deref() {
                Some(app_id) => AssignmentTarget::App(Some(app_id)),
                None => AssignmentTarget::Root,
            };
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
        if children == group(&self.shown_config(), index) {
            return;
        }
        let repeated = (1..children.len()).any(|end| children[..end].contains(&children[end]));
        if !repeated {
            self.edit_ring(|_, groups| {
                let groups = groups.get_or_insert_default();
                if children.is_empty() {
                    groups.shift_remove(&(index as u8));
                } else {
                    groups.insert(index as u8, children);
                }
            });
        }
        let positions = self.group_positions(&self.shown_config(), index);
        self.quietly(|| self.ring_page.show_group(index, &positions));
        if repeated {
            let message = "This action is already in the group. Choose another one.";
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
        self.show_application_picker(
            &page.application_box,
            glib::clone!(
                #[weak]
                position,
                move |editor, application| {
                    editor.add_application(application, selected(&position));
                }
            ),
        );
        self.offer_program(&page.application_box, move || selected(&position));
        page.application_box.prepend(&target);
    }

    pub(super) fn add_application(&self, application: &Application, ring_index: Option<usize>) {
        let step = Step::Application {
            desktop_id: application.desktop_id.clone(),
        };
        self.add_opener(&application.name, step, ring_index);
    }

    pub(super) fn add_program(&self, path: &str, ring_index: Option<usize>) {
        match program(Path::new(path)) {
            Ok(name) => {
                self.close_picker();
                let argv = vec![path.to_owned()];
                self.add_opener(&name, Step::Command { argv }, ring_index);
            }
            Err(error) => show_alert(&self.error, &error.to_string()),
        }
    }

    fn add_opener(&self, name: &str, step: Step, ring_index: Option<usize>) {
        if !self.add_draft("application", name, vec![step]) {
            return;
        }
        if let Some(index) = ring_index {
            self.edit_ring(|ring, groups| {
                ring[index] = self.selected();
                if let Some(groups) = groups {
                    groups.shift_remove(&(index as u8));
                }
            });
            let page = &self.ring_page;
            page.preview.select(index);
            page.application_notice.set_text(&format!(
                "{name} assigned to {}. Save changes to use it. Its name and logo are in Smart Actions.",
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

fn program(path: &Path) -> Result<String> {
    ensure!(
        path.extension().is_none_or(|kind| kind != "desktop"),
        "This file only starts an application. Choose that application from the list."
    );
    let info = gio::File::for_path(path).query_info(
        "standard::type,access::can-execute",
        gio::FileQueryInfoFlags::NONE,
        gio::Cancellable::NONE,
    )?;
    ensure!(
        info.file_type() == gio::FileType::Regular && info.boolean("access::can-execute"),
        "This file is not a program that you can run. For an AppImage, first allow running it in \
         the properties of the file."
    );
    let name = path.file_stem().and_then(|name| name.to_str());
    Ok(name.context("This file has no name.")?.to_owned())
}

fn group(config: &Config, index: usize) -> &[String] {
    let groups = config.ring_groups.as_ref();
    groups
        .and_then(|groups| groups.get(&(index as u8)))
        .map_or(&[], Vec::as_slice)
}
