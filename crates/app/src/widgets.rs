use adw::prelude::*;
use gtk::accessible::Property;
use gtk::glib;
use gtk::pango;

pub fn label(text: &str, style: Option<&str>) -> gtk::Label {
    let label = gtk::Label::builder()
        .label(text)
        .wrap(true)
        .xalign(0.0)
        .build();
    if let Some(style) = style {
        label.add_css_class(style);
    }
    label
}

pub fn counted(count: usize, noun: &str) -> String {
    let plural = if count == 1 { "" } else { "s" };
    format!("{count} {noun}{plural}")
}

pub fn button(text: &str, icon: Option<&str>, clicked: impl Fn() + 'static) -> gtk::Button {
    let button = gtk::Button::builder()
        .label(text)
        .valign(gtk::Align::Center)
        .build();
    button.update_property(&[Property::Label(text)]);
    if let Some(icon) = icon {
        button.set_icon_name(icon);
        button.set_tooltip_text(Some(text));
    }
    button.connect_clicked(move |_| clicked());
    button
}

pub fn copy_button(name: &str, text: &str) -> gtk::Button {
    let copy = gtk::Button::builder()
        .label("Copy")
        .valign(gtk::Align::Center)
        .build();
    copy.update_property(&[Property::Label(&format!("Copy {name}"))]);
    let text = text.to_owned();
    copy.connect_clicked(move |copy| {
        copy.clipboard().set_text(&text);
        let toasts = copy.ancestor(adw::ToastOverlay::static_type());
        if let Some(toasts) = toasts.and_downcast::<adw::ToastOverlay>() {
            toasts.add_toast(adw::Toast::builder().title("Copied").timeout(2).build());
        }
    });
    copy
}

pub fn page_box(spacing: i32, margin: i32) -> gtk::Box {
    gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(spacing)
        .margin_start(margin)
        .margin_end(margin)
        .margin_top(18)
        .margin_bottom(24)
        .build()
}

pub fn scroll(child: &impl IsA<gtk::Widget>) -> gtk::ScrolledWindow {
    gtk::ScrolledWindow::builder()
        .child(child)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .build()
}

pub fn clamped(child: &impl IsA<gtk::Widget>, maximum: i32) -> gtk::ScrolledWindow {
    scroll(
        &adw::Clamp::builder()
            .unit(adw::LengthUnit::Px)
            .child(child)
            .maximum_size(maximum)
            .build(),
    )
}

pub fn set_css_class(widget: &impl IsA<gtk::Widget>, class: &str, present: bool) {
    if present {
        widget.add_css_class(class);
    } else {
        widget.remove_css_class(class);
    }
}

pub fn clear(container: &gtk::Box) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}

pub fn dropdown_strings(dropdown: &gtk::DropDown) -> Vec<glib::GString> {
    let model = dropdown.model().and_downcast::<gtk::StringList>();
    model.map_or_else(Vec::new, |model| {
        (0..model.n_items())
            .filter_map(|index| model.string(index))
            .collect()
    })
}

pub fn set_dropdown_strings(dropdown: &gtk::DropDown, strings: &[&str]) {
    // A new model resets the selection.
    if !dropdown_strings(dropdown).iter().eq(strings) {
        dropdown.set_model(Some(&gtk::StringList::new(strings)));
    }
}

pub fn selected(dropdown: &gtk::DropDown) -> Option<usize> {
    let index = dropdown.selected();
    (index != gtk::INVALID_LIST_POSITION).then_some(index as usize)
}

pub fn select(dropdown: &gtk::DropDown, index: Option<usize>) {
    let index = index.and_then(|index| u32::try_from(index).ok());
    dropdown.set_selected(index.unwrap_or(gtk::INVALID_LIST_POSITION));
}

pub fn bounded_dropdown(strings: &[&str], accessible_name: &str, max_chars: i32) -> gtk::DropDown {
    let dropdown = gtk::DropDown::from_strings(strings);
    dropdown.set_valign(gtk::Align::Center);
    dropdown.set_enable_search(true);
    dropdown.update_property(&[Property::Label(accessible_name)]);
    dropdown.set_factory(Some(&name_factory(max_chars, false)));
    dropdown.set_list_factory(Some(&name_factory(42, true)));
    let show_tooltip = |dropdown: &gtk::DropDown| {
        let item = dropdown.selected_item().and_downcast::<gtk::StringObject>();
        dropdown.set_tooltip_text(Some(&item.map(|item| item.string()).unwrap_or_default()));
    };
    dropdown.connect_selected_item_notify(show_tooltip);
    show_tooltip(&dropdown);
    dropdown
}

fn name_factory(max_chars: i32, popup: bool) -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(move |_, item| {
        let child = gtk::Label::builder()
            .xalign(0.0)
            .hexpand(true)
            .max_width_chars(max_chars)
            .build();
        if popup {
            child.set_width_chars(24);
            child.set_wrap(true);
            child.set_wrap_mode(pango::WrapMode::WordChar);
        } else {
            child.set_ellipsize(pango::EllipsizeMode::End);
            child.set_single_line_mode(true);
        }
        if let Some(item) = item.downcast_ref::<gtk::ListItem>() {
            item.set_child(Some(&child));
        }
    });
    factory.connect_bind(|_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let text = item.item().and_downcast::<gtk::StringObject>();
        let child = item.child().and_downcast::<gtk::Label>();
        if let (Some(text), Some(child)) = (text, child) {
            let text = text.string();
            child.set_text(&text);
            child.set_tooltip_text(Some(&text));
            child.update_property(&[Property::Label(&text)]);
        }
    });
    factory
}

pub struct ChoiceRow {
    pub row: adw::PreferencesRow,
    pub body: gtk::Box,
    pub copy: gtk::Box,
}

pub fn choice_row(title: &str, subtitle: &str, widget: &impl IsA<gtk::Widget>) -> ChoiceRow {
    let row = adw::PreferencesRow::builder()
        .use_markup(false)
        .activatable(false)
        .title(title)
        .build();
    let body = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(10)
        .margin_top(12)
        .margin_bottom(12)
        .build();
    let copy = gtk::Box::new(gtk::Orientation::Vertical, 4);
    copy.append(&label(title, None));
    if !subtitle.is_empty() {
        let description = label(subtitle, Some("mx4-subtle"));
        description.add_css_class("caption");
        copy.append(&description);
    }
    body.append(&copy);
    widget.set_hexpand(true);
    widget.set_halign(gtk::Align::Fill);
    widget.set_valign(gtk::Align::Center);
    body.append(widget);
    row.set_child(Some(&body));
    ChoiceRow { row, body, copy }
}

pub fn quick_link(
    title: &str,
    detail: &str,
    marker: &str,
    clicked: impl Fn() + 'static,
) -> gtk::Button {
    let link = button(title, None, clicked);
    link.add_css_class("mx4-quick-link");
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    content.append(&label(marker, Some("mx4-nav-marker")));
    let copy = gtk::Box::new(gtk::Orientation::Vertical, 3);
    copy.set_hexpand(true);
    copy.append(&label(title, Some("heading")));
    copy.append(&label(detail, Some("mx4-subtle")));
    content.append(&copy);
    content.append(&arrow());
    link.set_child(Some(&content));
    link.update_property(&[Property::Description(detail)]);
    link
}

pub fn link_row(title: &str, subtitle: &str, activated: impl Fn() + 'static) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .use_markup(false)
        .title(title)
        .subtitle(subtitle)
        .activatable(true)
        .subtitle_lines(3)
        .build();
    let arrow = arrow();
    arrow.update_state(&[gtk::accessible::State::Hidden(true)]);
    row.add_suffix(&arrow);
    row.connect_activated(move |_| activated());
    row
}

fn arrow() -> gtk::Label {
    let arrow = label("->", Some("mx4-nav-marker"));
    arrow.add_css_class("mx4-arrow");
    arrow
}

pub struct Question<'a> {
    pub heading: &'a str,
    pub body: &'a str,
    pub cancel: &'a str,
    pub confirm: &'a str,
}

pub fn confirm(
    parent: &impl IsA<gtk::Widget>,
    question: &Question,
    answered: impl Fn(bool) + 'static,
) -> adw::AlertDialog {
    let dialog = adw::AlertDialog::builder()
        .heading(question.heading)
        .body(question.body)
        .default_response("cancel")
        .close_response("cancel")
        .build();
    dialog.add_responses(&[("cancel", question.cancel), ("confirm", question.confirm)]);
    dialog.set_response_appearance("confirm", adw::ResponseAppearance::Destructive);
    dialog.connect_response(None, move |_, response| answered(response == "confirm"));
    dialog.present(Some(parent));
    dialog
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::*;
    use crate::testing::{gui, pump, pump_dialog};

    #[test]
    #[ignore = "needs a display"]
    fn a_page_uses_the_width_of_its_window_whatever_the_text_scale() {
        gui(|| {
            if let Some(settings) = gtk::Settings::default() {
                settings.set_gtk_xft_dpi(1024);
            }
            let page = gtk::Box::default();
            let window = adw::Window::builder()
                .default_width(500)
                .content(&clamped(&page, 760))
                .build();
            window.present();
            pump(|| page.width() > 0);
            assert!(page.width() > 400, "{}", page.width());
            window.destroy();
            if let Some(settings) = gtk::Settings::default() {
                settings.reset_property("gtk-xft-dpi");
            }
        });
    }

    #[test]
    #[ignore = "needs a display"]
    fn a_question_opens_inside_its_window_and_closing_it_declines() {
        gui(|| {
            let window = adw::Window::new();
            window.present();
            let answers = Rc::new(RefCell::new(Vec::new()));
            let log = answers.clone();
            let question = Question {
                heading: "Delete?",
                body: "It cannot be undone.",
                cancel: "Keep",
                confirm: "Delete",
            };
            let dialog = confirm(&window, &question, move |answer| {
                log.borrow_mut().push(answer);
            });
            assert_eq!(window.visible_dialog().as_ref(), Some(dialog.upcast_ref()));
            // libadwaita 1.5 ignores a close before the contents are shown.
            pump_dialog(&dialog);
            dialog.close();
            pump(|| !answers.borrow().is_empty());
            assert_eq!(*answers.borrow(), [false]);
            window.destroy();
        });
    }
}
