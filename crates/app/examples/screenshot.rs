use std::path::Path;
use std::time::{Duration, Instant};

use adw::prelude::*;
use anyhow::{Context, Result};
use gtk::{gdk, gio, glib, graphene};
use mx4_core::config::Appearance;
use mx4_linux::controller::{EditorPage, Host};
use mx4_linux::route::{Route, Target};
use mx4_linux::setup::Setup;
use mx4_linux::window::Window;

const SHOTS: [(&str, Route, Option<Target>); 22] = [
    ("home", Route::Home, None),
    ("menu", Route::Home, None),
    ("buttons", Route::Buttons, None),
    ("button-back", Route::Buttons, Some(Target::Button(83))),
    ("button-haptic", Route::Buttons, Some(Target::Button(416))),
    ("point", Route::Point, None),
    ("point-wheel", Route::Point, Some(Target::Wheel)),
    ("point-thumb", Route::Point, Some(Target::Thumb)),
    ("point-pointer", Route::Point, Some(Target::Pointer)),
    ("point-pressure", Route::Point, Some(Target::Pressure)),
    ("haptics", Route::Haptics, None),
    ("haptics-inspector", Route::Haptics, Some(Target::Haptics)),
    ("easy-switch", Route::EasySwitch, None),
    ("easy-switch-hosts", Route::EasySwitch, Some(Target::Hosts)),
    ("settings", Route::Settings, None),
    ("profiles", Route::Profiles, None),
    ("application", Route::Application, None),
    ("configuration", Route::Configuration, None),
    ("guide", Route::Guide, None),
    ("editor-ring", Route::Ring, None),
    ("editor-actions", Route::Ring, None),
    ("actions", Route::Ring, None),
];

fn main() -> Result<()> {
    let mut arguments = std::env::args().skip(1);
    let output = arguments
        .next()
        .context("Usage: screenshot OUT [light] [narrow] [wide]")?;
    let options: Vec<_> = arguments.collect();
    let [light, narrow, wide] =
        ["light", "narrow", "wide"].map(|option| options.iter().any(|other| other == option));
    std::fs::create_dir_all(&output)?;
    adw::init()?;
    if let Some(settings) = gtk::Settings::default() {
        settings.set_gtk_enable_animations(false);
    }
    let application = adw::Application::builder()
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    application.register(gio::Cancellable::NONE)?;
    application.add_action(&gio::SimpleAction::new("quit", None));
    application.set_accels_for_action("app.quit", &["<Primary>q"]);
    let setup = Setup::demo()?;
    if light {
        setup.desktop.update(|document| {
            document.appearance = Some(Appearance::Light);
            Ok(())
        })?;
    }
    let window = Window::new(&application, setup)?;
    if narrow {
        window.widget.set_default_size(400, 740);
    }
    if wide {
        // A display that is smaller than the window limits only its default size.
        window.widget.set_size_request(1280, 800);
    }
    window.widget.present();
    for (name, route, target) in SHOTS {
        settle(&window);
        window.navigate(route);
        if let Some(target) = target {
            window.select_target(target);
        }
        match name {
            "editor-ring" => window.controller.configure(None, EditorPage::Ring),
            "editor-actions" => window.controller.configure(None, EditorPage::Actions),
            "menu" => window.shell.menu.popup(),
            _ => {}
        }
        settle(&window);
        let control: gtk::Window = window.widget.clone().upcast();
        let menu = window.shell.menu.popover().filter(|menu| menu.is_visible());
        let editor = gtk::Window::list_toplevels()
            .into_iter()
            .filter_map(|widget| widget.downcast::<gtk::Window>().ok())
            .find(|other| *other != control && other.is_visible());
        let shown = editor
            .filter(|_| name.starts_with("editor"))
            .unwrap_or(control);
        let texture = (0..8).find_map(|_| {
            settle(&window);
            match &menu {
                Some(menu) => draw(menu),
                None => draw(&shown),
            }
        });
        window.shell.menu.popdown();
        let path = Path::new(&output).join(format!("{name}.png"));
        texture
            .context("The window was never drawn")?
            .save_to_png(&path)?;
        println!("{}", path.display());
    }
    window.request_quit(true);
    Ok(())
}

fn settle(window: &Window) {
    let context = glib::MainContext::default();
    let started = Instant::now();
    while window.busy() || started.elapsed() < Duration::from_millis(600) {
        if !context.iteration(false) {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

fn draw(window: &(impl IsA<gtk::Widget> + IsA<gtk::Native>)) -> Option<gdk::Texture> {
    let (width, height) = (window.width() as f32, window.height() as f32);
    let snapshot = gtk::Snapshot::new();
    gtk::WidgetPaintable::new(Some(window)).snapshot(&snapshot, width.into(), height.into());
    let bounds = graphene::Rect::new(0.0, 0.0, width, height);
    let node = snapshot.to_node()?;
    Some(NativeExt::renderer(window)?.render_texture(node, Some(&bounds)))
}
