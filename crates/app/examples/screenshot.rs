//! Draw every page of the preview into PNG files, for the readme and to compare a change.
//!
//! ```sh
//! gtk4-broadwayd :7 &
//! GDK_BACKEND=broadway BROADWAY_DISPLAY=:7 cargo run -p mx4-linux --example screenshot -- OUT [light] [narrow]
//! ```
//!
//! It uses no mouse and no files of the user. Broadway draws no OpenGL, so the mouse is the
//! picture that stands in for the 3D view.

use std::path::Path;
use std::time::{Duration, Instant};

use adw::prelude::*;
use anyhow::{Context, Result};
use gtk::{gdk, gio, glib, graphene};
use mx4_core::config::Appearance;
use mx4_linux::controller::Host;
use mx4_linux::route::{Route, Target};
use mx4_linux::setup::Setup;
use mx4_linux::window::Window;

const SHOTS: [(&str, Route, Option<Target>); 21] = [
    ("home", Route::Home, None),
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
    // Last, because they also open the editor.
    ("editor-ring", Route::Ring, None),
    ("editor-actions", Route::SmartActions, None),
    ("actions", Route::SmartActions, None),
];

fn main() -> Result<()> {
    let mut arguments = std::env::args().skip(1);
    let output = arguments
        .next()
        .context("Usage: screenshot OUT [light] [narrow]")?;
    let options: Vec<_> = arguments.collect();
    let (light, narrow) = ["light", "narrow"]
        .map(|option| options.iter().any(|other| other == option))
        .into();
    std::fs::create_dir_all(&output)?;
    adw::init()?;
    if let Some(settings) = gtk::Settings::default() {
        settings.set_gtk_enable_animations(false);
    }
    let application = adw::Application::builder()
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    application.register(gio::Cancellable::NONE)?;
    let setup = Setup::demo()?;
    if light {
        // In the document, because every scan applies the saved theme.
        setup.desktop.update(|document| {
            document.appearance = Some(Appearance::Light);
            Ok(())
        })?;
    }
    let window = Window::new(&application, setup)?;
    if narrow {
        window.widget.set_default_size(400, 740);
    }
    window.widget.present();
    for (name, route, target) in SHOTS {
        settle(&window);
        window.navigate(route);
        if let Some(target) = target {
            window.select_target(target);
        }
        settle(&window);
        // The editor is a window of its own, above the control window.
        let control: gtk::Window = window.widget.clone().upcast();
        let editor = gtk::Window::list_toplevels()
            .into_iter()
            .filter_map(|widget| widget.downcast::<gtk::Window>().ok())
            .find(|other| *other != control && other.is_visible());
        let shown = editor
            .filter(|_| name.starts_with("editor"))
            .unwrap_or(control);
        let texture = (0..8).find_map(|_| {
            settle(&window);
            draw(&shown)
        });
        let path = Path::new(&output).join(format!("{name}.png"));
        texture
            .context("The window was never drawn")?
            .save_to_png(&path)?;
        println!("{}", path.display());
    }
    window.request_quit(true);
    Ok(())
}

/// Let jobs finish and the layout come to rest.
fn settle(window: &Window) {
    let context = glib::MainContext::default();
    let started = Instant::now();
    while window.busy() || started.elapsed() < Duration::from_millis(600) {
        if !context.iteration(false) {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

/// Draw the window as it is now; nothing while its layout is about to change.
fn draw(window: &gtk::Window) -> Option<gdk::Texture> {
    let (width, height) = (window.width() as f32, window.height() as f32);
    let snapshot = gtk::Snapshot::new();
    gtk::WidgetPaintable::new(Some(window)).snapshot(&snapshot, width.into(), height.into());
    let bounds = graphene::Rect::new(0.0, 0.0, width, height);
    let node = snapshot.to_node()?;
    Some(window.renderer()?.render_texture(node, Some(&bounds)))
}
