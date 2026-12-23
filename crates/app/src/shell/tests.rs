use indexmap::IndexMap;
use mx4_core::config::{Appearance, HapticSource, Profile, default_config};
use mx4_core::profiles::Domain;
use serde_json::{Value, json};

use super::connect::Disconnected;
use super::*;
use crate::backend::Device;
use crate::controller::{Host, Message};
use crate::mouse_view::tests::set_animations;
use crate::setup::Setup;
use crate::setup_cli::setup_command;
use crate::testing::{application, gui, pump};
use crate::window::Job;

const EDITOR: &str = "org.example.Editor";

fn run(setup: Setup, test: impl FnOnce(&Rc<Window>, &Rc<Shell>)) {
    let window = Window::new(&application(), setup).unwrap();
    pump(|| !window.busy());
    let shell = &window.shell;
    test(&window, shell);
    window.request_quit(true);
    let (shell, widget) = (Rc::downgrade(shell), window.widget.downgrade());
    drop(window);
    pump(|| widget.upgrade().is_none());
    assert!(shell.upgrade().is_none());
}

fn preview(test: impl FnOnce(&Rc<Window>, &Rc<Shell>) + Send + std::panic::UnwindSafe + 'static) {
    scanned(|_| {}, test);
}

fn scanned(
    edit: impl Fn(&mut Value) + Send + Sync + std::panic::UnwindSafe + 'static,
    test: impl FnOnce(&Rc<Window>, &Rc<Shell>) + Send + std::panic::UnwindSafe + 'static,
) {
    gui(move || {
        let mut setup = Setup::demo().unwrap();
        let mouse = setup.backend.clone();
        setup.backend = setup.backend.scripted(move |request| {
            let mut reply = mouse.request(request.clone())?;
            if request["op"] == "scan" {
                edit(&mut reply);
            }
            Ok(reply)
        });
        run(setup, test);
    });
}

fn all<T: IsA<gtk::Widget>>(root: &impl IsA<gtk::Widget>) -> Vec<T> {
    let mut found: Vec<T> = root.as_ref().downcast_ref().cloned().into_iter().collect();
    let mut child = root.as_ref().first_child();
    while let Some(widget) = child {
        found.extend(all(&widget));
        child = widget.next_sibling();
    }
    found
}

fn texts(root: &impl IsA<gtk::Widget>) -> Vec<String> {
    let labels = all::<gtk::Label>(root).into_iter();
    labels.map(|label| label.text().into()).collect()
}

#[track_caller]
fn click(root: &impl IsA<gtk::Widget>, text: &str) {
    let named = |button: &gtk::Button| {
        button.label().as_deref() == Some(text) || button.tooltip_text().as_deref() == Some(text)
    };
    let button = all(root).into_iter().find(named);
    button.unwrap_or_else(|| panic!("{text}")).emit_clicked();
}

fn editor() -> Option<gtk::Window> {
    let windows = gtk::Window::list_toplevels().into_iter();
    let mut windows = windows.filter_map(|widget| widget.downcast::<gtk::Window>().ok());
    windows.find(|window| window.is_visible() && window.has_css_class("mx4-editor"))
}

fn copied_text(window: &Window) -> String {
    let content = window.widget.clipboard().content().unwrap();
    content.value(glib::Type::STRING).unwrap().get().unwrap()
}

fn callouts(shell: &Shell) -> Vec<gtk::ToggleButton> {
    let art = shell.workspace().unwrap().art.clone();
    let buttons = all(&art).into_iter();
    buttons
        .filter(|button: &gtk::ToggleButton| button.has_css_class("mouse-callout"))
        .collect()
}

fn callout_texts(shell: &Shell) -> Vec<String> {
    let callouts = callouts(shell).into_iter();
    callouts.map(|c| c.label().unwrap().into()).collect()
}

fn inspector(shell: &Shell) -> Option<String> {
    let workspace = shell.workspace().unwrap();
    let name = workspace.inspectors.stack.visible_child_name();
    workspace
        .split
        .shows_sidebar()
        .then(|| name.unwrap().into())
}

fn binding(shell: &Shell, cid: u16) -> gtk::DropDown {
    let workspace = shell.workspace().unwrap();
    let mut bindings = workspace.inspectors.bindings.iter();
    bindings.find(|b| b.cid == cid).unwrap().dropdown.clone()
}

fn with_profiles(apps: &[&str], active: &[&str]) -> Config {
    let mut config = default_config();
    let profile = |app: &&str| Profile {
        label: format!("Profile of {app:.40}"),
        app_id: (*app).to_owned(),
        ring: config.ring.clone(),
        button_bindings: IndexMap::from([(83, "copy".to_owned())]),
        ring_groups: None,
        ring_button: None,
        thumb_wheel: None,
    };
    let id = |app: &str| {
        let index = apps.iter().position(|other| *other == app).unwrap();
        format!("profile-{index}")
    };
    config.assignment_profiles = Some(apps.iter().map(|app| (id(app), profile(app))).collect());
    config.active_profiles = Some(
        active
            .iter()
            .map(|app| ((*app).to_owned(), id(app)))
            .collect(),
    );
    config
}

fn pause(shell: &Shell, paused: bool) {
    shell.pause.set_state(&paused.to_variant());
}

fn load(window: &Window, config: &Config) {
    window.controller.store.save(config).unwrap();
    window.controller.reload_config();
    window.shell.update_context();
}

#[test]
#[ignore = "needs a display"]
fn every_callout_opens_its_inspector_and_back_leaves_it() {
    preview(|window, shell| {
        let pages = [
            (
                Route::Buttons,
                &[
                    Target::Button(82),
                    Target::Button(83),
                    Target::Button(86),
                    Target::Button(195),
                    Target::Button(196),
                    Target::Button(416),
                    Target::Thumb,
                ][..],
            ),
            (
                Route::Point,
                &[
                    Target::Wheel,
                    Target::Thumb,
                    Target::Pressure,
                    Target::Pointer,
                ],
            ),
            (Route::Haptics, &[Target::Haptics]),
            (Route::EasySwitch, &[Target::Hosts]),
        ];
        for (route, targets) in pages {
            window.navigate(route);
            assert_eq!(shell.stack.visible_child_name().unwrap(), "device");
            assert_eq!(callouts(shell).len(), targets.len());
            for (index, target) in targets.iter().enumerate() {
                assert_eq!(inspector(shell), None);
                callouts(shell)[index].emit_clicked();
                assert_eq!(window.selected_target(), Some(*target));
                assert_eq!(inspector(shell), Some(target.key()));
                let workspace = shell.workspace().unwrap();
                assert_eq!(workspace.title.text(), target.title());
                assert!(!workspace.sidebar.reveals_child());
                assert!(callout_texts(shell)[index].starts_with("✓ "));
                window.go_back();
                assert_eq!((window.route(), window.selected_target()), (route, None));
                assert!(workspace.sidebar.reveals_child());
            }
        }
        window.navigate(Route::Settings);
        assert_eq!(inspector(shell).unwrap(), "device-settings");
        window.navigate(Route::Home);
        assert_eq!(shell.stack.visible_child_name().unwrap(), "home");
        assert!(!shell.back.get_visible() && shell.home.add_device.get_visible());
    });
}

#[test]
#[ignore = "needs a display"]
fn an_unreported_control_has_no_callout_and_no_inspector() {
    let edit = |scan: &mut Value| {
        let settings = scan["devices"][0]["settings"].as_array_mut().unwrap();
        settings.retain(|s| s["name"] != "force-sensing" && s["name"] != "thumb-scroll-invert");
    };
    scanned(edit, |window, shell| {
        window.navigate(Route::Point);
        assert_eq!(
            callout_texts(shell),
            ["Scroll wheel", "Pointer speed · 1000 DPI"]
        );
        assert!(!shell.has_target(Target::Pressure) && shell.has_target(Target::Pointer));
        window.select_target(Target::Pressure);
        assert_eq!((window.selected_target(), inspector(shell)), (None, None));
    });
}

#[test]
#[ignore = "needs a display"]
fn a_page_without_any_reported_control_says_so() {
    let edit = |scan: &mut Value| scan["devices"][0]["settings"] = json!([]);
    scanned(edit, |window, shell| {
        for (route, empty) in [
            (Route::Buttons, true),
            (Route::Haptics, true),
            (Route::EasySwitch, false),
            (Route::Settings, false),
        ] {
            window.navigate(route);
            assert_eq!(shell.workspace().unwrap().notice.get_visible(), empty);
        }
    });
}

#[test]
#[ignore = "needs a display"]
fn unknown_and_remapped_values_are_named_on_the_mouse() {
    let edit = |scan: &mut Value| {
        for setting in scan["devices"][0]["settings"].as_array_mut().unwrap() {
            match setting["name"].as_str().unwrap() {
                "dpi" | "haptic-level" => setting["value"] = Value::Null,
                "reprogrammable-keys" => {
                    setting["value"]["83"] = json!(86);
                    setting["value"]["86"] = json!(999);
                    let choices = &mut setting["keys"][2]["choices"];
                    let choices = choices.as_array_mut().unwrap();
                    choices.push(json!({"value": 999, "label": "Do nothing"}));
                    setting["value"]["195"] = json!(998);
                }
                _ => {}
            }
        }
    };
    scanned(edit, |window, shell| {
        window.navigate(Route::Buttons);
        assert_eq!(
            callout_texts(shell),
            [
                "Middle button",
                "Forward button",
                "Do nothing",
                "Other function",
                "Wheel mode button",
                "Show Actions Ring",
                "Horizontal scroll"
            ]
        );
        window.navigate(Route::Haptics);
        assert_eq!(callout_texts(shell), ["Haptic strength"]);
        window.navigate(Route::Point);
        assert_eq!(callout_texts(shell)[3], "Pointer speed");
    });
}

#[test]
#[ignore = "needs a display"]
fn a_missing_mouse_leaves_home_and_help_usable() {
    let edit = |scan: &mut Value| scan["devices"] = json!([]);
    scanned(edit, |window, shell| {
        assert!(window.current().is_none());
        assert!(!shell.home.card.get_sensitive() && shell.home.empty.get_visible());
        assert!(texts(&shell.home.card).contains(&"No device available".to_owned()));
        window.navigate(Route::Settings);
        assert!(shell.workspace().is_none() && window.selected_target().is_none());
        window.navigate(Route::Guide);
        assert_eq!(shell.stack.visible_child_name().unwrap(), "guide");
        window.navigate(Route::Home);
        assert_eq!(window.route(), Route::Home);
    });
}

#[test]
#[ignore = "needs a display"]
fn disconnected_pages_explain_the_next_steps() {
    preview(|window, shell| {
        load(window, &with_profiles(&[EDITOR], &[EDITOR]));
        window.navigate(Route::Buttons);
        assert!(shell.context.header.reveals_child());
        for (reason, heading, step, diagnostics) in [
            (
                Disconnected::Missing,
                "Connect your\nMX Master 4",
                "Pair it",
                "",
            ),
            (
                Disconnected::Denied,
                "Allow access to\nyour mouse",
                "Run this in a terminal",
                "/dev/hidraw3: Permission denied",
            ),
            (
                Disconnected::Offline,
                "Wake your\nmouse",
                "MX Master 4 · Demo",
                "",
            ),
        ] {
            shell.clear_workspace();
            widgets::clear(&shell.controls);
            shell.build_connect_page(reason, diagnostics);
            let texts = texts(&shell.controls);
            assert!(texts.contains(&heading.to_owned()) && texts.contains(&step.to_owned()));
            let details = all::<gtk::Expander>(&shell.controls);
            assert_eq!(details.len(), usize::from(!diagnostics.is_empty()));
            assert!(details.iter().all(|details| !details.is_expanded()));
            let copied: Vec<_> = all::<gtk::Label>(&shell.controls)
                .into_iter()
                .filter(|label| {
                    label.is_selectable() && label.text() == setup_command("mouse-access")
                })
                .collect();
            assert_eq!(copied.len(), usize::from(reason == Disconnected::Denied));
            if reason == Disconnected::Denied {
                click(&shell.controls, "Copy");
                assert_eq!(copied_text(window), setup_command("mouse-access"));
            }
            let (minimum, ..) = shell.controls.measure(gtk::Orientation::Horizontal, -1);
            assert!(minimum <= 760, "{reason:?} needs {minimum} px");
        }
        let page = shell.connect_page().unwrap();
        assert!(page.picture.motion_enabled());
        pause(shell, true);
        assert!(!page.picture.motion_enabled());
        shell.set_narrow(true);
        assert_eq!(page.body.orientation(), gtk::Orientation::Vertical);
        shell.clear_workspace();
        widgets::clear(&shell.controls);
        shell.build_connect_page(Disconnected::Missing, "");
        let rebuilt = shell.connect_page().unwrap();
        assert!(!rebuilt.picture.motion_enabled());
        assert_eq!(rebuilt.body.orientation(), gtk::Orientation::Vertical);
        click(&shell.controls, "Check again");
        assert!(window.busy());
        pump(|| !window.busy());
        assert!(shell.workspace().is_some() && shell.connect_page().is_none());
    });
}

#[test]
#[ignore = "needs a display"]
fn a_sleeping_mouse_hides_the_assignment_context() {
    let edit = |scan: &mut Value| scan["devices"][0]["online"] = json!(false);
    scanned(edit, |window, shell| {
        load(window, &with_profiles(&[EDITOR], &[EDITOR]));
        window.navigate(Route::Buttons);
        for narrow in [true, false] {
            shell.set_narrow(narrow);
            assert!(!shell.context.bar.reveals_child() && !shell.context.header.reveals_child());
        }
        assert!(texts(&shell.controls).contains(&"○ asleep".to_owned()));
        let page = shell.connect_page().unwrap();
        assert!(page.picture.motion_enabled());
        pause(shell, true);
        assert!(!page.picture.motion_enabled());
    });
}

#[test]
#[ignore = "needs a display"]
fn only_applications_with_an_active_profile_are_a_context() {
    preview(|window, shell| {
        window.navigate(Route::Buttons);
        let shown = || shell.context.header.reveals_child();
        assert!(!shown());
        let unused = "org.example.Unused";
        load(window, &with_profiles(&[EDITOR, unused, "*"], &[EDITOR]));
        assert!(shown());
        for route in [Route::Point, Route::Haptics] {
            window.navigate(route);
            assert!(!shown());
        }
        window.navigate(Route::Buttons);
        for dropdown in &shell.context.dropdowns {
            assert_eq!(widgets::dropdown_strings(dropdown), ["General", EDITOR]);
        }
        let tooltip = || shell.context.dropdowns[1].tooltip_text().unwrap();
        assert_eq!(tooltip(), "Buttons for: General");
        assert_eq!(callout_texts(shell)[1], "Back button");
        assert_eq!(binding(shell, 83).selected(), 0);

        shell.context.dropdowns[0].set_selected(1);
        assert_eq!(shell.context_app().as_deref(), Some(EDITOR));
        assert_eq!(shell.context.dropdowns[1].selected(), 1);
        assert_eq!(
            tooltip(),
            format!("Buttons for: {EDITOR}\nProfile of {EDITOR}")
        );
        assert_eq!(callout_texts(shell)[1], "Copy");
        assert_ne!(binding(shell, 83).selected(), 0);
        assert!(
            window
                .controller
                .config()
                .unwrap()
                .button_bindings
                .is_empty()
        );

        load(window, &with_profiles(&["*"], &["*"]));
        assert_eq!(shell.context.dropdowns[1].selected(), 0);
        assert_eq!(shell.context_app(), None);
        assert_eq!(tooltip(), "Buttons for: General\nProfile of *");
        assert!(!shown());
    });
}

#[test]
#[ignore = "needs a display"]
fn long_names_keep_the_closed_choices_narrow() {
    preview(|window, shell| {
        window.navigate(Route::Buttons);
        let app = format!("org.example.{}", "W".repeat(100));
        let action = "W".repeat(80);
        let mut config = with_profiles(&[&app], &[&app]);
        config.actions["copy"].label = action.clone();
        load(window, &config);
        shell.context.dropdowns[1].set_selected(1);
        let assigned = binding(shell, 83);
        assert_eq!(assigned.tooltip_text().unwrap(), action);
        let [bar, header] = &shell.context.dropdowns;
        for dropdown in [&assigned, bar, header] {
            assert!(dropdown.measure(gtk::Orientation::Horizontal, -1).0 < 300);
        }
        for dropdown in [bar, header] {
            assert!(dropdown.tooltip_text().unwrap().contains(&app));
        }
        let effective = shell.effective_config().unwrap();
        assert_eq!(effective.button_bindings[&83], "copy");
    });
}

#[test]
#[ignore = "needs a display"]
fn feedback_events_follow_their_master_switch() {
    preview(|window, shell| {
        window.navigate(Route::Haptics);
        window.select_target(Target::Haptics);
        let switches = || {
            let workspace = shell.workspace().unwrap();
            let rows = workspace.inspectors.preferences.iter();
            let rows: Vec<adw::SwitchRow> = rows
                .map(|row| row.widget.clone().downcast().unwrap())
                .collect();
            rows
        };
        let shown = || -> Vec<_> {
            let rows = switches().into_iter();
            rows.map(|row| (row.is_active(), row.get_sensitive()))
                .collect()
        };
        let on = [true, false, true, false, false, false];
        assert_eq!(shown(), on.map(|active| (active, true)));

        let mut config = default_config();
        config.haptic_feedback = false;
        load(window, &config);
        shell.sync_local_preferences();
        let off = [false, false, true, false, false, false].map(|active| (active, false));
        assert_eq!(shown()[1..], off[1..]);
        assert_eq!(shown()[0], (false, true));
        window.render_workspace();
        assert_eq!(shown()[1..], off[1..]);
        assert_eq!(shown()[0], (false, true));

        load(window, &default_config());
        shell.sync_local_preferences();
        assert!(shown().iter().all(|(_, sensitive)| *sensitive));
        assert!(!window.busy());
    });
}

#[test]
#[ignore = "needs a display"]
fn readback_updates_the_labels_and_descriptions_on_the_mouse() {
    preview(|window, shell| {
        window.navigate(Route::Buttons);
        window.select_target(Target::Button(83));
        let mut config = default_config();
        config.button_bindings.insert(83, "copy".to_owned());
        config.actions["copy"].label = "Copy selection".to_owned();
        config.ring_button = Some(86);
        load(window, &config);
        let rows = [binding(shell, 83), binding(shell, 86), binding(shell, 416)];
        shell.update_readback();
        let chosen = |row: &gtk::DropDown| row.tooltip_text().unwrap();
        assert_eq!(
            rows.each_ref().map(chosen),
            ["Copy", "Show Actions Ring", "Default"]
        );
        assert!(!window.busy());
        let texts = callout_texts(shell);
        assert_eq!(texts[1], "✓ Copy selection");
        assert_eq!(texts[2], "Show Actions Ring");
        assert_eq!(texts[5], "Haptic panel");
        let tooltip = |index: usize| callouts(shell)[index].tooltip_text().unwrap();
        assert_eq!(tooltip(1), "Selected: Copy selection");
        window.close_inspector();
        assert_eq!(tooltip(1), "Configure Copy selection");
    });
}

#[test]
#[ignore = "needs a display"]
fn pressure_presets_show_the_confirmed_threshold() {
    let edit = |scan: &mut Value| {
        let settings = scan["devices"][0]["settings"].as_array_mut().unwrap();
        let pressure = settings.iter_mut().find(|s| s["name"] == "force-sensing");
        let pressure = pressure.unwrap();
        pressure["value"] = pressure["maximum"].clone();
    };
    scanned(edit, |window, shell| {
        window.navigate(Route::Point);
        let workspace = shell.workspace().unwrap();
        let presets = workspace.inspectors.presets.as_ref().unwrap();
        let shown = || {
            let marked = presets.buttons.iter();
            let marked = marked.filter(|(.., button)| button.has_css_class("suggested-action"));
            let names: Vec<_> = marked.map(|(_, name, _)| *name).collect();
            (presets.state.text(), names)
        };
        assert_eq!(shown(), ("Current: Firm".into(), vec!["Firm"]));
        presets.update(None);
        assert_eq!(shown(), ("Current: unknown".into(), vec![]));
        presets.update(Some(5000));
        assert_eq!(shown(), ("Current: Custom".into(), vec![]));
        let body = &workspace.inspectors.targets[&Target::Pressure];
        let reported = all::<gtk::Button>(body)[0].tooltip_text().unwrap();
        let minimum = reported.strip_prefix("Light: ").unwrap();
        let minimum = minimum.parse().unwrap();
        presets.update(Some(minimum));
        assert_eq!(shown().1, ["Light"]);
    });
}

#[test]
#[ignore = "needs a display"]
fn only_another_paired_computer_can_be_chosen() {
    preview(|_, shell| {
        let hosts = shell.workspace().unwrap().inspectors.targets[&Target::Hosts].clone();
        let rows = all::<adw::ActionRow>(&hosts).into_iter();
        let shown: Vec<_> = rows
            .map(|row| (row.subtitle().unwrap(), all::<gtk::Button>(&row).len()))
            .collect();
        let expected = [("In use now", 0), ("Paired", 1), ("Not paired", 0)];
        assert_eq!(
            shown,
            expected.map(|(state, buttons)| (state.into(), buttons))
        );
    });
}

#[test]
#[ignore = "needs a display"]
fn dismissing_the_overlay_returns_to_the_overview() {
    preview(|window, shell| {
        for narrow in [false, true] {
            shell.set_narrow(narrow);
            window.navigate(Route::EasySwitch);
            let workspace = shell.workspace().unwrap();
            assert_eq!(workspace.art.picture().view(), View::Underside);
            assert!(!workspace.split.shows_sidebar());
            callouts(shell)[0].emit_clicked();
            assert_eq!(inspector(shell).unwrap(), "hosts");
            workspace.split.set_show_sidebar(false);
            assert_eq!(
                (window.route(), window.selected_target()),
                (Route::EasySwitch, None)
            );
            assert_eq!(workspace.sidebar.reveals_child(), !narrow);
            assert_eq!(workspace.art.picture().view(), View::Underside);
        }
        window.navigate(Route::Settings);
        shell.workspace().unwrap().split.set_show_sidebar(false);
        assert_eq!(window.route(), Route::EasySwitch);
    });
}

#[test]
#[ignore = "needs a display"]
fn a_rebuilt_workspace_keeps_the_pose_without_a_turn() {
    preview(|window, shell| {
        window.navigate(Route::Haptics);
        let before = shell.workspace().unwrap().art.clone();
        window.render_workspace();
        let art = shell.workspace().unwrap().art.clone();
        assert!(art != before && art.picture().view() == View::Haptic);
        assert!(!art.picture().turning());
    });
}

#[test]
#[ignore = "needs a display"]
fn an_inspector_opens_before_the_first_allocation_of_a_rebuilt_page() {
    preview(|window, shell| {
        load(window, &with_profiles(&[EDITOR], &[EDITOR]));
        window.widget.present();
        pump(|| window.widget.width() > 0);
        shell.context.dropdowns[1].set_selected(1);
        let split = shell.workspace().unwrap().split.clone();
        assert_eq!(split.width(), 0);
        window.navigate(Route::Buttons);
        window.select_target(Target::Button(83));
        assert_eq!(inspector(shell).unwrap(), "button:83");
        assert!(split.get_visible());
        pump(|| split.width() > 0);
        assert_eq!(window.selected_target(), Some(Target::Button(83)));
        assert_eq!(inspector(shell).unwrap(), "button:83");
    });
}

#[test]
#[ignore = "needs a display"]
fn the_integration_switch_is_on_home_and_off_in_the_preview() {
    preview(|window, shell| {
        let toggle = &shell.home.toggle;
        assert!(toggle.is_ancestor(&shell.home.page));
        assert!(toggle.has_css_class("text-button") && toggle.has_css_class("mx4-secondary"));
        window.controller.notify("A message of the controller");
        assert_eq!(shell.home.status.text(), "A message of the controller");
        assert_eq!(toggle.label().unwrap(), "Enable");
        assert!(!toggle.get_sensitive());
        assert_eq!(shell.home.integration.text(), "○ integration off");
        assert_eq!(
            shell.connection_summary(),
            ("Preview", Some("Simulated connection".to_owned()))
        );
    });
}

#[test]
#[ignore = "needs a display"]
fn several_mice_can_be_chosen_except_during_a_job() {
    let edit = |scan: &mut Value| {
        let devices = scan["devices"].as_array_mut().unwrap();
        let mut second = devices[0].clone();
        devices[0]["name"] = json!("Sleeping MX Master 4");
        devices[0]["online"] = json!(false);
        second["id"] = json!("awake");
        second["stable_id"] = json!("demo:awake");
        second["name"] = json!("Awake MX Master 4");
        devices.push(second);
    };
    scanned(edit, |window, shell| {
        let selector = &shell.home.selector;
        let names = ["Sleeping MX Master 4", "Awake MX Master 4"];
        assert!(shell.home.chooser.get_visible() && selector.get_sensitive());
        assert_eq!(widgets::dropdown_strings(selector), names);
        assert_eq!(selector.selected(), 1);
        assert_eq!(shell.home.name.text(), names[1]);

        window.job(Job::files("Waiting…"), || Ok(()), |_, _| {});
        assert!(!selector.get_sensitive());
        selector.set_selected(0);
        assert_eq!(selector.selected(), 1);
        assert_eq!(window.selected_id().unwrap(), "awake");
        pump(|| !window.busy());

        assert!(selector.get_sensitive());
        selector.set_selected(0);
        assert_eq!(window.selected_id().unwrap(), "demo");
        assert_eq!(shell.home.name.text(), names[0]);
        assert!(shell.workspace().is_none());
        selector.set_selected(1);
        assert!(shell.workspace().is_some());
    });
}

#[test]
#[ignore = "needs a display"]
fn an_unknown_battery_is_named_everywhere() {
    for (battery, expected) in [
        (json!("79%"), "79%"),
        (json!(""), "Battery unavailable"),
        (Value::Null, "Battery unavailable"),
    ] {
        let edit = move |scan: &mut Value| scan["devices"][0]["battery"] = battery.clone();
        scanned(edit, move |window, shell| {
            window.navigate(Route::Point);
            assert_eq!(shell.workspace().unwrap().battery.text(), expected);
            assert_eq!(shell.home.battery.text(), expected);
        });
    }
}

#[test]
#[ignore = "needs a display"]
fn identifiers_and_locations_can_be_copied() {
    preview(|window, shell| {
        window.navigate(Route::Settings);
        let values = |page: &gtk::Widget| -> Vec<String> {
            all(page)
                .into_iter()
                .filter(|b: &gtk::Button| b.label().as_deref() == Some("Copy"))
                .map(|copy| {
                    copy.emit_clicked();
                    copied_text(window)
                })
                .collect()
        };
        let stack = shell.workspace().unwrap().inspectors.stack.clone();
        assert_eq!(
            values(stack.upcast_ref()),
            ["MX Master 4 · Demo", "demo:mx-master-4"]
        );

        window.navigate(Route::Configuration);
        let page = shell.stack.visible_child().unwrap();
        assert!(texts(&page)[1].contains("temporary files are deleted"));
        let copied = values(&page);
        assert_eq!(
            copied[0],
            window.controller.store.path.display().to_string()
        );
        assert_eq!(copied[1], window.profiles.path.display().to_string());
        assert!(copied.len() == 3 && copied[2].ends_with("remembered.json"));
        assert!(texts(&window.widget).contains(&"Copied".to_owned()));
    });
}

#[test]
#[ignore = "needs a display"]
fn home_fits_the_smallest_wide_window() {
    preview(|_, shell| {
        assert!(!shell.narrow.get());
        let page = &shell.home.page;
        let (minimum, ..) = page.measure(gtk::Orientation::Horizontal, -1);
        assert!(minimum <= 760, "{minimum} px");
    });
}

#[test]
#[ignore = "needs a display"]
fn the_narrow_window_reaches_every_page() {
    preview(|window, shell| {
        load(window, &with_profiles(&[EDITOR], &[EDITOR]));
        window.navigate(Route::Buttons);
        shell.set_narrow(true);
        let workspace = shell.workspace().unwrap();
        assert!(workspace.compact_nav.get_visible() && !workspace.sidebar.reveals_child());
        assert!(shell.context.bar.reveals_child() && !shell.context.header.reveals_child());
        assert!(window.widget.has_css_class("mx4-compact"));
        for (index, route) in Route::DEVICE.into_iter().enumerate() {
            workspace.compact_nav.set_selected(index as u32);
            assert_eq!(window.route(), route);
        }
        window.navigate(Route::Buttons);
        assert_eq!(workspace.compact_nav.selected(), 0);
        shell.set_narrow(false);
        assert!(!workspace.compact_nav.get_visible() && workspace.sidebar.reveals_child());
        assert!(!shell.context.bar.reveals_child() && shell.context.header.reveals_child());
    });
}

#[test]
#[ignore = "needs a display"]
fn a_new_window_can_start_at_400_pixels() {
    preview(|window, shell| {
        window.widget.set_default_size(400, 740);
        window.widget.present();
        pump(|| shell.narrow.get());
        assert_eq!(window.widget.width(), 400);
    });
}

#[test]
#[ignore = "needs a display"]
fn an_empty_status_line_takes_no_room() {
    preview(|window, _| {
        let bar = window.status.parent().unwrap();
        assert!(bar.get_visible());
        window.set_status("");
        assert!(!bar.get_visible());
        window.set_status("Profile saved.");
        assert!(bar.get_visible());
    });
}

#[test]
#[ignore = "needs a display"]
fn an_open_inspector_hides_the_sidebar_unless_the_window_is_wide() {
    preview(|window, shell| {
        window.navigate(Route::Buttons);
        window.select_target(Target::Button(83));
        let sidebar = shell.workspace().unwrap().sidebar.clone();
        assert!(!sidebar.reveals_child());
        shell.set_wide(true);
        assert!(sidebar.reveals_child());
        window.select_target(Target::Button(86));
        assert!(sidebar.reveals_child());
        shell.set_wide(false);
        assert!(!sidebar.reveals_child());
        window.navigate(Route::Point);
        assert!(sidebar.reveals_child());
        window.navigate(Route::Settings);
        assert!(!sidebar.reveals_child());
        shell.set_wide(true);
        assert!(sidebar.reveals_child());
    });
}

#[test]
#[ignore = "needs a display"]
fn the_menu_reaches_every_page_and_works_without_a_mouse() {
    let edit = |scan: &mut Value| scan["devices"] = json!([]);
    scanned(edit, |window, shell| {
        assert!(shell.menu.is_primary());
        let menu = shell.menu.menu_model().unwrap();
        let actions: Vec<String> = (0..menu.n_items())
            .filter_map(|index| menu.item_link(index, gio::MENU_LINK_SECTION))
            .flat_map(|section| {
                let action = |index| section.item_attribute_value(index, "action", None);
                let actions = (0..section.n_items()).filter_map(action);
                actions
                    .map(|action| action.get().unwrap())
                    .collect::<Vec<_>>()
            })
            .collect();
        for action in &actions {
            let own = action.strip_prefix("win.");
            assert!(own.map_or(action == "app.quit", |own| window.widget.has_action(own)));
        }
        for route in [
            Route::Ring,
            Route::Profiles,
            Route::Application,
            Route::Guide,
            Route::Configuration,
        ] {
            assert!(actions.contains(&format!("win.{}", route.page())));
            ActionGroupExt::activate_action(&window.widget, route.page(), None);
            assert_eq!(window.route(), route);
            assert_eq!(shell.stack.visible_child_name().unwrap(), route.page());
            assert_eq!(shell.heading.text(), route.title());
        }
    });
}

#[test]
#[ignore = "needs a display"]
fn paused_and_reduced_motion_reach_every_drawing() {
    preview(|window, shell| {
        window.navigate(Route::Point);
        let shown = || {
            let workspace = shell.workspace().unwrap();
            let pictures = [&shell.home.picture, workspace.art.picture()];
            let moving = pictures.map(|picture| picture.motion_enabled());
            assert_eq!(moving[0], moving[1]);
            (moving[0], workspace.preview.get_sensitive())
        };
        assert_eq!(shown(), (true, true));
        shell.pause.activate(None);
        assert_eq!(shown(), (false, false));
        window.render_workspace();
        assert_eq!(shown(), (false, false));
        pause(shell, false);
        assert_eq!(shown(), (true, true));
        set_animations(false);
        assert_eq!(shown(), (true, false));
        assert!(window.widget.has_css_class("reduced-motion"));
        assert!(!shell.pause.is_enabled());
        set_animations(true);
        assert!(!window.widget.has_css_class("reduced-motion") && shell.pause.is_enabled());
    });
}

#[test]
#[ignore = "needs a display"]
fn links_navigate_by_their_whole_row() {
    preview(|window, shell| {
        window.navigate(Route::Application);
        let page = shell.stack.visible_child().unwrap();
        let rows = all::<adw::ActionRow>(&page).into_iter();
        let mut rows = rows.filter(|row| row.title() == "Feature guide" && row.is_activatable());
        adw::prelude::ActionRowExt::activate(&rows.next().unwrap());
        assert_eq!(window.route(), Route::Guide);
        let guide = shell.stack.visible_child().unwrap();
        let links = all::<gtk::Button>(&guide).into_iter();
        let mut links = links.filter(|link| link.has_css_class("mx4-quick-link"));
        let first = links.next().unwrap();
        assert!(texts(&first).contains(&"Buttons".to_owned()));
        first.emit_clicked();
        assert_eq!(window.route(), Route::Buttons);
        let ring = links.last().unwrap();
        assert!(texts(&ring).contains(&"[+]".to_owned()));
        ring.emit_clicked();
        assert_eq!(window.route(), Route::Ring);
    });
}

#[test]
#[ignore = "needs a display"]
fn preferences_start_from_the_document_and_follow_the_theme() {
    preview(|window, shell| {
        let values = || {
            let [theme, adapt, background] = &shell.preferences[..] else {
                panic!("three preferences");
            };
            let active = |row: &pages::PreferenceRow| {
                let row = row.widget.downcast_ref::<adw::SwitchRow>().unwrap();
                row.is_active()
            };
            let theme = theme.widget.downcast_ref::<adw::ComboRow>().unwrap();
            (theme.selected(), active(adapt), active(background))
        };
        assert_eq!(values(), (0, true, true));
        assert!(!window.widget.has_css_class("mx4-light"));
        let mut config = default_config();
        config.appearance = Some(Appearance::Light);
        config.adapt_to_app = Some(false);
        config.background = Some(false);
        load(window, &config);
        shell.config_loaded();
        assert_eq!(values(), (1, false, false));
        assert!(window.widget.has_css_class("mx4-light"));
        assert!(!window.busy());
        shell.apply_appearance(Appearance::Dark);
        assert!(!window.widget.has_css_class("mx4-light"));
    });
}

#[test]
#[ignore = "needs a display"]
fn an_unreadable_document_shows_native_functions_and_no_choices() {
    gui(|| {
        let setup = Setup::demo().unwrap();
        std::fs::write(&setup.desktop.path, "not valid json").unwrap();
        run(setup, |window, shell| {
            assert!(shell.effective_config().is_none());
            assert!(shell.preferences.iter().all(|p| !p.widget.get_sensitive()));
            window.navigate(Route::Buttons);
            assert_eq!(callout_texts(shell)[5], "Haptic panel");
            let workspace = shell.workspace().unwrap();
            assert!(workspace.inspectors.bindings.is_empty());
            let body = &workspace.inspectors.targets[&Target::Button(83)];
            assert!(texts(body).contains(&"Actions unavailable".to_owned()));
            let feedback = &workspace.inspectors.preferences;
            assert!(feedback.iter().all(|row| !row.widget.get_sensitive()));
            shell.update_readback();
        });
    });
}

#[test]
#[ignore = "needs a display"]
fn links_to_the_ring_open_its_page_and_not_the_editor() {
    preview(|window, shell| {
        window.navigate(Route::Haptics);
        let body = shell.workspace().unwrap().inspectors.targets[&Target::Haptics].clone();
        click(&body, "Go to Actions Ring");
        assert_eq!((window.route(), editor()), (Route::Ring, None));
        for (button, tab) in [("Edit ring", "ring"), ("Edit routines", "actions")] {
            click(&shell.actions_box, button);
            let editor = editor().unwrap();
            let shown = all::<gtk::Stack>(&editor)[0].visible_child_name().unwrap();
            assert_eq!(shown, tab, "{button}");
            editor.close();
        }
    });
}

#[test]
#[ignore = "needs a display"]
fn edit_actions_changes_the_application_that_is_chosen() {
    preview(|window, shell| {
        load(window, &with_profiles(&[EDITOR], &[EDITOR]));
        window.navigate(Route::Buttons);
        shell.context.dropdowns[1].set_selected(1);
        click(&shell.context.header, "Edit actions");
        let opened = editor().unwrap();
        let ring = all::<gtk::Stack>(&opened)[0].visible_child().unwrap();
        assert!(texts(&ring).contains(&format!("Ring positions for {EDITOR}")));
        let top = all::<gtk::DropDown>(&ring).remove(0);
        let copy = widgets::dropdown_strings(&top)
            .iter()
            .position(|name| name == "Copy");
        widgets::select(&top, copy);
        click(&opened, "Save changes");
        pump(|| editor().is_none());
        let saved = window.controller.store.read().unwrap();
        assert_eq!(saved.ring, default_config().ring);
        assert_eq!(
            saved.assignment_profiles.unwrap()["profile-0"].ring[0],
            "copy"
        );

        window.navigate(Route::Ring);
        click(&shell.actions_box, "Edit ring");
        let opened = editor().unwrap();
        assert!(texts(&opened).contains(&"Ring positions".to_owned()));
        opened.close();
    });
}

#[test]
#[ignore = "needs a display"]
fn preferences_follow_a_change_from_elsewhere() {
    preview(|window, shell| {
        let shown = || {
            let rows = shell.preferences.iter();
            let rows = rows.filter_map(|row| row.widget.downcast_ref::<adw::SwitchRow>());
            rows.map(adw::SwitchRow::is_active).collect::<Vec<_>>()
        };
        let change = |adapt: bool, appearance: Appearance| {
            let change = move |document: &mut Config| {
                document.adapt_to_app = Some(adapt);
                document.background = Some(adapt);
                document.appearance = Some(appearance);
                Ok(())
            };
            window.controller.store.update(change).unwrap();
        };
        change(false, Appearance::Light);
        window.controller.mailbox().push(Message::ConfigSaved);
        pump(|| shown() == [false, false]);
        assert!(window.widget.has_css_class("mx4-light"));

        change(true, Appearance::Dark);
        window.controller.open_ring(true, false);
        assert_eq!(shown(), [true, true]);
        assert!(!window.widget.has_css_class("mx4-light"));
        assert_eq!(
            window.controller.store.read().unwrap().adapt_to_app,
            Some(true)
        );
    });
}

#[test]
#[ignore = "needs a display"]
fn a_feedback_switch_is_saved() {
    preview(|window, shell| {
        window.widget.present();
        window.navigate(Route::Haptics);
        window.select_target(Target::Haptics);
        let workspace = shell.workspace().unwrap();
        let rows = &workspace.inspectors.preferences;
        pump(|| rows[1].widget.is_mapped());
        let read = || window.controller.store.read().unwrap();
        for (row, source) in [(1, HapticSource::Open), (3, HapticSource::Select)] {
            let before = read().haptic_event(source);
            let row = rows[row].widget.downcast_ref::<adw::SwitchRow>().unwrap();
            adw::prelude::ActionRowExt::activate(row);
            pump(|| read().haptic_event(source) != before && !window.busy());
        }
        let master = rows[0].widget.downcast_ref::<adw::SwitchRow>().unwrap();
        adw::prelude::ActionRowExt::activate(master);
        pump(|| !read().haptic_feedback && !window.busy());
    });
}

#[test]
#[ignore = "needs a display"]
fn pressure_presets_send_the_reported_values() {
    preview(|window, shell| {
        let value = |device: &Device| device.setting("force-sensing").unwrap().clone();
        let Domain::Range {
            minimum,
            maximum,
            default: Some(default),
        } = value(&window.current().unwrap()).domain
        else {
            panic!("a range with a default");
        };
        for (name, expected) in [("Firm", maximum), ("Medium", default), ("Light", minimum)] {
            let body = shell.workspace().unwrap().inspectors.targets[&Target::Pressure].clone();
            click(&body, name);
            pump(|| !window.busy());
            assert_eq!(value(&window.current().unwrap()).value, expected, "{name}");
        }
    });
}
