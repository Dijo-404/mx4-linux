use std::time::{Duration, Instant};
use adw::prelude::*;
use gtk::{gio, glib, graphene};
use mx4_core::config::Appearance;
use mx4_linux::controller::{EditorPage, Host};
use mx4_linux::setup::Setup;
use mx4_linux::window::Window;

fn pump() {
    let context = glib::MainContext::default();
    let started = Instant::now();
    while started.elapsed() < Duration::from_millis(350) {
        if !context.iteration(false) { std::thread::sleep(Duration::from_millis(5)); }
    }
}
fn all<T: IsA<gtk::Widget>>(w: &gtk::Widget, out: &mut Vec<T>) {
    let mut c = w.first_child();
    while let Some(x) = c { if let Some(t) = x.downcast_ref::<T>() { out.push(t.clone()); } all(&x, out); c = x.next_sibling(); }
}
fn full(win: &gtk::Window, light: bool, path: &str) {
    for _ in 0..5 { pump(); let s = gtk::Snapshot::new(); gtk::WidgetPaintable::new(Some(win)).snapshot(&s, 840., 760.); if let Some(n)=s.to_node() { win.renderer().unwrap().render_texture(n, None); } }
    let mut scrolls = Vec::<gtk::ScrolledWindow>::new();
    all(win.upcast_ref(), &mut scrolls);
    let child = scrolls.iter().filter(|s| s.is_mapped()).filter_map(|s| s.child()).map(|c| c.downcast_ref::<gtk::Viewport>().and_then(|v| v.child()).unwrap_or(c)).max_by_key(|c| c.height()).unwrap();
    let (w, h) = (child.width() as f32, child.height() as f32);
    let s = gtk::Snapshot::new();
    let bounds = graphene::Rect::new(0., 0., w, h);
    s.append_color(&gtk::gdk::RGBA::parse(if light { "#fdfcfc" } else { "#201d1d" }).unwrap(), &bounds);
    gtk::WidgetPaintable::new(Some(&child)).snapshot(&s, w as f64, h as f64);
    win.renderer().unwrap().render_texture(s.to_node().unwrap(), Some(&bounds)).save_to_png(path).unwrap();
    println!("{path}");
}
fn shot(win: &gtk::Window, path: &str) {
    for _ in 0..4 { pump(); }
    let (w, h) = (win.width() as f32, win.height() as f32);
    for _ in 0..6 {
        pump();
        let s = gtk::Snapshot::new();
        gtk::WidgetPaintable::new(Some(win)).snapshot(&s, w as f64, h as f64);
        if let Some(n) = s.to_node() { win.renderer().unwrap().render_texture(n, Some(&graphene::Rect::new(0., 0., w, h))).save_to_png(path).unwrap(); }
    }
    println!("{path}");
}
fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let (out, light, narrow) = (&a[0], a.contains(&"light".into()), a.contains(&"narrow".into()));
    std::fs::create_dir_all(out).unwrap();
    adw::init().unwrap();
    gtk::Settings::default().unwrap().set_gtk_enable_animations(false);
    let app = adw::Application::builder().flags(gio::ApplicationFlags::NON_UNIQUE).build();
    app.register(gio::Cancellable::NONE).unwrap();
    let window = Window::new(&app, Setup::demo().unwrap()).unwrap();
    window.widget.present();
    for _ in 0..4 { pump(); }
    window.shell.apply_appearance(if light { Appearance::Light } else { Appearance::Dark });
    window.open_editor(None, EditorPage::Ring).unwrap();
    let editor = gtk::Window::list_toplevels().into_iter().filter_map(|w| w.downcast::<gtk::Window>().ok()).find(|w| w.has_css_class("mx4-editor")).unwrap();
    if narrow { editor.set_default_size(420, 760); }
    shot(&editor, &format!("{out}/ring.png"));
    full(&editor, light, &format!("{out}/ring-full.png"));
    window.open_editor(None, EditorPage::Actions).unwrap();
    shot(&editor, &format!("{out}/actions.png"));
    full(&editor, light, &format!("{out}/actions-full.png"));
    let mut rows = Vec::<adw::ExpanderRow>::new();
    all(editor.upcast_ref(), &mut rows);
    for r in &rows { r.set_expanded(true); }
    full(&editor, light, &format!("{out}/actions-open.png"));
    window.open_editor(None, EditorPage::Ring).unwrap();
    full(&editor, light, &format!("{out}/ring-open.png"));
    let mut buttons = Vec::<gtk::Button>::new();
    all(editor.upcast_ref(), &mut buttons);
    let by = |n: &str| buttons.iter().find(|b| b.label().is_some_and(|l| l == n) || b.tooltip_text().is_some_and(|l| l.starts_with(n))).unwrap().clone();
    by("Add application").emit_clicked();
    full(&editor, light, &format!("{out}/ring-picker.png"));
    window.open_editor(None, EditorPage::Actions).unwrap();
    let mut entries = Vec::<adw::EntryRow>::new();
    all(editor.upcast_ref(), &mut entries);
    entries.iter().find(|e| e.title() == "Name").unwrap().set_text("");
    entries.iter().find(|e| e.title() == "Niri action").unwrap().set_text("");
    by("Save changes").emit_clicked();
    shot(&editor, &format!("{out}/error.png"));
    by("Delete selected routine").emit_clicked();
    shot(&editor, &format!("{out}/delete.png"));
    window.request_quit(true);
}
