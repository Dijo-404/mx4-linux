use std::rc::Rc;

use adw::prelude::*;
use gtk::accessible::Property;
use gtk::{gio, glib};

use crate::applications::Application;
use crate::widgets::{button, clear, label};

use super::{Editor, show_alert};

const NO_APPLICATIONS: &str = "No installed applications found.";

struct ApplicationPicker {
    widget: gtk::Box,
    search: gtk::SearchEntry,
}

impl ApplicationPicker {
    fn new(
        applications: Vec<Application>,
        chosen: impl Fn(&Application) + 'static,
        cancelled: impl Fn() + 'static,
    ) -> Self {
        let widget = gtk::Box::new(gtk::Orientation::Vertical, 12);
        let cancelled = Rc::new(cancelled);
        let search = gtk::SearchEntry::builder()
            .hexpand(true)
            .placeholder_text("Search installed applications")
            .build();
        search.update_property(&[Property::Label("Search installed applications")]);
        let stopped = cancelled.clone();
        search.connect_stop_search(move |_| stopped());
        let header = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        header.append(&search);
        let icon = Some("window-close-symbolic");
        header.append(&button("Cancel application selection", icon, move || {
            cancelled();
        }));
        widget.append(&header);

        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["boxed-list"])
            .build();
        for application in &applications {
            list.append(&row(application));
        }
        let texts: Rc<[String]> = applications
            .iter()
            .map(|app| format!("{} {} {}", app.name, app.desktop_id, app.description))
            .map(|text| text.to_lowercase())
            .collect();
        list.connect_row_activated(move |_, row| {
            let index = usize::try_from(row.index()).ok();
            if let Some(application) = index.and_then(|index| applications.get(index)) {
                chosen(application);
            }
        });
        list.set_filter_func(glib::clone!(
            #[weak]
            search,
            #[strong]
            texts,
            #[upgrade_or]
            true,
            move |row| {
                let index = usize::try_from(row.index()).ok();
                let text = index.and_then(|index| texts.get(index));
                text.is_some_and(|text| text.contains(&query(&search)))
            }
        ));
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .min_content_height(180)
            .max_content_height(270)
            .propagate_natural_height(true)
            .child(&list)
            .visible(!texts.is_empty())
            .build();
        widget.append(&scroll);
        let empty = label(NO_APPLICATIONS, Some("dim-label"));
        empty.set_visible(texts.is_empty());
        widget.append(&empty);
        search.connect_search_changed(glib::clone!(
            #[weak]
            list,
            #[weak]
            scroll,
            #[weak]
            empty,
            move |search| {
                list.invalidate_filter();
                let query = query(search);
                let found = texts.iter().any(|text| text.contains(&query));
                scroll.set_visible(found);
                empty.set_visible(!found);
                empty.set_text(if texts.is_empty() {
                    NO_APPLICATIONS
                } else {
                    "No applications match your search."
                });
            }
        ));
        Self { widget, search }
    }
}

fn query(search: &gtk::SearchEntry) -> String {
    search.text().trim().to_lowercase()
}

fn row(application: &Application) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .use_markup(false)
        .title(&application.name)
        .subtitle(&application.desktop_id)
        .activatable(true)
        .title_lines(1)
        .subtitle_lines(1)
        .build();
    let icon = match &application.icon {
        Some(icon) => gtk::Image::from_gicon(icon),
        None => gtk::Image::from_icon_name("application-x-executable-symbolic"),
    };
    icon.set_pixel_size(24);
    row.add_prefix(&icon);
    row.add_suffix(&gtk::Image::from_icon_name("list-add-symbolic"));
    row
}

impl Editor {
    pub(super) fn show_application_picker(
        &self,
        container: &gtk::Box,
        chosen: impl Fn(&Self, &Application) + 'static,
    ) {
        let previous_focus = GtkWindowExt::focus(&self.widget);
        if let Some((other, _)) = self.picker.take() {
            other.set_visible(false);
        }
        clear(container);
        let picker = ApplicationPicker::new(
            (self.applications)(),
            glib::clone!(
                #[weak(rename_to = editor)]
                self,
                #[weak]
                container,
                move |application| {
                    if is_open(&container) {
                        container.set_visible(false);
                        chosen(&editor, application);
                    }
                }
            ),
            glib::clone!(
                #[weak(rename_to = editor)]
                self,
                move || {
                    editor.close_picker();
                }
            ),
        );
        container.append(&picker.widget);
        container.set_visible(true);
        self.picker
            .replace(Some((container.clone(), previous_focus)));
        picker.search.grab_focus();
    }

    pub(super) fn offer_program(
        &self,
        container: &gtk::Box,
        position: impl Fn() -> Option<usize> + 'static,
    ) {
        let position = Rc::new(position);
        let choose = gtk::Button::builder()
            .label("Choose a program file")
            .tooltip_text("For an application that is not in the list, such as an AppImage")
            .halign(gtk::Align::Start)
            .build();
        choose.connect_clicked(glib::clone!(
            #[weak(rename_to = editor)]
            self,
            move |_| {
                let position = position.clone();
                editor.choose_file("Choose a program", None, move |editor, path| {
                    editor.add_program(path, position());
                });
            }
        ));
        container.append(&choose);
    }

    pub(super) fn choose_file(
        &self,
        title: &str,
        filter: Option<&gtk::FileFilter>,
        chosen: impl Fn(&Self, &str) + 'static,
    ) {
        let dialog = gtk::FileDialog::builder().title(title).build();
        dialog.set_default_filter(filter);
        dialog.open(
            Some(&self.widget),
            gio::Cancellable::NONE,
            glib::clone!(
                #[weak(rename_to = editor)]
                self,
                move |result| match result {
                    Ok(file) => match file.path().as_deref().and_then(|path| path.to_str()) {
                        Some(path) => chosen(&editor, path),
                        None => show_alert(&editor.error, "Choose a file on this computer."),
                    },
                    Err(error) if error.matches(gtk::DialogError::Dismissed) => {}
                    Err(error) => show_alert(&editor.error, error.message()),
                }
            ),
        );
    }

    pub(super) fn close_picker(&self) -> bool {
        let Some((container, previous_focus)) = self.picker.take() else {
            return false;
        };
        if !is_open(&container) {
            return false;
        }
        container.set_visible(false);
        if let Some(widget) = previous_focus.filter(|widget| widget.root().is_some()) {
            widget.grab_focus();
        }
        true
    }
}

fn is_open(container: &gtk::Box) -> bool {
    container.get_visible() && container.root().is_some()
}
